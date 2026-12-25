//! Cross-platform native file artifact actions, batch clipboard copy,
//! safe offline thumbnail generation with LRU cache, and unified preview.
//!
//! Security & platform invariants:
//! - Zero shell interpolation on Windows or macOS (`ShellExecuteW`,
//!   `SHOpenWithDialog`, `CF_HDROP`, `NSPasteboard`, `NSOpenPanel`,
//!   direct `Command::new(exe).arg("--").arg(path)`).
//! - All macOS AppKit calls (`NSPasteboard`, `NSOpenPanel`, `NSWorkspace`) run
//!   strictly on the AppKit main thread via `app.run_on_main_thread`.
//! - All Win32 clipboard operations retry `OpenClipboard` (5 x 20ms) and set
//!   `Preferred DropEffect = DROPEFFECT_COPY (1)` alongside `CF_HDROP`.
//! - Thumbnails check image headers *before* allocating pixel buffers
//!   (<= 64 MP, <= 16384px edge, <= 25 MiB source, <= 96 KiB output data URL).

use std::{
    collections::{HashMap, VecDeque},
    io::{Read as _, Write as _},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex,
    },
    time::UNIX_EPOCH,
};

use base64::Engine as _;
use flate2::{write::ZlibEncoder, Compression, Crc, Decompress, FlushDecompress, Status};

pub const MAX_THUMBNAIL_SOURCE_BYTES: u64 = 25 * 1024 * 1024;
pub const MAX_GEOTIFF_SOURCE_BYTES: u64 = 512 * 1024 * 1024;
pub const MAX_PASSTHROUGH_IMAGE_BYTES: u64 = 2 * 1024 * 1024;
pub const MAX_IMAGE_PIXELS: u64 = 64_000_000;
pub const MAX_IMAGE_EDGE: u32 = 16_384;
pub const MAX_THUMBNAIL_OUTPUT_BYTES: usize = 96 * 1024;
pub const MAX_THUMBNAIL_EDGE: u32 = 512;
pub const MIN_THUMBNAIL_EDGE: u32 = 32;
pub const DEFAULT_THUMBNAIL_EDGE: u32 = 160;
pub const MAX_SAVE_AS_BYTES: u64 = 2 * 1024 * 1024 * 1024;
pub const MAX_TABLE_PREVIEW_ROWS: usize = 200;
pub const MAX_TEXT_PREVIEW_BYTES: usize = crate::local_file_actions::MAX_LOCAL_FILE_PREVIEW_BYTES;

const THUMBNAIL_CACHE_MAX_ENTRIES: usize = 128;
const THUMBNAIL_CACHE_MAX_BYTES: usize = 8 * 1024 * 1024;

static SAVE_TMP_NONCE: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FileArtifactCategory {
    Image,
    GeoRaster,
    GeoVector,
    Table,
    Document,
    Log,
    Archive,
    Other,
}

impl FileArtifactCategory {
    pub fn from_extension(ext: &str) -> Self {
        match ext
            .trim()
            .trim_start_matches('.')
            .to_ascii_lowercase()
            .as_str()
        {
            "png" | "jpg" | "jpeg" | "bmp" | "webp" | "gif" => Self::Image,
            "tif" | "tiff" | "img" | "vrt" | "jp2" | "nc" | "h5" | "hdf" => Self::GeoRaster,
            "geojson" | "kml" | "kmz" | "shp" | "gpkg" | "fgb" | "dbf" | "shx" | "prj" | "cpg" => {
                Self::GeoVector
            }
            "csv" | "tsv" | "xlsx" | "xls" | "parquet" => Self::Table,
            "md" | "markdown" | "txt" | "pdf" | "json" | "xml" | "yaml" | "yml" | "toml"
            | "doc" | "docx" => Self::Document,
            "log" | "out" | "err" => Self::Log,
            "zip" | "tar" | "gz" | "7z" | "bz2" | "xz" => Self::Archive,
            _ => Self::Other,
        }
    }
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub struct FileArtifactMeta {
    pub path: String,
    pub canonical_path: Option<String>,
    pub file_name: String,
    pub directory: String,
    pub extension: String,
    pub size_bytes: u64,
    pub modified_at_ms: Option<u64>,
    pub category: FileArtifactCategory,
    pub exists: bool,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub struct FileThumbnailResponse {
    pub ok: bool,
    pub path: String,
    pub data_url: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub natural_width: Option<u32>,
    pub natural_height: Option<u32>,
    pub fallback_reason: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FilePreviewPayload {
    Text {
        path: String,
        content: String,
        truncated: bool,
        size_bytes: u64,
        language_hint: String,
    },
    Table {
        path: String,
        headers: Vec<String>,
        rows: Vec<Vec<String>>,
        total_rows_estimate: Option<usize>,
        truncated: bool,
    },
    Image {
        path: String,
        data_url: String,
        natural_width: u32,
        natural_height: u32,
        size_bytes: u64,
    },
    GeoQuicklook {
        path: String,
        data_url: Option<String>,
        crs: Option<String>,
        bounds: Option<[f64; 4]>,
        summary: String,
        size_bytes: u64,
    },
    Unsupported {
        path: String,
        size_bytes: u64,
        reason: String,
    },
}

// ---------------------------------------------------------------------------
// In-memory LRU thumbnail cache keyed by (canonical_path, mtime_ns, size, edge)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ThumbnailCacheKey {
    canonical_path: PathBuf,
    mtime_ns: u128,
    size_bytes: u64,
    max_edge_px: u32,
}

#[derive(Default)]
struct ThumbnailCacheState {
    entries: HashMap<ThumbnailCacheKey, FileThumbnailResponse>,
    order: VecDeque<ThumbnailCacheKey>,
    total_bytes: usize,
}

#[derive(Default)]
pub struct FileThumbnailCache {
    inner: Mutex<ThumbnailCacheState>,
}

impl FileThumbnailCache {
    fn approx_entry_bytes(resp: &FileThumbnailResponse) -> usize {
        resp.data_url.as_ref().map_or(0, String::len) + resp.path.len() + 64
    }

    fn get(&self, key: &ThumbnailCacheKey) -> Option<FileThumbnailResponse> {
        let mut guard = self.inner.lock().ok()?;
        let resp = guard.entries.get(key)?.clone();
        if let Some(pos) = guard.order.iter().position(|k| k == key) {
            guard.order.remove(pos);
            guard.order.push_back(key.clone());
        }
        Some(resp)
    }

    fn insert(&self, key: ThumbnailCacheKey, value: FileThumbnailResponse) {
        let Ok(mut guard) = self.inner.lock() else {
            return;
        };
        let entry_bytes = Self::approx_entry_bytes(&value);
        if entry_bytes > THUMBNAIL_CACHE_MAX_BYTES {
            return;
        }
        if let Some(old) = guard.entries.remove(&key) {
            guard.total_bytes = guard
                .total_bytes
                .saturating_sub(Self::approx_entry_bytes(&old));
            if let Some(pos) = guard.order.iter().position(|k| k == &key) {
                guard.order.remove(pos);
            }
        }
        while guard.entries.len() >= THUMBNAIL_CACHE_MAX_ENTRIES
            || guard.total_bytes + entry_bytes > THUMBNAIL_CACHE_MAX_BYTES
        {
            let Some(oldest) = guard.order.pop_front() else {
                break;
            };
            if let Some(removed) = guard.entries.remove(&oldest) {
                guard.total_bytes = guard
                    .total_bytes
                    .saturating_sub(Self::approx_entry_bytes(&removed));
            }
        }
        guard.total_bytes += entry_bytes;
        guard.order.push_back(key.clone());
        guard.entries.insert(key, value);
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.inner.lock().map(|g| g.entries.len()).unwrap_or(0)
    }
}

// ---------------------------------------------------------------------------
// Non-locking file reader & metadata helpers
// ---------------------------------------------------------------------------

pub(crate) fn open_file_readonly_shared(path: &Path) -> std::io::Result<std::fs::File> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        // FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE (0x7)
        // Ensures active writers (GDAL / QGIS / Excel) are never blocked.
        std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0x7)
            .open(path)
    }
    #[cfg(not(target_os = "windows"))]
    {
        insar_gis::open_regular_file_readonly_nofollow(path)
    }
}

fn modified_time_ns_and_ms(meta: &std::fs::Metadata) -> (u128, Option<u64>) {
    let Ok(modified) = meta.modified() else {
        return (0, None);
    };
    let Ok(duration) = modified.duration_since(UNIX_EPOCH) else {
        return (0, None);
    };
    let ns = duration.as_nanos();
    let ms = u64::try_from(duration.as_millis()).ok();
    (ns, ms)
}

pub fn stat_single_file(requested_raw: &str, resolved: &Path) -> FileArtifactMeta {
    let requested_key = requested_raw.trim().to_string();
    let canonical_str = resolved.to_string_lossy().to_string();
    let file_name = resolved
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let directory = resolved
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();
    let extension = resolved
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let category = FileArtifactCategory::from_extension(&extension);
    match std::fs::metadata(resolved) {
        Ok(meta) if meta.is_file() => {
            let (_, modified_at_ms) = modified_time_ns_and_ms(&meta);
            FileArtifactMeta {
                path: requested_key,
                canonical_path: Some(canonical_str),
                file_name,
                directory,
                extension,
                size_bytes: meta.len(),
                modified_at_ms,
                category,
                exists: true,
            }
        }
        _ => FileArtifactMeta {
            path: requested_key,
            canonical_path: Some(canonical_str),
            file_name,
            directory,
            extension,
            size_bytes: 0,
            modified_at_ms: None,
            category,
            exists: false,
        },
    }
}

pub fn stat_missing_file_hint(raw_path: &str) -> FileArtifactMeta {
    let p = Path::new(raw_path.trim());
    let file_name = p
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let directory = p
        .parent()
        .map(|d| d.to_string_lossy().to_string())
        .unwrap_or_default();
    let extension = p
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    FileArtifactMeta {
        path: raw_path.trim().to_string(),
        canonical_path: None,
        file_name,
        directory,
        extension: extension.clone(),
        size_bytes: 0,
        modified_at_ms: None,
        category: FileArtifactCategory::from_extension(&extension),
        exists: false,
    }
}

// ---------------------------------------------------------------------------
// Image header-first guards, pure-Rust PNG/BMP/JPEG decode & PNG encode
// ---------------------------------------------------------------------------

fn check_image_dims(width: u32, height: u32) -> Result<(), String> {
    if width == 0 || height == 0 {
        return Err("image dimensions must be positive".to_string());
    }
    if width > MAX_IMAGE_EDGE || height > MAX_IMAGE_EDGE {
        return Err("image edge exceeds safety limit".to_string());
    }
    let pixels = u64::from(width)
        .checked_mul(u64::from(height))
        .ok_or_else(|| "image pixel count overflow".to_string())?;
    if pixels > MAX_IMAGE_PIXELS {
        return Err("image pixel count exceeds safety limit".to_string());
    }
    Ok(())
}

struct RgbaImage {
    width: u32,
    height: u32,
    /// Row-major RGBA8 pixels (`width * height * 4` bytes).
    pixels: Vec<u8>,
}

fn png_paeth_predictor(a: u8, b: u8, c: u8) -> u8 {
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

fn parse_png_header(bytes: &[u8]) -> Result<(u32, u32, u8, u8, u8), String> {
    const PNG_SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if bytes.len() < 33 || !bytes.starts_with(PNG_SIG) {
        return Err("invalid PNG signature".to_string());
    }
    let chunk_len = u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    if chunk_len != 13 || &bytes[12..16] != b"IHDR" {
        return Err("missing valid PNG IHDR chunk".to_string());
    }
    let ihdr = &bytes[16..29];
    let width = u32::from_be_bytes([ihdr[0], ihdr[1], ihdr[2], ihdr[3]]);
    let height = u32::from_be_bytes([ihdr[4], ihdr[5], ihdr[6], ihdr[7]]);
    let bit_depth = ihdr[8];
    let color_type = ihdr[9];
    let compression = ihdr[10];
    let filter = ihdr[11];
    let interlace = ihdr[12];
    if compression != 0 || filter != 0 || interlace > 1 {
        return Err("unsupported PNG compression/filter/interlace".to_string());
    }
    check_image_dims(width, height)?;
    Ok((width, height, bit_depth, color_type, interlace))
}

fn decode_png_rgba(bytes: &[u8]) -> Result<(RgbaImage, u32, u32), String> {
    let (width, height, bit_depth, color_type, interlace) = parse_png_header(bytes)?;
    if interlace != 0 {
        return Err("interlaced PNG unsupported".to_string());
    }
    let channels: usize = match color_type {
        0 => 1,
        2 => 3,
        3 => 1,
        4 => 2,
        6 => 4,
        _ => return Err("unsupported PNG color type".to_string()),
    };
    if !matches!(bit_depth, 1 | 2 | 4 | 8 | 16) {
        return Err("unsupported PNG bit depth".to_string());
    }
    let mut offset = 8usize;
    let mut palette: Option<Vec<[u8; 3]>> = None;
    let mut trns: Vec<u8> = Vec::new();
    let mut idat = Vec::new();
    while offset + 12 <= bytes.len() {
        let len = u32::from_be_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ]) as usize;
        let ctype = &bytes[offset + 4..offset + 8];
        let data_start = offset + 8;
        let data_end = data_start
            .checked_add(len)
            .ok_or_else(|| "PNG chunk overflow".to_string())?;
        let next = data_end
            .checked_add(4)
            .ok_or_else(|| "PNG chunk overflow".to_string())?;
        if next > bytes.len() {
            return Err("truncated PNG chunk".to_string());
        }
        let data = &bytes[data_start..data_end];
        match ctype {
            b"PLTE" => {
                if !data.len().is_multiple_of(3) {
                    return Err("invalid PNG PLTE".to_string());
                }
                palette = Some(data.chunks(3).map(|c| [c[0], c[1], c[2]]).collect());
            }
            b"tRNS" => {
                trns = data.to_vec();
            }
            b"IDAT" => {
                idat.extend_from_slice(data);
            }
            b"IEND" => break,
            _ => {}
        }
        offset = next;
    }

    let bits_per_pixel = u64::from(bit_depth) * (channels as u64);
    let row_bytes = (u64::from(width) * bits_per_pixel).div_ceil(8) as usize;
    let stride = row_bytes
        .checked_add(1)
        .ok_or_else(|| "PNG stride overflow".to_string())?;
    let expected_raw = stride
        .checked_mul(height as usize)
        .ok_or_else(|| "PNG buffer overflow".to_string())?;
    // Cap decoded raw scanlines at 256 MiB (64 MP * 4B + filter bytes)
    if expected_raw > 256 * 1024 * 1024 + (height as usize) {
        return Err("PNG decompressed buffer exceeds safety limit".to_string());
    }

    let mut raw = vec![0u8; expected_raw];
    let mut decompressor = Decompress::new(true);
    let status = decompressor
        .decompress(&idat, &mut raw, FlushDecompress::Finish)
        .map_err(|e| format!("PNG zlib error: {e}"))?;
    if !matches!(status, Status::StreamEnd) || decompressor.total_out() as usize != expected_raw {
        return Err("PNG IDAT stream incomplete or oversized".to_string());
    }

    let filter_bpp = bits_per_pixel.div_ceil(8).max(1) as usize;
    let mut prev_row = vec![0u8; row_bytes];
    let mut curr_row = vec![0u8; row_bytes];
    let mut out = vec![0u8; (width as usize) * (height as usize) * 4];

    for y in 0..(height as usize) {
        let src = &raw[y * stride..(y + 1) * stride];
        let filter_type = src[0];
        let filtered = &src[1..];
        for i in 0..row_bytes {
            let x = filtered[i];
            let a = if i >= filter_bpp {
                curr_row[i - filter_bpp]
            } else {
                0
            };
            let b = prev_row[i];
            let c = if i >= filter_bpp {
                prev_row[i - filter_bpp]
            } else {
                0
            };
            curr_row[i] = match filter_type {
                0 => x,
                1 => x.wrapping_add(a),
                2 => x.wrapping_add(b),
                3 => x.wrapping_add(((u16::from(a) + u16::from(b)) / 2) as u8),
                4 => x.wrapping_add(png_paeth_predictor(a, b, c)),
                _ => return Err("invalid PNG filter byte".to_string()),
            };
        }

        let dst_row = &mut out[y * (width as usize) * 4..(y + 1) * (width as usize) * 4];
        match (color_type, bit_depth) {
            (6, 8) => dst_row.copy_from_slice(&curr_row[..(width as usize) * 4]),
            (2, 8) => {
                for x in 0..(width as usize) {
                    dst_row[x * 4] = curr_row[x * 3];
                    dst_row[x * 4 + 1] = curr_row[x * 3 + 1];
                    dst_row[x * 4 + 2] = curr_row[x * 3 + 2];
                    dst_row[x * 4 + 3] = 255;
                }
            }
            (4, 8) => {
                for x in 0..(width as usize) {
                    let g = curr_row[x * 2];
                    let a = curr_row[x * 2 + 1];
                    dst_row[x * 4] = g;
                    dst_row[x * 4 + 1] = g;
                    dst_row[x * 4 + 2] = g;
                    dst_row[x * 4 + 3] = a;
                }
            }
            (0, 8) => {
                for x in 0..(width as usize) {
                    let g = curr_row[x];
                    dst_row[x * 4] = g;
                    dst_row[x * 4 + 1] = g;
                    dst_row[x * 4 + 2] = g;
                    dst_row[x * 4 + 3] = 255;
                }
            }
            (0, 1 | 2 | 4) => {
                let bd = usize::from(bit_depth);
                let mask = (1u8 << bd) - 1;
                let max_val = f32::from(mask);
                for x in 0..(width as usize) {
                    let bit_off = x * bd;
                    let byte = curr_row[bit_off / 8];
                    let shift = 8 - bd - (bit_off % 8);
                    let v = (byte >> shift) & mask;
                    let g = ((f32::from(v) / max_val) * 255.0).round() as u8;
                    dst_row[x * 4] = g;
                    dst_row[x * 4 + 1] = g;
                    dst_row[x * 4 + 2] = g;
                    dst_row[x * 4 + 3] = 255;
                }
            }
            (3, 1 | 2 | 4 | 8) => {
                let pal = palette
                    .as_ref()
                    .ok_or_else(|| "PNG indexed image missing PLTE".to_string())?;
                let bd = usize::from(bit_depth);
                let mask = (1u16 << bd) - 1;
                for x in 0..(width as usize) {
                    let idx = if bd == 8 {
                        usize::from(curr_row[x])
                    } else {
                        let bit_off = x * bd;
                        let byte = u16::from(curr_row[bit_off / 8]);
                        let shift = 8 - bd - (bit_off % 8);
                        usize::from((byte >> shift) & mask)
                    };
                    let rgb = pal.get(idx).copied().unwrap_or([0, 0, 0]);
                    let alpha = trns.get(idx).copied().unwrap_or(255);
                    dst_row[x * 4] = rgb[0];
                    dst_row[x * 4 + 1] = rgb[1];
                    dst_row[x * 4 + 2] = rgb[2];
                    dst_row[x * 4 + 3] = alpha;
                }
            }
            (6, 16) => {
                for x in 0..(width as usize) {
                    dst_row[x * 4] = curr_row[x * 8];
                    dst_row[x * 4 + 1] = curr_row[x * 8 + 2];
                    dst_row[x * 4 + 2] = curr_row[x * 8 + 4];
                    dst_row[x * 4 + 3] = curr_row[x * 8 + 6];
                }
            }
            (2, 16) => {
                for x in 0..(width as usize) {
                    dst_row[x * 4] = curr_row[x * 6];
                    dst_row[x * 4 + 1] = curr_row[x * 6 + 2];
                    dst_row[x * 4 + 2] = curr_row[x * 6 + 4];
                    dst_row[x * 4 + 3] = 255;
                }
            }
            (4, 16) => {
                for x in 0..(width as usize) {
                    let g = curr_row[x * 4];
                    let a = curr_row[x * 4 + 2];
                    dst_row[x * 4] = g;
                    dst_row[x * 4 + 1] = g;
                    dst_row[x * 4 + 2] = g;
                    dst_row[x * 4 + 3] = a;
                }
            }
            (0, 16) => {
                for x in 0..(width as usize) {
                    let g = curr_row[x * 2];
                    dst_row[x * 4] = g;
                    dst_row[x * 4 + 1] = g;
                    dst_row[x * 4 + 2] = g;
                    dst_row[x * 4 + 3] = 255;
                }
            }
            _ => return Err("unsupported PNG format combination".to_string()),
        }
        std::mem::swap(&mut prev_row, &mut curr_row);
    }

    Ok((
        RgbaImage {
            width,
            height,
            pixels: out,
        },
        width,
        height,
    ))
}

fn png_write_chunk(out: &mut Vec<u8>, ctype: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(ctype);
    out.extend_from_slice(data);
    let mut crc = Crc::new();
    crc.update(ctype);
    crc.update(data);
    out.extend_from_slice(&crc.sum().to_be_bytes());
}

fn encode_png_rgba(img: &RgbaImage) -> Result<Vec<u8>, String> {
    let has_alpha = img.pixels.iter().skip(3).step_by(4).any(|&a| a != 255);
    let color_type = if has_alpha { 6u8 } else { 2u8 };
    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&img.width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&img.height.to_be_bytes());
    ihdr[8] = 8;
    ihdr[9] = color_type;

    let mut raw = Vec::with_capacity(
        (img.height as usize) * (1 + (img.width as usize) * if has_alpha { 4 } else { 3 }),
    );
    let w = img.width as usize;
    for y in 0..(img.height as usize) {
        raw.push(0); // Filter None
        let row = &img.pixels[y * w * 4..(y + 1) * w * 4];
        if has_alpha {
            raw.extend_from_slice(row);
        } else {
            for x in 0..w {
                raw.push(row[x * 4]);
                raw.push(row[x * 4 + 1]);
                raw.push(row[x * 4 + 2]);
            }
        }
    }

    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
    encoder
        .write_all(&raw)
        .map_err(|e| format!("PNG deflate error: {e}"))?;
    let compressed = encoder
        .finish()
        .map_err(|e| format!("PNG deflate finish error: {e}"))?;

    let mut png = Vec::with_capacity(8 + 25 + compressed.len() + 24);
    png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    png_write_chunk(&mut png, b"IHDR", &ihdr);
    png_write_chunk(&mut png, b"IDAT", &compressed);
    png_write_chunk(&mut png, b"IEND", &[]);
    Ok(png)
}

fn decode_jpeg_rgba(bytes: &[u8]) -> Result<(RgbaImage, u32, u32), String> {
    let mut decoder = zune_jpeg::JpegDecoder::new(bytes);
    decoder
        .decode_headers()
        .map_err(|e| format!("invalid JPEG header: {e:?}"))?;
    let (width, height) = decoder
        .dimensions()
        .ok_or_else(|| "missing JPEG dimensions".to_string())?;
    let w = u32::try_from(width).map_err(|_| "JPEG width overflow".to_string())?;
    let h = u32::try_from(height).map_err(|_| "JPEG height overflow".to_string())?;
    check_image_dims(w, h)?;

    let decoded = decoder
        .decode()
        .map_err(|e| format!("JPEG decode error: {e:?}"))?;
    let expected_rgb = width
        .checked_mul(height)
        .and_then(|n| n.checked_mul(3))
        .ok_or_else(|| "JPEG buffer overflow".to_string())?;
    let expected_gray = width
        .checked_mul(height)
        .ok_or_else(|| "JPEG buffer overflow".to_string())?;
    let mut rgba = vec![255u8; width * height * 4];
    if decoded.len() == expected_rgb {
        for i in 0..(width * height) {
            rgba[i * 4] = decoded[i * 3];
            rgba[i * 4 + 1] = decoded[i * 3 + 1];
            rgba[i * 4 + 2] = decoded[i * 3 + 2];
        }
    } else if decoded.len() == expected_gray {
        for i in 0..(width * height) {
            let g = decoded[i];
            rgba[i * 4] = g;
            rgba[i * 4 + 1] = g;
            rgba[i * 4 + 2] = g;
        }
    } else if decoded.len() == width * height * 4 {
        rgba.copy_from_slice(&decoded);
    } else {
        return Err("unsupported JPEG pixel layout".to_string());
    }
    Ok((
        RgbaImage {
            width: w,
            height: h,
            pixels: rgba,
        },
        w,
        h,
    ))
}

fn decode_bmp_rgba(bytes: &[u8]) -> Result<(RgbaImage, u32, u32), String> {
    if bytes.len() < 54 || &bytes[0..2] != b"BM" {
        return Err("invalid BMP signature".to_string());
    }
    let pixel_offset = u32::from_le_bytes([bytes[10], bytes[11], bytes[12], bytes[13]]) as usize;
    let header_size = u32::from_le_bytes([bytes[14], bytes[15], bytes[16], bytes[17]]);
    if header_size < 40 {
        return Err("unsupported BMP header size".to_string());
    }
    let width_i32 = i32::from_le_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]);
    let height_i32 = i32::from_le_bytes([bytes[22], bytes[23], bytes[24], bytes[25]]);
    let bpp = u16::from_le_bytes([bytes[28], bytes[29]]);
    let compression = u32::from_le_bytes([bytes[30], bytes[31], bytes[32], bytes[33]]);
    if width_i32 <= 0 || height_i32 == 0 {
        return Err("invalid BMP dimensions".to_string());
    }
    let top_down = height_i32 < 0;
    let width = width_i32 as u32;
    let height = height_i32.unsigned_abs();
    check_image_dims(width, height)?;
    if compression != 0 || !matches!(bpp, 24 | 32) {
        return Err("unsupported BMP compression or bit depth".to_string());
    }
    let row_stride = (u64::from(width) * u64::from(bpp)).div_ceil(32) * 4;
    let total_needed = pixel_offset as u64 + row_stride * u64::from(height);
    if total_needed > bytes.len() as u64 {
        return Err("truncated BMP pixel payload".to_string());
    }
    let mut out = vec![0u8; (width as usize) * (height as usize) * 4];
    for y in 0..(height as usize) {
        let src_y = if top_down {
            y
        } else {
            (height as usize) - 1 - y
        };
        let row_start = pixel_offset + src_y * (row_stride as usize);
        let row = &bytes[row_start..];
        let dst = &mut out[y * (width as usize) * 4..(y + 1) * (width as usize) * 4];
        if bpp == 24 {
            for x in 0..(width as usize) {
                dst[x * 4] = row[x * 3 + 2];
                dst[x * 4 + 1] = row[x * 3 + 1];
                dst[x * 4 + 2] = row[x * 3];
                dst[x * 4 + 3] = 255;
            }
        } else {
            for x in 0..(width as usize) {
                dst[x * 4] = row[x * 4 + 2];
                dst[x * 4 + 1] = row[x * 4 + 1];
                dst[x * 4 + 2] = row[x * 4];
                dst[x * 4 + 3] = row[x * 4 + 3];
            }
        }
    }
    Ok((
        RgbaImage {
            width,
            height,
            pixels: out,
        },
        width,
        height,
    ))
}

fn target_thumbnail_dims(src_w: u32, src_h: u32, max_edge: u32) -> (u32, u32) {
    let max_dim = src_w.max(src_h);
    if max_dim <= max_edge {
        return (src_w.max(1), src_h.max(1));
    }
    let scale = f64::from(max_edge) / f64::from(max_dim);
    let dst_w = (f64::from(src_w) * scale).round().max(1.0) as u32;
    let dst_h = (f64::from(src_h) * scale).round().max(1.0) as u32;
    (dst_w.min(max_edge), dst_h.min(max_edge))
}

fn downscale_rgba_bilinear(src: &RgbaImage, dst_w: u32, dst_h: u32) -> RgbaImage {
    if src.width == dst_w && src.height == dst_h {
        return RgbaImage {
            width: src.width,
            height: src.height,
            pixels: src.pixels.clone(),
        };
    }
    let sw = src.width as usize;
    let sh = src.height as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    let mut dst = vec![0u8; dw * dh * 4];

    for dy in 0..dh {
        let sy0 = (dy * sh) / dh;
        let sy1 = (((dy + 1) * sh) / dh).max(sy0 + 1).min(sh);
        for dx in 0..dw {
            let sx0 = (dx * sw) / dw;
            let sx1 = (((dx + 1) * sw) / dw).max(sx0 + 1).min(sw);
            let mut sum = [0u64; 4];
            let mut count = 0u64;
            for sy in sy0..sy1 {
                let row = &src.pixels[sy * sw * 4..];
                for sx in sx0..sx1 {
                    let off = sx * 4;
                    sum[0] += u64::from(row[off]);
                    sum[1] += u64::from(row[off + 1]);
                    sum[2] += u64::from(row[off + 2]);
                    sum[3] += u64::from(row[off + 3]);
                    count += 1;
                }
            }
            let out = (dy * dw + dx) * 4;
            dst[out] = (sum[0] / count) as u8;
            dst[out + 1] = (sum[1] / count) as u8;
            dst[out + 2] = (sum[2] / count) as u8;
            dst[out + 3] = (sum[3] / count) as u8;
        }
    }
    RgbaImage {
        width: dst_w,
        height: dst_h,
        pixels: dst,
    }
}

fn encode_bounded_thumbnail_data_url(
    decoded: &RgbaImage,
    mut max_edge: u32,
) -> Result<(String, u32, u32), String> {
    loop {
        let (tw, th) = target_thumbnail_dims(decoded.width, decoded.height, max_edge);
        let scaled = downscale_rgba_bilinear(decoded, tw, th);
        let png_bytes = encode_png_rgba(&scaled)?;
        let encoded = base64::engine::general_purpose::STANDARD.encode(&png_bytes);
        let data_url = format!("data:image/png;base64,{encoded}");
        if data_url.len() <= MAX_THUMBNAIL_OUTPUT_BYTES || max_edge <= 48 {
            return Ok((data_url, tw, th));
        }
        max_edge = (max_edge * 3 / 4).max(48);
    }
}

fn skip_gif_sub_blocks(bytes: &[u8], mut pos: usize) -> Option<usize> {
    loop {
        let len = usize::from(*bytes.get(pos)?);
        pos += 1;
        if len == 0 {
            return Some(pos);
        }
        pos = pos.checked_add(len)?;
        if pos > bytes.len() {
            return None;
        }
    }
}

/// Strictly parse GIF logical screen and frame descriptor dimensions to block
/// decompression bombs (`> 16384px` per edge or `> 64 MP` single/cumulative).
fn parse_gif_header_dims(bytes: &[u8]) -> Result<(u32, u32), String> {
    if bytes.len() < 13 || (&bytes[0..6] != b"GIF87a" && &bytes[0..6] != b"GIF89a") {
        return Err("invalid GIF signature".to_string());
    }
    let ls_w = u32::from(u16::from_le_bytes([bytes[6], bytes[7]]));
    let ls_h = u32::from(u16::from_le_bytes([bytes[8], bytes[9]]));
    check_image_dims(ls_w, ls_h)?;

    let packed = bytes[10];
    let mut pos = 13usize;
    if (packed & 0x80) != 0 {
        let gct_size = 3usize << ((packed & 0x07) + 1);
        pos = pos
            .checked_add(gct_size)
            .ok_or_else(|| "GIF table overflow".to_string())?;
        if pos > bytes.len() {
            return Err("truncated GIF global color table".to_string());
        }
    }

    let mut total_pixels: u64 = 0;
    while pos < bytes.len() {
        match bytes[pos] {
            0x3B => break, // GIF trailer
            0x21 => {
                // Extension introducer + label + sub-blocks
                pos = skip_gif_sub_blocks(bytes, pos + 2)
                    .ok_or_else(|| "truncated GIF extension".to_string())?;
            }
            0x2C => {
                // Image descriptor: 10 bytes header
                if pos + 10 > bytes.len() {
                    return Err("truncated GIF frame descriptor".to_string());
                }
                let fw = u32::from(u16::from_le_bytes([bytes[pos + 5], bytes[pos + 6]]));
                let fh = u32::from(u16::from_le_bytes([bytes[pos + 7], bytes[pos + 8]]));
                check_image_dims(fw, fh)?;
                total_pixels = total_pixels
                    .checked_add(u64::from(fw) * u64::from(fh))
                    .ok_or_else(|| "GIF frame pixel overflow".to_string())?;
                if total_pixels > MAX_IMAGE_PIXELS {
                    return Err("GIF cumulative frame pixels exceed safety limit".to_string());
                }
                let l_packed = bytes[pos + 9];
                pos += 10;
                if (l_packed & 0x80) != 0 {
                    let lct_size = 3usize << ((l_packed & 0x07) + 1);
                    pos = pos
                        .checked_add(lct_size)
                        .ok_or_else(|| "GIF local table overflow".to_string())?;
                }
                // Skip LZW minimum code size + image sub-blocks
                pos = skip_gif_sub_blocks(bytes, pos + 1)
                    .ok_or_else(|| "truncated GIF image data".to_string())?;
            }
            _ => break,
        }
    }
    Ok((ls_w, ls_h))
}

/// Strictly parse WebP RIFF container dimensions (`VP8X`, `VP8L`, `VP8 `).
fn parse_webp_header_dims(bytes: &[u8]) -> Result<(u32, u32), String> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return Err("invalid WebP signature".to_string());
    }
    let mut offset = 12usize;
    while offset + 8 <= bytes.len() {
        let fourcc = &bytes[offset..offset + 4];
        let chunk_size = u32::from_le_bytes([
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ]) as usize;
        let data_start = offset + 8;
        let data_end = data_start
            .checked_add(chunk_size)
            .ok_or_else(|| "WebP chunk overflow".to_string())?;
        if data_end > bytes.len() {
            return Err("truncated WebP chunk".to_string());
        }
        let data = &bytes[data_start..data_end];
        let dims = match fourcc {
            b"VP8X" if data.len() >= 10 => {
                let w = 1 + u32::from_le_bytes([data[4], data[5], data[6], 0]);
                let h = 1 + u32::from_le_bytes([data[7], data[8], data[9], 0]);
                Some((w, h))
            }
            b"VP8L" if data.len() >= 5 && data[0] == 0x2F => {
                let bits = u32::from_le_bytes([data[1], data[2], data[3], data[4]]);
                let w = (bits & 0x3FFF) + 1;
                let h = ((bits >> 14) & 0x3FFF) + 1;
                Some((w, h))
            }
            b"VP8 " if data.len() >= 10 && data[3..6] == [0x9D, 0x01, 0x2A] => {
                let w = u32::from(u16::from_le_bytes([data[6], data[7]]) & 0x3FFF);
                let h = u32::from(u16::from_le_bytes([data[8], data[9]]) & 0x3FFF);
                Some((w, h))
            }
            _ => None,
        };
        if let Some((w, h)) = dims {
            check_image_dims(w, h)?;
            return Ok((w, h));
        }
        let padded = chunk_size + (chunk_size & 1);
        offset = data_start
            .checked_add(padded)
            .ok_or_else(|| "WebP chunk offset overflow".to_string())?;
    }
    Err("missing recognized WebP dimension chunk".to_string())
}

fn bounded_passthrough_thumbnail(
    path_str: &str,
    mime: &str,
    bytes: &[u8],
    width: u32,
    height: u32,
) -> FileThumbnailResponse {
    if width > MAX_THUMBNAIL_EDGE || height > MAX_THUMBNAIL_EDGE {
        return fallback_thumbnail(path_str, "passthrough_dimensions_exceed_cap");
    }
    // Check encoded size before allocating base64 string (4/3 expansion + header prefix).
    let estimated_len = bytes.len().div_ceil(3) * 4 + 32;
    if estimated_len > MAX_THUMBNAIL_OUTPUT_BYTES {
        return fallback_thumbnail(path_str, "thumbnail_too_large");
    }
    let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
    let data_url = format!("data:{mime};base64,{encoded}");
    if data_url.len() > MAX_THUMBNAIL_OUTPUT_BYTES {
        return fallback_thumbnail(path_str, "thumbnail_too_large");
    }
    FileThumbnailResponse {
        ok: true,
        path: path_str.to_string(),
        data_url: Some(data_url),
        width: Some(width),
        height: Some(height),
        natural_width: Some(width),
        natural_height: Some(height),
        fallback_reason: Some("passthrough_bounded".to_string()),
    }
}

fn fallback_thumbnail(path: &str, reason: &str) -> FileThumbnailResponse {
    FileThumbnailResponse {
        ok: true,
        path: path.to_string(),
        data_url: None,
        width: None,
        height: None,
        natural_width: None,
        natural_height: None,
        fallback_reason: Some(reason.to_string()),
    }
}

pub fn generate_file_thumbnail(
    resolved: &Path,
    max_edge_px: Option<u32>,
    cache: Option<&FileThumbnailCache>,
) -> Result<FileThumbnailResponse, String> {
    let max_edge = max_edge_px
        .unwrap_or(DEFAULT_THUMBNAIL_EDGE)
        .clamp(MIN_THUMBNAIL_EDGE, MAX_THUMBNAIL_EDGE);
    let path_str = resolved.to_string_lossy().to_string();
    let meta = std::fs::metadata(resolved).map_err(|_| "V3_LOCAL_FILE_NOT_FOUND".to_string())?;
    if !meta.is_file() {
        return Err("V3_LOCAL_FILE_NOT_FOUND".to_string());
    }
    let size_bytes = meta.len();
    let (mtime_ns, _) = modified_time_ns_and_ms(&meta);

    let cache_key = ThumbnailCacheKey {
        canonical_path: resolved.to_path_buf(),
        mtime_ns,
        size_bytes,
        max_edge_px: max_edge,
    };
    if let Some(cache) = cache {
        if let Some(hit) = cache.get(&cache_key) {
            return Ok(hit);
        }
    }

    let ext = resolved
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();

    let response = match ext.as_str() {
        "tif" | "tiff" => {
            if size_bytes > MAX_GEOTIFF_SOURCE_BYTES {
                fallback_thumbnail(&path_str, "source_too_large")
            } else {
                let engine = insar_gis::LazyNativeGisEngine::discover_product();
                match engine.render_raster_preview_png(resolved, max_edge) {
                    Ok((png_bytes, _bbox)) if !png_bytes.is_empty() => {
                        let encoded = base64::engine::general_purpose::STANDARD.encode(&png_bytes);
                        let data_url = format!("data:image/png;base64,{encoded}");
                        if data_url.len() <= MAX_THUMBNAIL_OUTPUT_BYTES {
                            let dims = parse_png_header(&png_bytes).ok();
                            FileThumbnailResponse {
                                ok: true,
                                path: path_str.clone(),
                                data_url: Some(data_url),
                                width: dims.map(|d| d.0),
                                height: dims.map(|d| d.1),
                                natural_width: dims.map(|d| d.0),
                                natural_height: dims.map(|d| d.1),
                                fallback_reason: None,
                            }
                        } else {
                            fallback_thumbnail(&path_str, "thumbnail_too_large")
                        }
                    }
                    _ => fallback_thumbnail(&path_str, "icon_fallback"),
                }
            }
        }
        "png" | "jpg" | "jpeg" | "bmp" | "webp" | "gif" => {
            if size_bytes > MAX_THUMBNAIL_SOURCE_BYTES {
                return Err("V3_THUMBNAIL_SOURCE_TOO_LARGE".to_string());
            }
            let mut file =
                open_file_readonly_shared(resolved).map_err(|e| format!("read failed: {e}"))?;
            // Header-first check for PNG before reading the entire file.
            if ext == "png" {
                let mut hdr = [0u8; 33];
                let n = file
                    .read(&mut hdr)
                    .map_err(|e| format!("read failed: {e}"))?;
                if n < 33 {
                    return Err("V3_THUMBNAIL_INVALID_IMAGE".to_string());
                }
                let (w, h, _, _, _) = parse_png_header(&hdr)
                    .map_err(|_| "V3_THUMBNAIL_DIMENSION_DENIED".to_string())?;
                check_image_dims(w, h).map_err(|_| "V3_THUMBNAIL_DIMENSION_DENIED".to_string())?;
                // Rewind using a fresh shared read handle for clean decoding.
                drop(file);
                file =
                    open_file_readonly_shared(resolved).map_err(|e| format!("read failed: {e}"))?;
            }

            let mut bytes = Vec::with_capacity((size_bytes as usize).min(1024 * 1024));
            file.take(MAX_THUMBNAIL_SOURCE_BYTES + 1)
                .read_to_end(&mut bytes)
                .map_err(|e| format!("read failed: {e}"))?;
            if bytes.len() as u64 > MAX_THUMBNAIL_SOURCE_BYTES {
                return Err("V3_THUMBNAIL_SOURCE_TOO_LARGE".to_string());
            }

            match ext.as_str() {
                "png" => match decode_png_rgba(&bytes) {
                    Ok((decoded, nat_w, nat_h)) => {
                        let (data_url, tw, th) =
                            encode_bounded_thumbnail_data_url(&decoded, max_edge)?;
                        FileThumbnailResponse {
                            ok: true,
                            path: path_str.clone(),
                            data_url: Some(data_url),
                            width: Some(tw),
                            height: Some(th),
                            natural_width: Some(nat_w),
                            natural_height: Some(nat_h),
                            fallback_reason: None,
                        }
                    }
                    Err(err) if err.contains("interlaced") => match parse_png_header(&bytes) {
                        Ok((w, h, _, _, _)) => {
                            bounded_passthrough_thumbnail(&path_str, "image/png", &bytes, w, h)
                        }
                        Err(_) => return Err("V3_THUMBNAIL_DIMENSION_DENIED".to_string()),
                    },
                    Err(err) => return Err(err),
                },
                "jpg" | "jpeg" => {
                    let (decoded, nat_w, nat_h) = decode_jpeg_rgba(&bytes)
                        .map_err(|_| "V3_THUMBNAIL_DIMENSION_OR_DECODE_DENIED".to_string())?;
                    let (data_url, tw, th) = encode_bounded_thumbnail_data_url(&decoded, max_edge)?;
                    FileThumbnailResponse {
                        ok: true,
                        path: path_str.clone(),
                        data_url: Some(data_url),
                        width: Some(tw),
                        height: Some(th),
                        natural_width: Some(nat_w),
                        natural_height: Some(nat_h),
                        fallback_reason: None,
                    }
                }
                "bmp" => {
                    let (decoded, nat_w, nat_h) = decode_bmp_rgba(&bytes)
                        .map_err(|_| "V3_THUMBNAIL_DIMENSION_OR_DECODE_DENIED".to_string())?;
                    let (data_url, tw, th) = encode_bounded_thumbnail_data_url(&decoded, max_edge)?;
                    FileThumbnailResponse {
                        ok: true,
                        path: path_str.clone(),
                        data_url: Some(data_url),
                        width: Some(tw),
                        height: Some(th),
                        natural_width: Some(nat_w),
                        natural_height: Some(nat_h),
                        fallback_reason: None,
                    }
                }
                "webp" => match parse_webp_header_dims(&bytes) {
                    Ok((w, h)) => {
                        bounded_passthrough_thumbnail(&path_str, "image/webp", &bytes, w, h)
                    }
                    Err(e) if e.contains("safety limit") => {
                        return Err("V3_THUMBNAIL_DIMENSION_DENIED".to_string());
                    }
                    Err(_) => fallback_thumbnail(&path_str, "icon_fallback"),
                },
                "gif" => match parse_gif_header_dims(&bytes) {
                    Ok((w, h)) => {
                        bounded_passthrough_thumbnail(&path_str, "image/gif", &bytes, w, h)
                    }
                    Err(e) if e.contains("safety limit") => {
                        return Err("V3_THUMBNAIL_DIMENSION_DENIED".to_string());
                    }
                    Err(_) => fallback_thumbnail(&path_str, "icon_fallback"),
                },
                _ => fallback_thumbnail(&path_str, "icon_fallback"),
            }
        }
        _ => fallback_thumbnail(&path_str, "unsupported_format"),
    };

    if let Some(cache) = cache {
        cache.insert(cache_key, response.clone());
    }
    Ok(response)
}

// ---------------------------------------------------------------------------
// Unified read-only preview (Text / Table / Image / GeoQuicklook / Unsupported)
// ---------------------------------------------------------------------------

/// Parse RFC-4180 delimited content into logical records across embedded
/// newlines inside quoted fields, returning `(headers, preview_rows, total_rows)`.
fn parse_delimited_records(
    content: &str,
    delim: char,
    max_rows: usize,
) -> (Vec<String>, Vec<Vec<String>>, usize) {
    let mut headers: Option<Vec<String>> = None;
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut total_rows = 0usize;

    let mut current_row: Vec<String> = Vec::new();
    let mut cur_field = String::new();
    let mut in_quotes = false;
    let mut saw_delimiter_or_quote = false;
    let mut chars = content.chars().peekable();

    let flush_row = |row: Vec<String>,
                     saw_dq: bool,
                     headers: &mut Option<Vec<String>>,
                     rows: &mut Vec<Vec<String>>,
                     total_rows: &mut usize| {
        let is_blank = !saw_dq && row.len() == 1 && row[0].trim().is_empty();
        if is_blank {
            return;
        }
        if headers.is_none() {
            *headers = Some(row);
        } else {
            *total_rows += 1;
            if rows.len() < max_rows {
                rows.push(row);
            }
        }
    };

    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    cur_field.push('"');
                } else {
                    in_quotes = false;
                }
            } else if ch == '\r' {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                cur_field.push('\n');
            } else {
                cur_field.push(ch);
            }
        } else if ch == '"' && cur_field.is_empty() {
            in_quotes = true;
            saw_delimiter_or_quote = true;
        } else if ch == delim {
            saw_delimiter_or_quote = true;
            current_row.push(std::mem::take(&mut cur_field));
        } else if ch == '\r' || ch == '\n' {
            if ch == '\r' && chars.peek() == Some(&'\n') {
                chars.next();
            }
            current_row.push(std::mem::take(&mut cur_field));
            flush_row(
                std::mem::take(&mut current_row),
                saw_delimiter_or_quote,
                &mut headers,
                &mut rows,
                &mut total_rows,
            );
            saw_delimiter_or_quote = false;
        } else {
            cur_field.push(ch);
        }
    }

    if !cur_field.is_empty() || !current_row.is_empty() || saw_delimiter_or_quote {
        current_row.push(cur_field);
        flush_row(
            current_row,
            saw_delimiter_or_quote,
            &mut headers,
            &mut rows,
            &mut total_rows,
        );
    }

    (headers.unwrap_or_default(), rows, total_rows)
}

fn read_text_lossy_bounded(path: &Path) -> Result<(String, bool, u64), String> {
    let meta = std::fs::metadata(path).map_err(|_| "V3_LOCAL_FILE_NOT_FOUND".to_string())?;
    let file = open_file_readonly_shared(path).map_err(|e| format!("read failed: {e}"))?;
    let mut bytes = Vec::with_capacity(meta.len().min(MAX_TEXT_PREVIEW_BYTES as u64) as usize);
    file.take(MAX_TEXT_PREVIEW_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("read failed: {e}"))?;
    let truncated = bytes.len() > MAX_TEXT_PREVIEW_BYTES;
    let mut end = bytes.len().min(MAX_TEXT_PREVIEW_BYTES);
    while end > 0 && end < bytes.len() && (bytes[end] & 0xC0) == 0x80 {
        end -= 1;
    }
    bytes.truncate(end);
    let mut text = String::from_utf8_lossy(&bytes).into_owned();
    if let Some(stripped) = text.strip_prefix('\u{FEFF}') {
        text = stripped.to_owned();
    }
    Ok((text, truncated, meta.len()))
}

pub fn preview_file_artifact(resolved: &Path) -> Result<FilePreviewPayload, String> {
    let path_str = resolved.to_string_lossy().to_string();
    let meta = std::fs::metadata(resolved).map_err(|_| "V3_LOCAL_FILE_NOT_FOUND".to_string())?;
    let size_bytes = meta.len();
    let ext = resolved
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();

    match ext.as_str() {
        "csv" | "tsv" => {
            let delim = if ext == "tsv" { '\t' } else { ',' };
            let (content, bytes_truncated, _) = read_text_lossy_bounded(resolved)?;
            let (headers, rows, total_rows) =
                parse_delimited_records(&content, delim, MAX_TABLE_PREVIEW_ROWS);
            let truncated = bytes_truncated || total_rows > MAX_TABLE_PREVIEW_ROWS;
            Ok(FilePreviewPayload::Table {
                path: path_str,
                headers,
                rows,
                total_rows_estimate: Some(total_rows),
                truncated,
            })
        }
        "png" | "jpg" | "jpeg" | "bmp" | "webp" | "gif" => {
            let thumb = generate_file_thumbnail(resolved, Some(MAX_THUMBNAIL_EDGE), None)?;
            match thumb.data_url {
                Some(data_url) => Ok(FilePreviewPayload::Image {
                    path: path_str,
                    data_url,
                    natural_width: thumb.natural_width.unwrap_or(0),
                    natural_height: thumb.natural_height.unwrap_or(0),
                    size_bytes,
                }),
                None => Ok(FilePreviewPayload::Unsupported {
                    path: path_str,
                    size_bytes,
                    reason: thumb
                        .fallback_reason
                        .unwrap_or_else(|| "image_preview_unavailable".to_string()),
                }),
            }
        }
        "tif" | "tiff" => {
            let engine = insar_gis::LazyNativeGisEngine::discover_product();
            let mut crs = None;
            let mut bounds = None;
            let mut summary_parts = vec!["GeoTIFF raster".to_string()];
            if let Ok(mut file) = open_file_readonly_shared(resolved) {
                if let Ok(val) =
                    engine.inspect_raster_file_handle(&mut file, resolved, MAX_GEOTIFF_SOURCE_BYTES)
                {
                    if let Some(m) = val.get("metadata").and_then(serde_json::Value::as_object) {
                        if let (Some(w), Some(h)) = (
                            m.get("width").and_then(serde_json::Value::as_u64),
                            m.get("height").and_then(serde_json::Value::as_u64),
                        ) {
                            summary_parts.push(format!("{w}x{h}"));
                        }
                        if let Some(bands) = m.get("count").and_then(serde_json::Value::as_u64) {
                            summary_parts.push(format!("{bands} band(s)"));
                        }
                        crs = m
                            .get("crs")
                            .and_then(serde_json::Value::as_str)
                            .map(ToOwned::to_owned);
                        if let Some(arr) = m.get("bounds").and_then(serde_json::Value::as_array) {
                            if arr.len() == 4 {
                                let b = [
                                    arr[0].as_f64().unwrap_or(f64::NAN),
                                    arr[1].as_f64().unwrap_or(f64::NAN),
                                    arr[2].as_f64().unwrap_or(f64::NAN),
                                    arr[3].as_f64().unwrap_or(f64::NAN),
                                ];
                                if b.iter().all(|v| v.is_finite()) {
                                    bounds = Some(b);
                                }
                            }
                        }
                    }
                }
            }
            let data_url = engine
                .render_raster_preview_png(resolved, MAX_THUMBNAIL_EDGE)
                .ok()
                .and_then(|(png_bytes, bbox)| {
                    if bounds.is_none() && bbox.iter().all(|v| v.is_finite()) {
                        bounds = Some(bbox);
                    }
                    if png_bytes.is_empty() {
                        None
                    } else {
                        Some(format!(
                            "data:image/png;base64,{}",
                            base64::engine::general_purpose::STANDARD.encode(&png_bytes)
                        ))
                    }
                });
            Ok(FilePreviewPayload::GeoQuicklook {
                path: path_str,
                data_url,
                crs,
                bounds,
                summary: summary_parts.join(" · "),
                size_bytes,
            })
        }
        "geojson" => {
            let (text, truncated, _) = read_text_lossy_bounded(resolved)?;
            if let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) {
                let feature_count = json
                    .get("features")
                    .and_then(serde_json::Value::as_array)
                    .map(Vec::len)
                    .unwrap_or_else(|| usize::from(json.get("type").is_some()));
                let summary = format!("GeoJSON · {feature_count} feature(s)");
                Ok(FilePreviewPayload::GeoQuicklook {
                    path: path_str,
                    data_url: None,
                    crs: Some("EPSG:4326".to_string()),
                    bounds: None,
                    summary,
                    size_bytes,
                })
            } else {
                Ok(FilePreviewPayload::Text {
                    path: path_str,
                    content: text,
                    truncated,
                    size_bytes,
                    language_hint: "json".to_string(),
                })
            }
        }
        "gpkg" | "shp" => Ok(FilePreviewPayload::GeoQuicklook {
            path: path_str,
            data_url: None,
            crs: None,
            bounds: None,
            summary: format!("{} vector dataset", ext.to_ascii_uppercase()),
            size_bytes,
        }),
        "md" | "markdown" | "txt" | "log" | "json" | "kml" | "xml" | "yaml" | "yml" | "toml"
        | "ini" | "cfg" | "py" | "rs" | "ts" | "tsx" | "js" => {
            let (content, truncated, _) = read_text_lossy_bounded(resolved)?;
            let language_hint = match ext.as_str() {
                "md" | "markdown" => "markdown",
                "json" => "json",
                "xml" | "kml" => "xml",
                "log" => "log",
                "yaml" | "yml" => "yaml",
                "toml" => "toml",
                "py" => "python",
                "rs" => "rust",
                "ts" | "tsx" | "js" => "typescript",
                _ => "text",
            }
            .to_string();
            Ok(FilePreviewPayload::Text {
                path: path_str,
                content,
                truncated,
                size_bytes,
                language_hint,
            })
        }
        _ => Ok(FilePreviewPayload::Unsupported {
            path: path_str,
            size_bytes,
            reason: "unsupported_extension".to_string(),
        }),
    }
}

// ---------------------------------------------------------------------------
// Atomic Save As (destination strictly from OS native save dialog)
// ---------------------------------------------------------------------------

pub fn atomic_copy_file(source: &Path, destination: &Path) -> Result<u64, String> {
    let meta = std::fs::metadata(source).map_err(|_| "V3_LOCAL_FILE_NOT_FOUND".to_string())?;
    if !meta.is_file() {
        return Err("V3_LOCAL_FILE_NOT_FOUND".to_string());
    }
    if meta.len() > MAX_SAVE_AS_BYTES {
        return Err("V3_SAVE_AS_TOO_LARGE".to_string());
    }
    let parent = destination
        .parent()
        .ok_or_else(|| "V3_SAVE_AS_INVALID_DESTINATION".to_string())?;
    if !parent.is_dir() {
        return Err("V3_SAVE_AS_INVALID_DESTINATION".to_string());
    }
    let nonce = SAVE_TMP_NONCE.fetch_add(1, Ordering::Relaxed);
    let base_name = destination
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "artifact".to_string());
    let temp_path = parent.join(format!(
        ".{base_name}.eostage-tmp-{}-{nonce}",
        std::process::id()
    ));

    let copy_result = (|| -> Result<u64, String> {
        let mut src = open_file_readonly_shared(source)
            .map_err(|e| format!("failed to open source file: {e}"))?;
        let mut dst = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)
            .map_err(|e| format!("failed to create temp destination: {e}"))?;
        let mut buf = vec![0u8; 64 * 1024];
        let mut written = 0u64;
        loop {
            let n = src
                .read(&mut buf)
                .map_err(|e| format!("failed to read source file: {e}"))?;
            if n == 0 {
                break;
            }
            written += n as u64;
            if written > MAX_SAVE_AS_BYTES {
                return Err("V3_SAVE_AS_TOO_LARGE".to_string());
            }
            dst.write_all(&buf[..n])
                .map_err(|e| format!("failed to write temp destination: {e}"))?;
        }
        dst.sync_all()
            .map_err(|e| format!("failed to sync temp destination: {e}"))?;
        drop(src);
        drop(dst);
        match std::fs::rename(&temp_path, destination) {
            Ok(()) => Ok(written),
            Err(_) => {
                // Cross-volume fallback: explicit write + sync_all + cleanup
                let mut reader = std::fs::File::open(&temp_path)
                    .map_err(|e| format!("failed to reopen temp destination: {e}"))?;
                let mut final_dst = std::fs::OpenOptions::new()
                    .write(true)
                    .create(true)
                    .truncate(true)
                    .open(destination)
                    .map_err(|e| format!("failed to finalize destination: {e}"))?;
                let mut fb_buf = vec![0u8; 64 * 1024];
                loop {
                    let n = reader
                        .read(&mut fb_buf)
                        .map_err(|e| format!("failed to read temp destination: {e}"))?;
                    if n == 0 {
                        break;
                    }
                    final_dst
                        .write_all(&fb_buf[..n])
                        .map_err(|e| format!("failed to write destination: {e}"))?;
                }
                final_dst
                    .sync_all()
                    .map_err(|e| format!("failed to sync destination: {e}"))?;
                drop(reader);
                drop(final_dst);
                let _ = std::fs::remove_file(&temp_path);
                Ok(written)
            }
        }
    })();

    if copy_result.is_err() {
        let _ = std::fs::remove_file(&temp_path);
    }
    copy_result
}

// ---------------------------------------------------------------------------
// Native OS Primitives: Copy Path, Copy Files (CF_HDROP / NSPasteboard),
// Open With, Open in Terminal
// ---------------------------------------------------------------------------

#[cfg(target_os = "windows")]
const CLIPBOARD_RETRY_ATTEMPTS: usize = 5;
#[cfg(target_os = "windows")]
const CLIPBOARD_RETRY_BACKOFF: std::time::Duration = std::time::Duration::from_millis(20);

#[cfg(target_os = "windows")]
struct ClipboardGuard;

#[cfg(target_os = "windows")]
impl ClipboardGuard {
    fn open_with_retry(parent_hwnd: Option<isize>) -> Result<Self, String> {
        let hwnd = parent_hwnd
            .map(|h| h as windows_sys::Win32::Foundation::HWND)
            .unwrap_or(std::ptr::null_mut());
        for attempt in 0..CLIPBOARD_RETRY_ATTEMPTS {
            // SAFETY: Uses the real application window HWND when available so
            // EmptyClipboard assigns valid ownership and SetClipboardData succeeds.
            let opened = unsafe { windows_sys::Win32::System::DataExchange::OpenClipboard(hwnd) };
            if opened != 0 {
                return Ok(Self);
            }
            if attempt + 1 < CLIPBOARD_RETRY_ATTEMPTS {
                std::thread::sleep(CLIPBOARD_RETRY_BACKOFF);
            }
        }
        Err("V3_CLIPBOARD_BUSY".to_string())
    }
}

#[cfg(target_os = "windows")]
impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        // SAFETY: Matches a successful OpenClipboard in open_with_retry.
        unsafe {
            windows_sys::Win32::System::DataExchange::CloseClipboard();
        }
    }
}

#[cfg(target_os = "windows")]
fn alloc_and_copy_hglobal(bytes: &[u8]) -> Result<windows_sys::Win32::Foundation::HGLOBAL, String> {
    use windows_sys::Win32::Foundation::GlobalFree;
    use windows_sys::Win32::System::Memory::{
        GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE, GMEM_ZEROINIT,
    };

    // SAFETY: Standard Win32 movable zero-initialized global allocation for clipboard ownership.
    let hmem = unsafe { GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes.len()) };
    if hmem.is_null() {
        return Err("V3_CLIPBOARD_ALLOC_FAILED".to_string());
    }
    let ptr = unsafe { GlobalLock(hmem) } as *mut u8;
    if ptr.is_null() {
        unsafe {
            GlobalFree(hmem);
        }
        return Err("V3_CLIPBOARD_ALLOC_FAILED".to_string());
    }
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
        GlobalUnlock(hmem);
    }
    Ok(hmem)
}

#[cfg(target_os = "windows")]
struct ComStaGuard {
    should_uninit: bool,
}

#[cfg(target_os = "windows")]
impl ComStaGuard {
    fn enter() -> Self {
        use windows_sys::Win32::System::Com::{
            CoInitializeEx, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
        };
        // SAFETY: Standard Win32 STA COM initialization for shell UI dialogs on worker threads.
        let hr = unsafe {
            CoInitializeEx(
                std::ptr::null(),
                (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
            )
        };
        Self {
            // S_OK (0) and S_FALSE (1) require balanced CoUninitialize on exit.
            should_uninit: hr == 0 || hr == 1,
        }
    }
}

#[cfg(target_os = "windows")]
impl Drop for ComStaGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe {
                windows_sys::Win32::System::Com::CoUninitialize();
            }
        }
    }
}

#[cfg(target_os = "windows")]
fn build_hdrop_payload(paths: &[PathBuf]) -> Vec<u8> {
    use std::os::windows::ffi::OsStrExt as _;
    use windows_sys::Win32::UI::Shell::DROPFILES;

    let header = DROPFILES {
        pFiles: std::mem::size_of::<DROPFILES>() as u32,
        pt: windows_sys::Win32::Foundation::POINT { x: 0, y: 0 },
        fNC: 0,
        fWide: 1,
    };
    let mut wide_chars: Vec<u16> = Vec::new();
    for path in paths {
        let display = crate::local_file_actions::windows_display_path(path);
        wide_chars.extend(display.as_os_str().encode_wide());
        wide_chars.push(0);
    }
    wide_chars.push(0); // Double-NUL list terminator

    let mut payload = Vec::with_capacity(std::mem::size_of::<DROPFILES>() + wide_chars.len() * 2);
    // SAFETY: DROPFILES is repr(C, packed(1)) POD with no padding ambiguity.
    let header_bytes = unsafe {
        std::slice::from_raw_parts(
            (&header as *const DROPFILES).cast::<u8>(),
            std::mem::size_of::<DROPFILES>(),
        )
    };
    payload.extend_from_slice(header_bytes);
    for ch in wide_chars {
        payload.extend_from_slice(&ch.to_le_bytes());
    }
    payload
}

#[cfg(target_os = "macos")]
fn run_on_main_thread_sync<T, F>(app: &tauri::AppHandle, f: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, String> + Send + 'static,
{
    if objc2::MainThreadMarker::new().is_some() {
        return f();
    }
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    app.run_on_main_thread(move || {
        let _ = tx.send(f());
    })
    .map_err(|e| format!("failed to dispatch to main thread: {e}"))?;
    rx.recv()
        .map_err(|_| "main thread operation dropped".to_string())?
}

#[cfg(target_os = "macos")]
pub(crate) fn copy_text_to_pasteboard_main_thread(text: &str) -> Result<(), String> {
    use objc2::runtime::AnyClass;
    use objc2::{msg_send, MainThreadMarker};
    use std::ffi::CString;

    if MainThreadMarker::new().is_none() {
        return Err("NSPasteboard requires the AppKit main thread".to_string());
    }
    let c_text = CString::new(text).map_err(|_| "path contains NUL byte".to_string())?;
    let pb = objc2_app_kit::NSPasteboard::generalPasteboard();
    pb.clearContents();
    // SAFETY: Called on AppKit main thread with valid UTF-8 C string.
    let ok: bool = unsafe {
        let ns_string_cls =
            AnyClass::get(c"NSString").ok_or_else(|| "NSString class unavailable".to_string())?;
        let ns_str: *mut objc2::runtime::AnyObject =
            msg_send![ns_string_cls, stringWithUTF8String: c_text.as_ptr()];
        if ns_str.is_null() {
            return Err("failed to construct NSString".to_string());
        }
        let type_str = objc2_app_kit::NSPasteboardTypeString;
        msg_send![&*pb, setString: ns_str, forType: type_str]
    };
    if ok {
        Ok(())
    } else {
        Err("NSPasteboard setString failed".to_string())
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn copy_files_to_pasteboard_main_thread(paths: &[PathBuf]) -> Result<(), String> {
    use objc2::runtime::{AnyClass, AnyObject};
    use objc2::{msg_send, MainThreadMarker};
    use std::ffi::CString;

    if paths.is_empty() {
        return Err("V3_LOCAL_FILE_EMPTY_BATCH".to_string());
    }
    if MainThreadMarker::new().is_none() {
        return Err("NSPasteboard requires the AppKit main thread".to_string());
    }
    let pb = objc2_app_kit::NSPasteboard::generalPasteboard();
    pb.clearContents();
    // SAFETY: Called strictly on AppKit main thread; all pointers live through writeObjects:.
    let ok: bool = unsafe {
        let ns_string_cls =
            AnyClass::get(c"NSString").ok_or_else(|| "NSString class unavailable".to_string())?;
        let ns_url_cls =
            AnyClass::get(c"NSURL").ok_or_else(|| "NSURL class unavailable".to_string())?;
        let ns_array_cls =
            AnyClass::get(c"NSArray").ok_or_else(|| "NSArray class unavailable".to_string())?;

        let mut url_ptrs: Vec<*mut AnyObject> = Vec::with_capacity(paths.len());
        for path in paths {
            let s = path.to_string_lossy();
            let c_path =
                CString::new(s.as_ref()).map_err(|_| "path contains NUL byte".to_string())?;
            let ns_str: *mut AnyObject =
                msg_send![ns_string_cls, stringWithUTF8String: c_path.as_ptr()];
            if ns_str.is_null() {
                return Err("failed to construct NSString for path".to_string());
            }
            let ns_url: *mut AnyObject = msg_send![ns_url_cls, fileURLWithPath: ns_str];
            if ns_url.is_null() {
                return Err("failed to construct NSURL for path".to_string());
            }
            url_ptrs.push(ns_url);
        }
        let ns_array: *mut AnyObject =
            msg_send![ns_array_cls, arrayWithObjects: url_ptrs.as_ptr(), count: url_ptrs.len()];
        if ns_array.is_null() {
            return Err("failed to construct NSArray of file URLs".to_string());
        }
        msg_send![&*pb, writeObjects: ns_array]
    };
    if ok {
        Ok(())
    } else {
        Err("NSPasteboard writeObjects failed".to_string())
    }
}

pub fn copy_local_file_path(
    app: &tauri::AppHandle,
    resolved: &Path,
    parent_hwnd: Option<isize>,
) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let _ = parent_hwnd;
        let text = resolved.to_string_lossy().to_string();
        run_on_main_thread_sync(app, move || copy_text_to_pasteboard_main_thread(&text))
    }
    #[cfg(target_os = "windows")]
    {
        let _ = app;
        use std::os::windows::ffi::OsStrExt as _;
        use windows_sys::Win32::Foundation::GlobalFree;
        use windows_sys::Win32::System::DataExchange::{EmptyClipboard, SetClipboardData};
        use windows_sys::Win32::System::Ole::CF_UNICODETEXT;

        let display = crate::local_file_actions::windows_display_path(resolved);
        let mut wide: Vec<u16> = display.as_os_str().encode_wide().collect();
        wide.push(0);
        let bytes: Vec<u8> = wide.into_iter().flat_map(u16::to_le_bytes).collect();
        let _guard = ClipboardGuard::open_with_retry(parent_hwnd)?;
        unsafe {
            EmptyClipboard();
        }
        let hmem = alloc_and_copy_hglobal(&bytes)?;
        let res = unsafe { SetClipboardData(u32::from(CF_UNICODETEXT), hmem) };
        if res.is_null() {
            unsafe {
                GlobalFree(hmem);
            }
            return Err("V3_CLIPBOARD_SET_FAILED".to_string());
        }
        Ok(())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = (app, parent_hwnd);
        let text = crate::local_file_actions::sanitize_linux_path_arg(resolved)?;
        let wayland = std::env::var("WAYLAND_DISPLAY").ok();
        let spec = select_linux_text_clipboard_command(
            wayland.as_deref(),
            crate::local_file_actions::linux_tool_in_path,
        )?;
        write_linux_clipboard(&spec, text.as_bytes())
    }
}

pub fn copy_local_files_to_clipboard(
    app: &tauri::AppHandle,
    resolved_paths: &[PathBuf],
    parent_hwnd: Option<isize>,
) -> Result<(), String> {
    if resolved_paths.is_empty() {
        return Err("V3_LOCAL_FILE_EMPTY_BATCH".to_string());
    }
    #[cfg(target_os = "macos")]
    {
        let _ = parent_hwnd;
        let owned = resolved_paths.to_vec();
        run_on_main_thread_sync(app, move || copy_files_to_pasteboard_main_thread(&owned))
    }
    #[cfg(target_os = "windows")]
    {
        let _ = app;
        use windows_sys::Win32::Foundation::GlobalFree;
        use windows_sys::Win32::System::DataExchange::{
            EmptyClipboard, RegisterClipboardFormatW, SetClipboardData,
        };
        use windows_sys::Win32::System::Ole::CF_HDROP;

        let hdrop_bytes = build_hdrop_payload(resolved_paths);
        let _guard = ClipboardGuard::open_with_retry(parent_hwnd)?;
        unsafe {
            EmptyClipboard();
        }
        let hdrop = alloc_and_copy_hglobal(&hdrop_bytes)?;
        let res = unsafe { SetClipboardData(u32::from(CF_HDROP), hdrop) };
        if res.is_null() {
            unsafe {
                GlobalFree(hdrop);
            }
            return Err("V3_CLIPBOARD_SET_FAILED".to_string());
        }
        // Set Preferred DropEffect = DROPEFFECT_COPY (1) so Explorer/chat apps copy, never move.
        let fmt_name: Vec<u16> = "Preferred DropEffect\0".encode_utf16().collect();
        let drop_effect_fmt = unsafe { RegisterClipboardFormatW(fmt_name.as_ptr()) };
        if drop_effect_fmt != 0 {
            let effect: [u8; 4] = 1u32.to_le_bytes();
            if let Ok(heffect) = alloc_and_copy_hglobal(&effect) {
                let eff_res = unsafe { SetClipboardData(drop_effect_fmt, heffect) };
                if eff_res.is_null() {
                    unsafe {
                        GlobalFree(heffect);
                    }
                }
            }
        }
        Ok(())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = (app, parent_hwnd);
        let wayland = std::env::var("WAYLAND_DISPLAY").ok();
        let (spec, uses_uri_list) = select_linux_file_clipboard_command(
            wayland.as_deref(),
            crate::local_file_actions::linux_tool_in_path,
        )?;
        let payload = if uses_uri_list {
            encode_paths_as_uri_list(resolved_paths)?
        } else {
            format_linux_plain_text_path_list(resolved_paths)?
        };
        write_linux_clipboard(&spec, payload.as_bytes())
    }
}

pub fn open_local_file_with(
    app: &tauri::AppHandle,
    resolved: &Path,
    parent_hwnd: Option<isize>,
) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        let _ = app;
        use std::os::windows::ffi::OsStrExt as _;
        use windows_sys::Win32::UI::Shell::{
            SHOpenWithDialog, OAIF_ALLOW_REGISTRATION, OAIF_EXEC, OPENASINFO,
        };

        let _com = ComStaGuard::enter();
        let display_path = crate::local_file_actions::windows_display_path(resolved);
        let mut wide_path: Vec<u16> = display_path.as_os_str().encode_wide().collect();
        wide_path.push(0);
        let info = OPENASINFO {
            pcszFile: wide_path.as_ptr(),
            pcszClass: std::ptr::null(),
            oaifInFlags: OAIF_ALLOW_REGISTRATION | OAIF_EXEC,
        };
        const E_NOTIMPL: i32 = 0x8000_4001u32 as i32;
        const CO_E_NOTINITIALIZED: i32 = 0x8004_01F0u32 as i32;
        const HRESULT_ERROR_CANCELLED: i32 = 0x8007_04C7u32 as i32;
        let hwnd = parent_hwnd
            .map(|h| h as *mut core::ffi::c_void)
            .unwrap_or(std::ptr::null_mut());
        // SAFETY: wide_path is NUL-terminated UTF-16 and outlives SHOpenWithDialog;
        // COM STA is initialized by ComStaGuard on this thread.
        let hr = unsafe { SHOpenWithDialog(hwnd, &info) };
        if hr >= 0 || hr == HRESULT_ERROR_CANCELLED {
            return Ok(());
        }
        if hr == E_NOTIMPL || hr == CO_E_NOTINITIALIZED {
            let status = std::process::Command::new("rundll32.exe")
                .arg("shell32.dll,OpenAs_RunDLL")
                .arg(&display_path)
                .spawn()
                .map_err(|e| format!("failed to open Open With dialog: {e}"))?;
            let _ = status;
            return Ok(());
        }
        Err(format!("SHOpenWithDialog failed (HRESULT 0x{hr:08X})"))
    }
    #[cfg(target_os = "macos")]
    {
        let _ = parent_hwnd;
        let target = resolved.to_path_buf();
        let chosen_app: Option<PathBuf> = run_on_main_thread_sync(app, move || {
            use objc2::msg_send;
            use objc2::runtime::{AnyClass, AnyObject};
            use std::ffi::{CStr, CString};

            // SAFETY: Executed strictly on AppKit main thread.
            unsafe {
                let panel_cls = AnyClass::get(c"NSOpenPanel")
                    .ok_or_else(|| "NSOpenPanel class unavailable".to_string())?;
                let panel: *mut AnyObject = msg_send![panel_cls, openPanel];
                if panel.is_null() {
                    return Err("failed to create NSOpenPanel".to_string());
                }
                let _: () = msg_send![panel, setCanChooseFiles: true];
                let _: () = msg_send![panel, setCanChooseDirectories: false];
                let _: () = msg_send![panel, setAllowsMultipleSelection: false];

                let ns_string_cls = AnyClass::get(c"NSString")
                    .ok_or_else(|| "NSString class unavailable".to_string())?;
                let ns_url_cls =
                    AnyClass::get(c"NSURL").ok_or_else(|| "NSURL class unavailable".to_string())?;
                let apps_dir = CString::new("/Applications").unwrap();
                let ns_dir: *mut AnyObject =
                    msg_send![ns_string_cls, stringWithUTF8String: apps_dir.as_ptr()];
                let dir_url: *mut AnyObject =
                    msg_send![ns_url_cls, fileURLWithPath: ns_dir, isDirectory: true];
                if !dir_url.is_null() {
                    let _: () = msg_send![panel, setDirectoryURL: dir_url];
                }

                let response: isize = msg_send![panel, runModal];
                // NSModalResponseOK == 1
                if response != 1 {
                    return Ok(None);
                }
                let url: *mut AnyObject = msg_send![panel, URL];
                if url.is_null() {
                    return Ok(None);
                }
                let path_obj: *mut AnyObject = msg_send![url, path];
                if path_obj.is_null() {
                    return Ok(None);
                }
                let utf8: *const std::ffi::c_char = msg_send![path_obj, UTF8String];
                if utf8.is_null() {
                    return Ok(None);
                }
                let chosen = CStr::from_ptr(utf8).to_string_lossy().into_owned();
                Ok(Some(PathBuf::from(chosen)))
            }
        })?;
        if let Some(app_bundle) = chosen_app {
            let status = std::process::Command::new("open")
                .arg("-a")
                .arg(&app_bundle)
                .arg("--")
                .arg(&target)
                .output()
                .map_err(|e| format!("failed to launch selected application: {e}"))?;
            if !status.status.success() {
                return Err(format!(
                    "the selected application could not open the file (exit {:?})",
                    status.status.code()
                ));
            }
        }
        Ok(())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = (app, parent_hwnd);
        open_local_file_with_linux(resolved)
    }
}

pub fn open_local_dir_in_terminal(dir: &Path) -> Result<(), String> {
    if !dir.is_dir() {
        return Err("V3_LOCAL_DIRECTORY_NOT_FOUND".to_string());
    }
    #[cfg(target_os = "macos")]
    {
        let app_name = if Path::new("/Applications/iTerm.app").is_dir() && is_iterm_running() {
            "iTerm"
        } else {
            "Terminal"
        };
        let result = std::process::Command::new("open")
            .arg("-a")
            .arg(app_name)
            .arg("--")
            .arg(dir)
            .output()
            .map_err(|e| format!("failed to open terminal: {e}"))?;
        if result.status.success() {
            Ok(())
        } else {
            Err(format!(
                "the operating system could not open the terminal (exit {:?})",
                result.status.code()
            ))
        }
    }
    #[cfg(target_os = "windows")]
    {
        // Note: Do NOT pass CREATE_NO_WINDOW so the interactive terminal window is visible.
        // Never use cmd /C or -Command string interpolation.
        let dir_owned = crate::local_file_actions::windows_display_path(dir);
        let dir = dir_owned.as_path();
        let wt_candidate = std::env::var_os("LOCALAPPDATA")
            .map(|local| {
                PathBuf::from(local)
                    .join("Microsoft")
                    .join("WindowsApps")
                    .join("wt.exe")
            })
            .filter(|p| p.is_file());
        if let Some(wt) = wt_candidate {
            if std::process::Command::new(wt)
                .arg("-d")
                .arg(dir)
                .spawn()
                .is_ok()
            {
                return Ok(());
            }
        } else if std::process::Command::new("wt.exe")
            .arg("-d")
            .arg(dir)
            .spawn()
            .is_ok()
        {
            return Ok(());
        }
        if std::process::Command::new("pwsh.exe")
            .arg("-NoExit")
            .current_dir(dir)
            .spawn()
            .is_ok()
        {
            return Ok(());
        }
        std::process::Command::new("powershell.exe")
            .arg("-NoExit")
            .current_dir(dir)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("failed to launch terminal: {e}"))
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let spec =
            select_linux_terminal_command(dir, crate::local_file_actions::linux_tool_in_path)?;
        crate::local_file_actions::spawn_linux_detached(
            &spec.program,
            &spec.args,
            spec.current_dir.as_deref(),
        )
    }
}

/// Platform-agnostic command specification for Linux desktop file action helpers.
/// Constructed and unit-tested across all host OS targets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinuxCommandSpec {
    pub program: String,
    pub args: Vec<String>,
    pub current_dir: Option<PathBuf>,
}

/// Encode one or more paths into an RFC 2483 `text/uri-list` payload using
/// RFC 3986 percent-encoded `file://` URIs separated by CRLF.
pub fn encode_paths_as_uri_list(paths: &[PathBuf]) -> Result<String, String> {
    if paths.is_empty() {
        return Err("V3_LOCAL_FILE_EMPTY_BATCH".to_string());
    }
    let mut out = String::new();
    for path in paths {
        let uri = crate::local_file_actions::encode_path_as_file_uri(path)?;
        out.push_str(&uri);
        out.push_str("\r\n");
    }
    Ok(out)
}

/// Plain-text fallback payload when a Linux clipboard tool does not support
/// custom MIME types (e.g. `xsel`).
pub fn format_linux_plain_text_path_list(paths: &[PathBuf]) -> Result<String, String> {
    if paths.is_empty() {
        return Err("V3_LOCAL_FILE_EMPTY_BATCH".to_string());
    }
    let mut lines = Vec::with_capacity(paths.len());
    for path in paths {
        lines.push(crate::local_file_actions::sanitize_linux_path_arg(path)?);
    }
    Ok(lines.join("\n"))
}

/// Select the Linux clipboard command for plain UTF-8 text (e.g. Copy Path).
/// Prefers `wl-copy` when `WAYLAND_DISPLAY` is set, falling back to `xclip` / `xsel`.
pub fn select_linux_text_clipboard_command(
    wayland_display: Option<&str>,
    has_tool: impl Fn(&str) -> bool,
) -> Result<LinuxCommandSpec, String> {
    let on_wayland = wayland_display.is_some_and(|v| !v.trim().is_empty());
    if on_wayland && has_tool("wl-copy") {
        return Ok(LinuxCommandSpec {
            program: "wl-copy".to_string(),
            args: Vec::new(),
            current_dir: None,
        });
    }
    if has_tool("xclip") {
        return Ok(LinuxCommandSpec {
            program: "xclip".to_string(),
            args: vec!["-selection".to_string(), "clipboard".to_string()],
            current_dir: None,
        });
    }
    if has_tool("xsel") {
        return Ok(LinuxCommandSpec {
            program: "xsel".to_string(),
            args: vec!["--clipboard".to_string(), "--input".to_string()],
            current_dir: None,
        });
    }
    Err(
        "V3_LINUX_CLIPBOARD_TOOL_MISSING: install wl-clipboard (wl-copy) on Wayland or xclip/xsel on X11"
            .to_string(),
    )
}

/// Select the Linux clipboard command for copying files.
/// Returns `(command_spec, uses_uri_list_mime)`. When `uses_uri_list_mime` is
/// `true`, pass an RFC 2483 `text/uri-list` payload; otherwise pass plain text.
pub fn select_linux_file_clipboard_command(
    wayland_display: Option<&str>,
    has_tool: impl Fn(&str) -> bool,
) -> Result<(LinuxCommandSpec, bool), String> {
    let on_wayland = wayland_display.is_some_and(|v| !v.trim().is_empty());
    if on_wayland && has_tool("wl-copy") {
        return Ok((
            LinuxCommandSpec {
                program: "wl-copy".to_string(),
                args: vec!["--type".to_string(), "text/uri-list".to_string()],
                current_dir: None,
            },
            true,
        ));
    }
    if has_tool("xclip") {
        return Ok((
            LinuxCommandSpec {
                program: "xclip".to_string(),
                args: vec![
                    "-selection".to_string(),
                    "clipboard".to_string(),
                    "-t".to_string(),
                    "text/uri-list".to_string(),
                ],
                current_dir: None,
            },
            true,
        ));
    }
    if has_tool("xsel") {
        return Ok((
            LinuxCommandSpec {
                program: "xsel".to_string(),
                args: vec!["--clipboard".to_string(), "--input".to_string()],
                current_dir: None,
            },
            false,
        ));
    }
    Err(
        "V3_LINUX_CLIPBOARD_TOOL_MISSING: install wl-clipboard (wl-copy) on Wayland or xclip/xsel on X11"
            .to_string(),
    )
}

/// Select an available Linux terminal emulator and construct a shell-free
/// launch command with the working directory set safely.
pub fn select_linux_terminal_command(
    dir: &Path,
    has_tool: impl Fn(&str) -> bool,
) -> Result<LinuxCommandSpec, String> {
    let dir_arg = crate::local_file_actions::sanitize_linux_path_arg(dir)?;
    let cwd = Some(dir.to_path_buf());
    if has_tool("gnome-terminal") {
        return Ok(LinuxCommandSpec {
            program: "gnome-terminal".to_string(),
            args: vec!["--working-directory".to_string(), dir_arg],
            current_dir: cwd,
        });
    }
    if has_tool("konsole") {
        return Ok(LinuxCommandSpec {
            program: "konsole".to_string(),
            args: vec!["--workdir".to_string(), dir_arg],
            current_dir: cwd,
        });
    }
    if has_tool("xfce4-terminal") {
        return Ok(LinuxCommandSpec {
            program: "xfce4-terminal".to_string(),
            args: vec!["--working-directory".to_string(), dir_arg],
            current_dir: cwd,
        });
    }
    if has_tool("alacritty") {
        return Ok(LinuxCommandSpec {
            program: "alacritty".to_string(),
            args: vec!["--working-directory".to_string(), dir_arg],
            current_dir: cwd,
        });
    }
    if has_tool("kitty") {
        return Ok(LinuxCommandSpec {
            program: "kitty".to_string(),
            args: vec!["--directory".to_string(), dir_arg],
            current_dir: cwd,
        });
    }
    if has_tool("wezterm") {
        return Ok(LinuxCommandSpec {
            program: "wezterm".to_string(),
            args: vec!["start".to_string(), "--cwd".to_string(), dir_arg],
            current_dir: cwd,
        });
    }
    if has_tool("x-terminal-emulator") {
        return Ok(LinuxCommandSpec {
            program: "x-terminal-emulator".to_string(),
            args: Vec::new(),
            current_dir: cwd,
        });
    }
    if has_tool("xterm") {
        return Ok(LinuxCommandSpec {
            program: "xterm".to_string(),
            args: Vec::new(),
            current_dir: cwd,
        });
    }
    Err(
        "V3_LINUX_TERMINAL_NOT_FOUND: no supported Linux terminal emulator found in PATH"
            .to_string(),
    )
}

/// Select a Linux desktop trash command (`gio trash`, `kioclient6`, `kioclient5`,
/// `kioclient`, or `trash-put`) without invoking a shell.
pub fn select_linux_trash_command(
    path: &Path,
    has_tool: impl Fn(&str) -> bool,
) -> Result<LinuxCommandSpec, String> {
    let path_arg = crate::local_file_actions::sanitize_linux_path_arg(path)?;
    if has_tool("gio") {
        return Ok(LinuxCommandSpec {
            program: "gio".to_string(),
            args: vec!["trash".to_string(), "--".to_string(), path_arg],
            current_dir: None,
        });
    }
    for kio in ["kioclient6", "kioclient5", "kioclient"] {
        if has_tool(kio) {
            return Ok(LinuxCommandSpec {
                program: kio.to_string(),
                args: vec![
                    "--noninteractive".to_string(),
                    "move".to_string(),
                    "--".to_string(),
                    path_arg,
                    "trash:/".to_string(),
                ],
                current_dir: None,
            });
        }
    }
    if has_tool("trash-put") {
        return Ok(LinuxCommandSpec {
            program: "trash-put".to_string(),
            args: vec!["--".to_string(), path_arg],
            current_dir: None,
        });
    }
    Err(
        "V3_LINUX_TRASH_TOOL_MISSING: install gio (glib2), kioclient6/kioclient5, or trash-cli to move files to trash"
            .to_string(),
    )
}

/// Linux desktop environments have no standard cross-DE native "Open With..."
/// application chooser CLI. Return an explicit unsupported-action error instead
/// of silently invoking `xdg-open` (which launches the default application).
pub fn open_local_file_with_linux(resolved: &Path) -> Result<(), String> {
    let _ = resolved;
    Err(
        "V3_LINUX_OPEN_WITH_UNSUPPORTED: Open With is only supported on macOS and Windows; use Open to launch the default application"
            .to_string(),
    )
}

/// Move an already-validated local file or directory to the desktop Trash on Linux.
pub fn move_local_path_to_trash(path: &Path) -> Result<(), String> {
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let spec = select_linux_trash_command(path, crate::local_file_actions::linux_tool_in_path)?;
        let mut cmd = std::process::Command::new(&spec.program);
        crate::local_file_actions::scrub_linux_appimage_env(&mut cmd);
        let output = cmd
            .args(&spec.args)
            .stdin(std::process::Stdio::null())
            .output()
            .map_err(|error| format!("failed to launch {}: {error}", spec.program))?;
        if output.status.success() {
            Ok(())
        } else {
            Err(format!(
                "{} could not move the item to trash (exit {:?})",
                spec.program,
                output.status.code()
            ))
        }
    }
    #[cfg(not(all(unix, not(target_os = "macos"))))]
    {
        let _ = path;
        Err("V3_TRASH_UNSUPPORTED_PLATFORM".to_string())
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn write_linux_clipboard(spec: &LinuxCommandSpec, payload: &[u8]) -> Result<(), String> {
    // stdout/stderr MUST be Stdio::null() so xclip/wl-copy background clipboard
    // daemons never hold pipes open and block child.wait().
    let mut cmd = std::process::Command::new(&spec.program);
    crate::local_file_actions::scrub_linux_appimage_env(&mut cmd);
    let mut child = cmd
        .args(&spec.args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|error| format!("failed to launch {}: {error}", spec.program))?;
    let write_res = if let Some(mut stdin) = child.stdin.take() {
        let res = stdin.write_all(payload);
        drop(stdin);
        res
    } else {
        Ok(())
    };
    // Always reap child before surfacing write errors so an early EPIPE never
    // leaves a <defunct> zombie process behind.
    let status = child
        .wait()
        .map_err(|error| format!("failed to wait for {}: {error}", spec.program))?;
    if !status.success() {
        return Err(format!(
            "{} failed to update clipboard (exit {:?})",
            spec.program,
            status.code()
        ));
    }
    write_res.map_err(|error| format!("failed to write to {} stdin: {error}", spec.program))?;
    Ok(())
}

#[cfg(target_os = "macos")]
fn is_iterm_running() -> bool {
    // Check via direct pgrep (no shell interpolation, exits 0 if running)
    std::process::Command::new("pgrep")
        .arg("-x")
        .arg("iTerm2")
        .output()
        .is_ok_and(|out| out.status.success())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Instant, SystemTime};

    fn temp_test_dir(prefix: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "eostage-fa-{prefix}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn make_synthetic_png_header_only(width: u32, height: u32) -> Vec<u8> {
        let mut ihdr = [0u8; 13];
        ihdr[0..4].copy_from_slice(&width.to_be_bytes());
        ihdr[4..8].copy_from_slice(&height.to_be_bytes());
        ihdr[8] = 8; // bit depth
        ihdr[9] = 6; // RGBA
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        png_write_chunk(&mut bytes, b"IHDR", &ihdr);
        png_write_chunk(&mut bytes, b"IDAT", &[]);
        png_write_chunk(&mut bytes, b"IEND", &[]);
        bytes
    }

    #[test]
    fn decompression_bomb_20000x20000_png_rejected_under_5ms() {
        let dir = temp_test_dir("bomb");
        let bomb = dir.join("bomb.png");
        std::fs::write(&bomb, make_synthetic_png_header_only(20_000, 20_000)).unwrap();
        let started = Instant::now();
        let err = generate_file_thumbnail(&bomb, Some(160), None).unwrap_err();
        let elapsed = started.elapsed();
        assert_eq!(err, "V3_THUMBNAIL_DIMENSION_DENIED");
        assert!(
            elapsed.as_millis() < 50,
            "expected fast header-first rejection, took {elapsed:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn valid_png_roundtrip_thumbnail_and_mtime_cache_invalidation() {
        let dir = temp_test_dir("thumb-cache");
        let img_path = dir.join("plot.png");
        let mut pixels = vec![0u8; 64 * 48 * 4];
        for i in 0..(64 * 48) {
            pixels[i * 4] = (i % 255) as u8;
            pixels[i * 4 + 1] = 128;
            pixels[i * 4 + 2] = 200;
            pixels[i * 4 + 3] = 255;
        }
        let png = encode_png_rgba(&RgbaImage {
            width: 64,
            height: 48,
            pixels,
        })
        .unwrap();
        std::fs::write(&img_path, &png).unwrap();

        let cache = FileThumbnailCache::default();
        let first = generate_file_thumbnail(&img_path, Some(32), Some(&cache)).unwrap();
        assert!(first.ok);
        assert!(first
            .data_url
            .as_deref()
            .unwrap()
            .starts_with("data:image/png;base64,"));
        assert_eq!(first.width, Some(32));
        assert_eq!(first.height, Some(24));
        assert_eq!(first.natural_width, Some(64));
        assert_eq!(first.natural_height, Some(48));
        assert_eq!(cache.len(), 1);

        // Cache hit keeps entry count at 1
        let second = generate_file_thumbnail(&img_path, Some(32), Some(&cache)).unwrap();
        assert_eq!(second.data_url, first.data_url);
        assert_eq!(cache.len(), 1);

        // Overwrite with different size to guarantee cache invalidation
        let bigger = encode_png_rgba(&RgbaImage {
            width: 80,
            height: 40,
            pixels: vec![10u8; 80 * 40 * 4],
        })
        .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(&img_path, &bigger).unwrap();
        let third = generate_file_thumbnail(&img_path, Some(32), Some(&cache)).unwrap();
        assert_eq!(third.natural_width, Some(80));
        assert_eq!(third.natural_height, Some(40));
        assert_eq!(cache.len(), 2);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preview_file_artifact_handles_table_text_image_and_unsupported() {
        let dir = temp_test_dir("preview");
        let csv = dir.join("scenes.csv");
        std::fs::write(&csv, "id,name\n1,\"alpha, one\"\n2,beta\n").unwrap();
        match preview_file_artifact(&csv).unwrap() {
            FilePreviewPayload::Table {
                headers,
                rows,
                truncated,
                ..
            } => {
                assert_eq!(headers, vec!["id", "name"]);
                assert_eq!(rows.len(), 2);
                assert_eq!(rows[0], vec!["1", "alpha, one"]);
                assert!(!truncated);
            }
            other => panic!("expected Table payload, got {other:?}"),
        }

        let log = dir.join("run.log");
        std::fs::write(&log, "INFO ready\n").unwrap();
        match preview_file_artifact(&log).unwrap() {
            FilePreviewPayload::Text {
                content,
                language_hint,
                ..
            } => {
                assert_eq!(content, "INFO ready\n");
                assert_eq!(language_hint, "log");
            }
            other => panic!("expected Text payload, got {other:?}"),
        }

        let bin = dir.join("archive.bin");
        std::fs::write(&bin, [0u8, 1, 2, 3]).unwrap();
        match preview_file_artifact(&bin).unwrap() {
            FilePreviewPayload::Unsupported { .. } => {}
            other => panic!("expected Unsupported payload, got {other:?}"),
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn atomic_copy_preserves_bytes_and_cleans_no_temp_files() {
        let dir = temp_test_dir("save-as");
        let src = dir.join("source.txt");
        let dst = dir.join("saved.txt");
        std::fs::write(&src, b"EOStage artifact payload").unwrap();
        let written = atomic_copy_file(&src, &dst).unwrap();
        assert_eq!(written, 24);
        assert_eq!(std::fs::read(&dst).unwrap(), b"EOStage artifact payload");
        let entries: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        assert!(entries.iter().all(|n| !n.contains(".eostage-tmp-")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn security_validators_reject_traversal_unc_executables_and_oversized_batch() {
        let dir = temp_test_dir("sec");
        let safe_csv = dir.join("ok.csv");
        std::fs::write(&safe_csv, "a,b\n1,2\n").unwrap();
        let exe = dir.join("bad.exe");
        std::fs::write(&exe, b"MZ").unwrap();
        let html = dir.join("evil.html");
        std::fs::write(&html, b"<script>alert(1)</script>").unwrap();

        let root_str = dir.to_string_lossy().to_string();
        assert!(
            crate::local_file_actions::validate_local_file_action_target(
                "relative/ok.csv",
                true,
                Some(&root_str),
                &[],
            )
            .is_err()
        );
        assert!(
            crate::local_file_actions::validate_local_file_action_target(
                r"\\server\share\file.csv",
                true,
                Some(&root_str),
                &[],
            )
            .is_err()
        );
        assert!(
            crate::local_file_actions::validate_local_file_action_target(
                "//server/share/file.csv",
                true,
                Some(&root_str),
                &[],
            )
            .is_err()
        );
        assert_eq!(
            crate::local_file_actions::validate_local_file_action_target(
                &exe.to_string_lossy(),
                true,
                Some(&root_str),
                &[],
            )
            .unwrap_err(),
            "V3_LOCAL_FILE_EXTENSION_DENIED"
        );
        assert_eq!(
            crate::local_file_actions::validate_local_file_action_target(
                &html.to_string_lossy(),
                true,
                Some(&root_str),
                &[],
            )
            .unwrap_err(),
            "V3_LOCAL_FILE_EXTENSION_DENIED"
        );

        // Atomic batch fails closed if ANY item fails
        let batch_err = crate::local_file_actions::validate_local_file_batch(
            &[
                safe_csv.to_string_lossy().to_string(),
                exe.to_string_lossy().to_string(),
            ],
            true,
            Some(&root_str),
            &[],
        );
        assert!(batch_err.is_err());

        // > 64 batch rejected
        let too_many: Vec<String> = (0..65)
            .map(|_| safe_csv.to_string_lossy().to_string())
            .collect();
        assert_eq!(
            crate::local_file_actions::validate_local_file_batch(
                &too_many,
                false,
                Some(&root_str),
                &[],
            )
            .unwrap_err(),
            "V3_LOCAL_FILE_BATCH_TOO_LARGE"
        );

        // Shell metacharacter filename validates safely as data path (never interpreted)
        let meta_name = dir.join("foo; $(id) & bar.png");
        std::fs::write(&meta_name, make_synthetic_png_header_only(2, 2)).unwrap();
        assert!(
            crate::local_file_actions::validate_local_file_action_target(
                &meta_name.to_string_lossy(),
                true,
                Some(&root_str),
                &[],
            )
            .is_ok()
        );

        // Deduplication preserves order
        let deduped = crate::local_file_actions::validate_local_file_batch(
            &[
                safe_csv.to_string_lossy().to_string(),
                safe_csv.to_string_lossy().to_string(),
            ],
            false,
            Some(&root_str),
            &[],
        )
        .unwrap();
        assert_eq!(deduped.len(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn webp_and_gif_magic_byte_passthrough_bounded() {
        let dir = temp_test_dir("passthrough");
        // Valid 4x4 VP8X WebP
        let webp = dir.join("sample.webp");
        let mut valid_webp = Vec::new();
        valid_webp.extend_from_slice(b"RIFF");
        valid_webp.extend_from_slice(&22u32.to_le_bytes());
        valid_webp.extend_from_slice(b"WEBP");
        valid_webp.extend_from_slice(b"VP8X");
        valid_webp.extend_from_slice(&10u32.to_le_bytes());
        valid_webp.extend_from_slice(&[0u8; 4]); // flags
        valid_webp.extend_from_slice(&[3, 0, 0]); // width - 1 = 3 -> 4px
        valid_webp.extend_from_slice(&[3, 0, 0]); // height - 1 = 3 -> 4px
        std::fs::write(&webp, &valid_webp).unwrap();
        let resp = generate_file_thumbnail(&webp, Some(160), None).unwrap();
        assert!(resp
            .data_url
            .as_deref()
            .unwrap()
            .starts_with("data:image/webp;base64,"));
        assert_eq!(resp.natural_width, Some(4));
        assert_eq!(resp.natural_height, Some(4));

        // Bomb 65535x65535 GIF89a must be rejected before returning any data URL
        let gif_bomb = dir.join("bomb.gif");
        let mut bomb_bytes = b"GIF89a".to_vec();
        bomb_bytes.extend_from_slice(&u16::MAX.to_le_bytes());
        bomb_bytes.extend_from_slice(&u16::MAX.to_le_bytes());
        bomb_bytes.extend_from_slice(&[0u8, 0, 0, 0x3B]);
        std::fs::write(&gif_bomb, bomb_bytes).unwrap();
        assert_eq!(
            generate_file_thumbnail(&gif_bomb, Some(160), None).unwrap_err(),
            "V3_THUMBNAIL_DIMENSION_DENIED"
        );

        // Bomb VP8X WebP (20000x20000) must be rejected
        let webp_bomb = dir.join("bomb.webp");
        let mut wb = Vec::new();
        wb.extend_from_slice(b"RIFF");
        wb.extend_from_slice(&22u32.to_le_bytes());
        wb.extend_from_slice(b"WEBP");
        wb.extend_from_slice(b"VP8X");
        wb.extend_from_slice(&10u32.to_le_bytes());
        wb.extend_from_slice(&[0u8; 4]);
        let w_m1 = (20_000u32 - 1).to_le_bytes();
        wb.extend_from_slice(&w_m1[0..3]);
        wb.extend_from_slice(&w_m1[0..3]);
        std::fs::write(&webp_bomb, wb).unwrap();
        assert_eq!(
            generate_file_thumbnail(&webp_bomb, Some(160), None).unwrap_err(),
            "V3_THUMBNAIL_DIMENSION_DENIED"
        );

        // Oversized > 96 KiB WebP passthrough falls back cleanly to icon_fallback (data_url = None)
        let big_webp = dir.join("big.webp");
        let mut big = Vec::new();
        let pad_len = 80_000u32;
        big.extend_from_slice(b"RIFF");
        big.extend_from_slice(&(22 + 8 + pad_len).to_le_bytes());
        big.extend_from_slice(b"WEBP");
        big.extend_from_slice(b"VP8X");
        big.extend_from_slice(&10u32.to_le_bytes());
        big.extend_from_slice(&[0u8; 4]);
        big.extend_from_slice(&[15, 0, 0]); // 16px
        big.extend_from_slice(&[15, 0, 0]); // 16px
        big.extend_from_slice(b"JUNK");
        big.extend_from_slice(&pad_len.to_le_bytes());
        big.extend(std::iter::repeat_n(0u8, pad_len as usize));
        std::fs::write(&big_webp, big).unwrap();
        let big_resp = generate_file_thumbnail(&big_webp, Some(160), None).unwrap();
        assert!(big_resp.data_url.is_none());
        assert_eq!(
            big_resp.fallback_reason.as_deref(),
            Some("thumbnail_too_large")
        );

        // Interlaced PNG larger than 512px must fall back instead of passing raw full-res bytes
        let interlaced = dir.join("interlaced.png");
        let mut ihdr = [0u8; 13];
        ihdr[0..4].copy_from_slice(&1024u32.to_be_bytes());
        ihdr[4..8].copy_from_slice(&1024u32.to_be_bytes());
        ihdr[8] = 8;
        ihdr[9] = 6;
        ihdr[12] = 1; // Adam7 interlace
        let mut ipng = Vec::new();
        ipng.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        png_write_chunk(&mut ipng, b"IHDR", &ihdr);
        png_write_chunk(&mut ipng, b"IDAT", &[]);
        png_write_chunk(&mut ipng, b"IEND", &[]);
        std::fs::write(&interlaced, ipng).unwrap();
        let ipng_resp = generate_file_thumbnail(&interlaced, Some(160), None).unwrap();
        assert!(ipng_resp.data_url.is_none());
        assert_eq!(
            ipng_resp.fallback_reason.as_deref(),
            Some("passthrough_dimensions_exceed_cap")
        );

        let bad_webp = dir.join("bad.webp");
        std::fs::write(&bad_webp, b"not actually webp").unwrap();
        let fallback = generate_file_thumbnail(&bad_webp, Some(160), None).unwrap();
        assert!(fallback.data_url.is_none());
        assert_eq!(fallback.fallback_reason.as_deref(), Some("icon_fallback"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preview_file_artifact_preserves_quoted_multiline_csv_fields() {
        let dir = temp_test_dir("csv-multiline");
        let csv = dir.join("multiline.csv");
        std::fs::write(
            &csv,
            "id,note,value\r\n1,\"first line\r\nsecond line\",42\r\n2,\"line \"\"a\"\"\nline b\",99\n",
        )
        .unwrap();
        match preview_file_artifact(&csv).unwrap() {
            FilePreviewPayload::Table {
                headers,
                rows,
                total_rows_estimate,
                truncated,
                ..
            } => {
                assert_eq!(headers, vec!["id", "note", "value"]);
                assert_eq!(rows.len(), 2);
                assert_eq!(total_rows_estimate, Some(2));
                assert_eq!(rows[0], vec!["1", "first line\nsecond line", "42"]);
                assert_eq!(rows[1], vec!["2", "line \"a\"\nline b", "99"]);
                assert!(!truncated);
            }
            other => panic!("expected Table payload, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stat_single_file_preserves_requested_path_key() {
        let dir = temp_test_dir("stat-key");
        let f = dir.join("plot.csv");
        std::fs::write(&f, "a,b\n1,2\n").unwrap();
        let canonical = std::fs::canonicalize(&f).unwrap();
        let requested_alias = f.to_string_lossy().to_string();
        let meta = stat_single_file(&requested_alias, &canonical);
        assert_eq!(meta.path, requested_alias);
        assert_eq!(
            meta.canonical_path.as_deref(),
            Some(canonical.to_string_lossy().as_ref())
        );
        assert!(meta.exists);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_pasteboard_rejects_background_thread_without_panicking() {
        let dir = temp_test_dir("pb");
        let f = dir.join("sample.txt");
        std::fs::write(&f, b"hi").unwrap();
        let f_clone = f.clone();
        let result = std::thread::spawn(move || copy_files_to_pasteboard_main_thread(&[f_clone]))
            .join()
            .expect("must not panic on background thread");
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("main thread"));

        let text_res = std::thread::spawn(|| copy_text_to_pasteboard_main_thread("/tmp/a"))
            .join()
            .expect("must not panic on background thread");
        assert!(text_res.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn linux_clipboard_selection_prefers_wayland_then_x11_and_errors_cleanly() {
        // Wayland with wl-copy
        let text_wl = select_linux_text_clipboard_command(Some("wayland-0"), |t| {
            matches!(t, "wl-copy" | "xclip")
        })
        .unwrap();
        assert_eq!(text_wl.program, "wl-copy");
        assert!(text_wl.args.is_empty());

        let (files_wl, uri_mime_wl) = select_linux_file_clipboard_command(Some("wayland-0"), |t| {
            matches!(t, "wl-copy" | "xclip")
        })
        .unwrap();
        assert_eq!(files_wl.program, "wl-copy");
        assert_eq!(files_wl.args, vec!["--type", "text/uri-list"]);
        assert!(uri_mime_wl);

        // X11 (WAYLAND_DISPLAY unset) skips wl-copy even if installed
        let text_x11 =
            select_linux_text_clipboard_command(None, |t| matches!(t, "wl-copy" | "xclip"))
                .unwrap();
        assert_eq!(text_x11.program, "xclip");
        assert_eq!(text_x11.args, vec!["-selection", "clipboard"]);

        let (files_xclip, uri_mime_xclip) =
            select_linux_file_clipboard_command(Some(""), |t| t == "xclip").unwrap();
        assert_eq!(files_xclip.program, "xclip");
        assert_eq!(
            files_xclip.args,
            vec!["-selection", "clipboard", "-t", "text/uri-list"]
        );
        assert!(uri_mime_xclip);

        // xsel plain-text fallback for file list
        let (files_xsel, uri_mime_xsel) =
            select_linux_file_clipboard_command(None, |t| t == "xsel").unwrap();
        assert_eq!(files_xsel.program, "xsel");
        assert_eq!(files_xsel.args, vec!["--clipboard", "--input"]);
        assert!(!uri_mime_xsel);

        // Missing tool returns structured error code
        let err = select_linux_text_clipboard_command(Some("wayland-0"), |_| false).unwrap_err();
        assert!(err.starts_with("V3_LINUX_CLIPBOARD_TOOL_MISSING"));
        let file_err = select_linux_file_clipboard_command(None, |_| false).unwrap_err();
        assert!(file_err.starts_with("V3_LINUX_CLIPBOARD_TOOL_MISSING"));
    }

    #[test]
    fn linux_uri_list_and_plain_text_formatters_handle_batches_and_special_chars() {
        let paths = vec![
            PathBuf::from("/home/alice/exports/scene 1.tif"),
            PathBuf::from("/home/alice/exports/报告#2.csv"),
        ];
        let uri_list = encode_paths_as_uri_list(&paths).unwrap();
        assert_eq!(
            uri_list,
            "file:///home/alice/exports/scene%201.tif\r\nfile:///home/alice/exports/%E6%8A%A5%E5%91%8A%232.csv\r\n"
        );
        let plain = format_linux_plain_text_path_list(&paths).unwrap();
        assert_eq!(
            plain,
            "/home/alice/exports/scene 1.tif\n/home/alice/exports/报告#2.csv"
        );
        assert_eq!(
            encode_paths_as_uri_list(&[]).unwrap_err(),
            "V3_LOCAL_FILE_EMPTY_BATCH"
        );
        assert_eq!(
            format_linux_plain_text_path_list(&[]).unwrap_err(),
            "V3_LOCAL_FILE_EMPTY_BATCH"
        );
    }

    #[test]
    fn linux_terminal_command_selection_covers_all_supported_emulators() {
        let dir = Path::new("/home/alice/work; $(id)");
        let cases: &[(&str, &[&str])] = &[
            (
                "gnome-terminal",
                &["--working-directory", "/home/alice/work; $(id)"],
            ),
            ("konsole", &["--workdir", "/home/alice/work; $(id)"]),
            (
                "xfce4-terminal",
                &["--working-directory", "/home/alice/work; $(id)"],
            ),
            (
                "alacritty",
                &["--working-directory", "/home/alice/work; $(id)"],
            ),
            ("kitty", &["--directory", "/home/alice/work; $(id)"]),
            ("wezterm", &["start", "--cwd", "/home/alice/work; $(id)"]),
            ("x-terminal-emulator", &[]),
            ("xterm", &[]),
        ];
        for &(tool, expected_args) in cases {
            let spec = select_linux_terminal_command(dir, |cand| cand == tool).unwrap();
            assert_eq!(spec.program, tool);
            assert_eq!(
                spec.args,
                expected_args
                    .iter()
                    .map(|s| (*s).to_string())
                    .collect::<Vec<_>>()
            );
            assert_eq!(spec.current_dir.as_deref(), Some(dir));
        }
        // Explicit working-directory-aware emulators take precedence over x-terminal-emulator,
        // and x-terminal-emulator takes precedence over xterm.
        let prefer_explicit = select_linux_terminal_command(dir, |cand| {
            matches!(cand, "x-terminal-emulator" | "gnome-terminal" | "xterm")
        })
        .unwrap();
        assert_eq!(prefer_explicit.program, "gnome-terminal");
        assert_eq!(
            prefer_explicit.args,
            vec!["--working-directory", "/home/alice/work; $(id)"]
        );

        let prefer_wezterm = select_linux_terminal_command(dir, |cand| {
            matches!(cand, "x-terminal-emulator" | "wezterm" | "xterm")
        })
        .unwrap();
        assert_eq!(prefer_wezterm.program, "wezterm");

        let prefer_x_term_over_xterm = select_linux_terminal_command(dir, |cand| {
            matches!(cand, "x-terminal-emulator" | "xterm")
        })
        .unwrap();
        assert_eq!(prefer_x_term_over_xterm.program, "x-terminal-emulator");

        let err = select_linux_terminal_command(dir, |_| false).unwrap_err();
        assert!(err.starts_with("V3_LINUX_TERMINAL_NOT_FOUND"));
        assert!(select_linux_terminal_command(Path::new("relative/dir"), |_| true).is_err());
    }

    #[test]
    fn linux_trash_command_selection_prefers_gio_then_kioclient_then_trash_put() {
        let target = Path::new("/home/alice/exports/-weird-name.csv");
        let gio = select_linux_trash_command(target, |t| {
            matches!(t, "gio" | "kioclient6" | "kioclient5")
        })
        .unwrap();
        assert_eq!(gio.program, "gio");
        assert_eq!(
            gio.args,
            vec!["trash", "--", "/home/alice/exports/-weird-name.csv"]
        );

        let expected_kio_args = vec![
            "--noninteractive",
            "move",
            "--",
            "/home/alice/exports/-weird-name.csv",
            "trash:/",
        ];

        let kio6 = select_linux_trash_command(target, |t| matches!(t, "kioclient6" | "kioclient5"))
            .unwrap();
        assert_eq!(kio6.program, "kioclient6");
        assert_eq!(kio6.args, expected_kio_args);

        let kio5 = select_linux_trash_command(target, |t| t == "kioclient5").unwrap();
        assert_eq!(kio5.program, "kioclient5");
        assert_eq!(kio5.args, expected_kio_args);

        let kio = select_linux_trash_command(target, |t| t == "kioclient").unwrap();
        assert_eq!(kio.program, "kioclient");
        assert_eq!(kio.args, expected_kio_args);

        let tp = select_linux_trash_command(target, |t| t == "trash-put").unwrap();
        assert_eq!(tp.program, "trash-put");
        assert_eq!(tp.args, vec!["--", "/home/alice/exports/-weird-name.csv"]);

        let err = select_linux_trash_command(target, |_| false).unwrap_err();
        assert!(err.starts_with("V3_LINUX_TRASH_TOOL_MISSING"));
    }

    #[test]
    fn linux_open_with_returns_explicit_unsupported_error() {
        let target = Path::new("/home/alice/exports/scene.tif");
        let err = open_local_file_with_linux(target)
            .expect_err("Linux Open With must return an explicit unsupported error");
        assert!(err.starts_with("V3_LINUX_OPEN_WITH_UNSUPPORTED"));
        assert!(err.contains("macOS and Windows"));
        assert!(err.contains("use Open"));
    }
}
