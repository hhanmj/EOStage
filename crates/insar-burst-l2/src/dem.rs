use std::collections::VecDeque;
use std::fs::File;
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::{Arc, Mutex};

use flate2::read::ZlibDecoder;

use crate::error::BurstL2Error;

const DEFAULT_CACHE_CAPACITY: usize = 64;
const MAX_IFD_ENTRIES: usize = 1024;
const MAX_TAG_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ByteOrder {
    Le,
    Be,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SampleKind {
    Int16,
    Float32,
    Float64,
}

impl SampleKind {
    fn bytes_per_sample(self) -> usize {
        match self {
            Self::Int16 => 2,
            Self::Float32 => 4,
            Self::Float64 => 8,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BlockLayout {
    Strips {
        rows_per_strip: usize,
    },
    Tiles {
        tile_width: usize,
        tile_height: usize,
        tiles_across: usize,
    },
}

#[derive(Debug, Clone, Copy)]
struct GeoTransform {
    /// `[origin_x, origin_y, dx, dy]` mapping pixel `(col, row)` -> `(lon, lat)`.
    /// Convention: `lon = origin_x + col_eff * dx`, `lat = origin_y - row_eff * dy`
    /// (with `rot_x`/`rot_y` supported via full 2D affine coefficients).
    a: f64,
    b: f64,
    c: f64,
    d: f64,
    e: f64,
    f: f64,
    det: f64,
    pixel_is_area: bool,
}

impl GeoTransform {
    fn from_scale_tie(
        scale: [f64; 3],
        tie: [f64; 6],
        pixel_is_area: bool,
    ) -> Result<Self, BurstL2Error> {
        let dx = scale[0];
        let dy = -scale[1];
        if !dx.is_finite() || !dy.is_finite() || dx == 0.0 || dy == 0.0 {
            return Err(BurstL2Error::DemDecode(
                "invalid ModelPixelScaleTag in DEM GeoTIFF".to_string(),
            ));
        }
        let a = tie[3] - tie[0] * dx;
        let d = tie[4] - tie[1] * dy;
        let det = dx * dy;
        Ok(Self {
            a,
            b: dx,
            c: 0.0,
            d,
            e: 0.0,
            f: dy,
            det,
            pixel_is_area,
        })
    }

    fn from_matrix(m: &[f64], pixel_is_area: bool) -> Result<Self, BurstL2Error> {
        if m.len() < 16 {
            return Err(BurstL2Error::DemDecode(
                "ModelTransformationTag must contain 16 doubles".to_string(),
            ));
        }
        let b = m[0];
        let c = m[1];
        let a = m[3];
        let e = m[4];
        let f = m[5];
        let d = m[7];
        let det = b * f - c * e;
        if !det.is_finite() || det.abs() < 1e-24 {
            return Err(BurstL2Error::DemDecode(
                "singular ModelTransformationTag in DEM GeoTIFF".to_string(),
            ));
        }
        Ok(Self {
            a,
            b,
            c,
            d,
            e,
            f,
            det,
            pixel_is_area,
        })
    }

    fn geo_to_pixel_center(&self, lon: f64, lat: f64) -> (f64, f64) {
        let dx = lon - self.a;
        let dy = lat - self.d;
        let mut col = (self.f * dx - self.c * dy) / self.det;
        let mut row = (-self.e * dx + self.b * dy) / self.det;
        if self.pixel_is_area {
            // PixelIsArea: upper-left corner of pixel 0 is at 0.0, center is at 0.5.
            col -= 0.5;
            row -= 0.5;
        }
        (col, row)
    }

    fn pixel_to_geo(&self, col: f64, row: f64) -> (f64, f64) {
        (
            self.a + self.b * col + self.c * row,
            self.d + self.e * col + self.f * row,
        )
    }
}

struct BlockCache {
    capacity: usize,
    order: VecDeque<usize>,
    entries: std::collections::HashMap<usize, Arc<Vec<f32>>>,
}

impl BlockCache {
    fn new(capacity: usize) -> Self {
        Self {
            capacity,
            order: VecDeque::with_capacity(capacity),
            entries: std::collections::HashMap::with_capacity(capacity),
        }
    }

    fn get(&mut self, block_idx: usize) -> Option<Arc<Vec<f32>>> {
        let val = self.entries.get(&block_idx).cloned()?;
        if let Some(pos) = self.order.iter().position(|&k| k == block_idx) {
            self.order.remove(pos);
        }
        self.order.push_back(block_idx);
        Some(val)
    }

    fn insert(&mut self, block_idx: usize, data: Arc<Vec<f32>>) {
        if self.entries.contains_key(&block_idx) {
            if let Some(pos) = self.order.iter().position(|&k| k == block_idx) {
                self.order.remove(pos);
            }
            self.order.push_back(block_idx);
            self.entries.insert(block_idx, data);
            return;
        }
        if self.entries.len() >= self.capacity {
            if let Some(evict) = self.order.pop_front() {
                self.entries.remove(&evict);
            }
        }
        self.order.push_back(block_idx);
        self.entries.insert(block_idx, data);
    }
}

enum DemBacking {
    File(Mutex<File>),
    Memory(Vec<u8>),
}

impl DemBacking {
    fn read_at(&self, offset: u64, len: usize) -> Result<Vec<u8>, BurstL2Error> {
        match self {
            Self::Memory(buf) => {
                let start = usize::try_from(offset)
                    .map_err(|_| BurstL2Error::DemDecode("block offset overflow".to_string()))?;
                let end = start
                    .checked_add(len)
                    .ok_or_else(|| BurstL2Error::DemDecode("block length overflow".to_string()))?;
                buf.get(start..end)
                    .map(|s| s.to_vec())
                    .ok_or_else(|| BurstL2Error::DemDecode("block extends past EOF".to_string()))
            }
            Self::File(file_mutex) => {
                let mut f = file_mutex
                    .lock()
                    .map_err(|_| BurstL2Error::DemDecode("DEM file lock poisoned".to_string()))?;
                f.seek(SeekFrom::Start(offset))
                    .map_err(|e| BurstL2Error::io("seek DEM block", e))?;
                let mut out = vec![0u8; len];
                f.read_exact(&mut out)
                    .map_err(|e| BurstL2Error::io("read DEM block", e))?;
                Ok(out)
            }
        }
    }
}

/// Pure-Rust read-only WGS84 GeoTIFF DEM reader supporting Strip & Tile,
/// Int16 / Float32 / Float64, Uncompressed & Deflate, and Predictor 1 / 2 / 3.
pub struct GeoTiffDem {
    width: usize,
    height: usize,
    byte_order: ByteOrder,
    sample_kind: SampleKind,
    compression: u16,
    predictor: u16,
    layout: BlockLayout,
    block_offsets: Vec<u64>,
    block_byte_counts: Vec<u64>,
    nodata: Option<f64>,
    geotransform: GeoTransform,
    bbox_wgs84: [f64; 4],
    backing: DemBacking,
    cache: Mutex<BlockCache>,
}

impl GeoTiffDem {
    /// Opens a WGS84 GeoTIFF DEM file from disk with a 64-block LRU cache.
    pub fn open(path: &Path) -> Result<Self, BurstL2Error> {
        let mut f = File::open(path)
            .map_err(|e| BurstL2Error::io(format!("open DEM '{}'", path.display()), e))?;
        let parsed = parse_dem_header(&mut f)?;
        Ok(Self::from_parsed(parsed, DemBacking::File(Mutex::new(f))))
    }

    /// Parses a WGS84 GeoTIFF DEM directly from in-memory bytes.
    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self, BurstL2Error> {
        let mut cur = Cursor::new(&bytes);
        let parsed = parse_dem_header(&mut cur)?;
        Ok(Self::from_parsed(parsed, DemBacking::Memory(bytes)))
    }

    fn from_parsed(p: ParsedDemHeader, backing: DemBacking) -> Self {
        Self {
            width: p.width,
            height: p.height,
            byte_order: p.byte_order,
            sample_kind: p.sample_kind,
            compression: p.compression,
            predictor: p.predictor,
            layout: p.layout,
            block_offsets: p.block_offsets,
            block_byte_counts: p.block_byte_counts,
            nodata: p.nodata,
            geotransform: p.geotransform,
            bbox_wgs84: p.bbox_wgs84,
            backing,
            cache: Mutex::new(BlockCache::new(DEFAULT_CACHE_CAPACITY)),
        }
    }

    pub fn width(&self) -> usize {
        self.width
    }

    pub fn height(&self) -> usize {
        self.height
    }

    pub fn nodata(&self) -> Option<f64> {
        self.nodata
    }

    /// Returns `[min_lon, min_lat, max_lon, max_lat]` in WGS84 degrees.
    pub fn bbox_wgs84(&self) -> [f64; 4] {
        self.bbox_wgs84
    }

    /// Checks whether `(lat_deg, lon_deg)` falls inside the DEM raster footprint.
    pub fn contains_lat_lon(&self, lat_deg: f64, lon_deg: f64) -> bool {
        let (col, row) = self.geotransform.geo_to_pixel_center(lon_deg, lat_deg);
        col >= -0.5
            && col <= (self.width as f64) - 0.5
            && row >= -0.5
            && row <= (self.height as f64) - 0.5
    }

    /// Samples WGS84 elevation at `(lat_deg, lon_deg)` using bilinear interpolation.
    /// Falls back to nearest valid neighbor when any of the 4 neighbors is NoData/NaN.
    pub fn sample_bilinear(&self, lat_deg: f64, lon_deg: f64) -> Option<f64> {
        let (col, row) = self.geotransform.geo_to_pixel_center(lon_deg, lat_deg);
        if col < -0.5
            || row < -0.5
            || col > (self.width as f64) - 0.5
            || row > (self.height as f64) - 0.5
        {
            return None;
        }
        let col_c = col.clamp(0.0, (self.width.saturating_sub(1)) as f64);
        let row_c = row.clamp(0.0, (self.height.saturating_sub(1)) as f64);
        let c0 = col_c.floor() as usize;
        let r0 = row_c.floor() as usize;
        let c1 = (c0 + 1).min(self.width - 1);
        let r1 = (r0 + 1).min(self.height - 1);
        let fx = col_c - c0 as f64;
        let fy = row_c - r0 as f64;

        let v00 = self.read_pixel(r0, c0);
        let v01 = self.read_pixel(r0, c1);
        let v10 = self.read_pixel(r1, c0);
        let v11 = self.read_pixel(r1, c1);

        if let (Some(a), Some(b), Some(c), Some(d)) = (v00, v01, v10, v11) {
            let w00 = (1.0 - fy) * (1.0 - fx);
            let w01 = (1.0 - fy) * fx;
            let w10 = fy * (1.0 - fx);
            let w11 = fy * fx;
            return Some(w00 * a + w01 * b + w10 * c + w11 * d);
        }

        // Fallback to nearest valid neighbor among the 4 corners.
        let candidates = [
            (v00, fx * fx + fy * fy),
            (v01, (1.0 - fx) * (1.0 - fx) + fy * fy),
            (v10, fx * fx + (1.0 - fy) * (1.0 - fy)),
            (v11, (1.0 - fx) * (1.0 - fx) + (1.0 - fy) * (1.0 - fy)),
        ];
        candidates
            .into_iter()
            .filter_map(|(v, dist)| v.map(|val| (val, dist)))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(val, _)| val)
    }

    /// Estimates fraction of valid DEM coverage over a burst geolocation grid.
    pub fn estimate_coverage_ratio(&self, points: &[(f64, f64)]) -> f64 {
        if points.is_empty() {
            return 0.0;
        }
        let valid = points
            .iter()
            .filter(|&&(lat, lon)| self.sample_bilinear(lat, lon).is_some())
            .count();
        valid as f64 / points.len() as f64
    }

    fn read_pixel(&self, row: usize, col: usize) -> Option<f64> {
        let (block_idx, local_r, local_c, block_w) = match self.layout {
            BlockLayout::Strips { rows_per_strip } => {
                let bi = row / rows_per_strip;
                (bi, row % rows_per_strip, col, self.width)
            }
            BlockLayout::Tiles {
                tile_width,
                tile_height,
                tiles_across,
            } => {
                let tr = row / tile_height;
                let tc = col / tile_width;
                (
                    tr * tiles_across + tc,
                    row % tile_height,
                    col % tile_width,
                    tile_width,
                )
            }
        };
        let block = self.get_or_decode_block(block_idx).ok()?;
        let val = *block.get(local_r * block_w + local_c)? as f64;
        if !val.is_finite() {
            return None;
        }
        if let Some(nd) = self.nodata {
            if (val - nd).abs() <= 1e-6 * nd.abs().max(1.0) {
                return None;
            }
        }
        Some(val)
    }

    fn get_or_decode_block(&self, block_idx: usize) -> Result<Arc<Vec<f32>>, BurstL2Error> {
        {
            let mut cache = self
                .cache
                .lock()
                .map_err(|_| BurstL2Error::DemDecode("DEM cache lock poisoned".to_string()))?;
            if let Some(hit) = cache.get(block_idx) {
                return Ok(hit);
            }
        }

        let offset = *self
            .block_offsets
            .get(block_idx)
            .ok_or_else(|| BurstL2Error::DemDecode("block index out of range".to_string()))?;
        let byte_count = *self
            .block_byte_counts
            .get(block_idx)
            .ok_or_else(|| BurstL2Error::DemDecode("block byte count out of range".to_string()))?;

        let (block_w, block_h) = match self.layout {
            BlockLayout::Strips { rows_per_strip } => {
                let row_start = block_idx * rows_per_strip;
                let h = rows_per_strip.min(self.height.saturating_sub(row_start));
                (self.width, h)
            }
            BlockLayout::Tiles {
                tile_width,
                tile_height,
                ..
            } => (tile_width, tile_height),
        };
        let bps = self.sample_kind.bytes_per_sample();
        let expected_bytes = block_w
            .checked_mul(block_h)
            .and_then(|n| n.checked_mul(bps))
            .ok_or_else(|| BurstL2Error::DemDecode("block byte size overflow".to_string()))?;

        let decoded_arc = if byte_count == 0 {
            Arc::new(vec![f32::NAN; block_w * block_h])
        } else {
            let compressed = self.backing.read_at(
                offset,
                usize::try_from(byte_count).map_err(|_| {
                    BurstL2Error::DemDecode("block byte count exceeds usize".to_string())
                })?,
            )?;
            let mut raw = match self.compression {
                1 => compressed,
                8 | 32_946 => {
                    let mut dec = ZlibDecoder::new(compressed.as_slice());
                    let mut out = Vec::with_capacity(expected_bytes);
                    dec.read_to_end(&mut out).map_err(|e| {
                        BurstL2Error::DemDecode(format!("deflate decode failed: {e}"))
                    })?;
                    out
                }
                other => {
                    return Err(BurstL2Error::DemDecode(format!(
                        "unsupported DEM compression {other}"
                    )));
                }
            };
            if raw.len() < expected_bytes {
                return Err(BurstL2Error::DemDecode(format!(
                    "decoded block too short ({} < {expected_bytes})",
                    raw.len()
                )));
            }
            raw.truncate(expected_bytes);

            let floats = decode_block_samples(
                &mut raw,
                block_w,
                block_h,
                self.sample_kind,
                self.byte_order,
                self.predictor,
            )?;
            Arc::new(floats)
        };

        let mut cache = self
            .cache
            .lock()
            .map_err(|_| BurstL2Error::DemDecode("DEM cache lock poisoned".to_string()))?;
        cache.insert(block_idx, Arc::clone(&decoded_arc));
        Ok(decoded_arc)
    }
}

fn decode_block_samples(
    raw: &mut [u8],
    block_w: usize,
    block_h: usize,
    kind: SampleKind,
    order: ByteOrder,
    predictor: u16,
) -> Result<Vec<f32>, BurstL2Error> {
    let bps = kind.bytes_per_sample();
    let row_bytes = block_w * bps;
    let mut out = Vec::with_capacity(block_w * block_h);

    match predictor {
        1 => {
            for chunk in raw.chunks_exact(bps) {
                out.push(read_sample_as_f32(chunk, kind, order));
            }
        }
        2 => {
            // Horizontal integer differencing in TIFF native sample order.
            for r in 0..block_h {
                let row = &mut raw[r * row_bytes..(r + 1) * row_bytes];
                match kind {
                    SampleKind::Int16 => {
                        let mut prev: u16 = 0;
                        for s in 0..block_w {
                            let b = &mut row[s * 2..s * 2 + 2];
                            let diff = match order {
                                ByteOrder::Le => u16::from_le_bytes([b[0], b[1]]),
                                ByteOrder::Be => u16::from_be_bytes([b[0], b[1]]),
                            };
                            prev = prev.wrapping_add(diff);
                            out.push((prev as i16) as f32);
                        }
                    }
                    SampleKind::Float32 => {
                        let mut prev: u32 = 0;
                        for s in 0..block_w {
                            let b = &row[s * 4..s * 4 + 4];
                            let diff = match order {
                                ByteOrder::Le => u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
                                ByteOrder::Be => u32::from_be_bytes([b[0], b[1], b[2], b[3]]),
                            };
                            prev = prev.wrapping_add(diff);
                            out.push(f32::from_bits(prev));
                        }
                    }
                    SampleKind::Float64 => {
                        let mut prev: u64 = 0;
                        for s in 0..block_w {
                            let b = &row[s * 8..s * 8 + 8];
                            let diff = match order {
                                ByteOrder::Le => u64::from_le_bytes([
                                    b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
                                ]),
                                ByteOrder::Be => u64::from_be_bytes([
                                    b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
                                ]),
                            };
                            prev = prev.wrapping_add(diff);
                            out.push(f64::from_bits(prev) as f32);
                        }
                    }
                }
            }
        }
        3 => {
            // IEEE-754 floating-point horizontal byte-plane differencing (TIFF TechNote 3).
            if kind == SampleKind::Int16 {
                return Err(BurstL2Error::DemDecode(
                    "Predictor=3 is invalid for Int16 DEM".to_string(),
                ));
            }
            let mut unpacked = vec![0u8; row_bytes];
            for r in 0..block_h {
                let row = &mut raw[r * row_bytes..(r + 1) * row_bytes];
                for i in 1..row_bytes {
                    row[i] = row[i].wrapping_add(row[i - 1]);
                }
                for s in 0..block_w {
                    for b in 0..bps {
                        let plane_byte = row[b * block_w + s];
                        let dst = match order {
                            ByteOrder::Be => s * bps + b,
                            ByteOrder::Le => s * bps + (bps - 1 - b),
                        };
                        unpacked[dst] = plane_byte;
                    }
                }
                for chunk in unpacked.chunks_exact(bps) {
                    out.push(read_sample_as_f32(chunk, kind, order));
                }
            }
        }
        other => {
            return Err(BurstL2Error::DemDecode(format!(
                "unsupported TIFF predictor {other}"
            )));
        }
    }

    Ok(out)
}

#[inline]
fn read_sample_as_f32(bytes: &[u8], kind: SampleKind, order: ByteOrder) -> f32 {
    match (kind, order) {
        (SampleKind::Int16, ByteOrder::Le) => i16::from_le_bytes([bytes[0], bytes[1]]) as f32,
        (SampleKind::Int16, ByteOrder::Be) => i16::from_be_bytes([bytes[0], bytes[1]]) as f32,
        (SampleKind::Float32, ByteOrder::Le) => {
            f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
        }
        (SampleKind::Float32, ByteOrder::Be) => {
            f32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
        }
        (SampleKind::Float64, ByteOrder::Le) => f64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]) as f32,
        (SampleKind::Float64, ByteOrder::Be) => f64::from_be_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]) as f32,
    }
}

struct ParsedDemHeader {
    width: usize,
    height: usize,
    byte_order: ByteOrder,
    sample_kind: SampleKind,
    compression: u16,
    predictor: u16,
    layout: BlockLayout,
    block_offsets: Vec<u64>,
    block_byte_counts: Vec<u64>,
    nodata: Option<f64>,
    geotransform: GeoTransform,
    bbox_wgs84: [f64; 4],
}

#[derive(Clone, Copy)]
struct RawIfdEntry {
    tag: u16,
    field_type: u16,
    count: u64,
    value_offset_bytes: [u8; 8],
    is_bigtiff: bool,
}

fn parse_dem_header<R: Read + Seek>(r: &mut R) -> Result<ParsedDemHeader, BurstL2Error> {
    r.seek(SeekFrom::Start(0))
        .map_err(|e| BurstL2Error::io("seek DEM header", e))?;
    let mut magic_buf = [0u8; 8];
    r.read_exact(&mut magic_buf)
        .map_err(|e| BurstL2Error::io("read DEM header", e))?;
    let order = match &magic_buf[0..2] {
        b"II" => ByteOrder::Le,
        b"MM" => ByteOrder::Be,
        _ => {
            return Err(BurstL2Error::DemDecode(
                "invalid TIFF byte order".to_string(),
            ))
        }
    };
    let version = read_u16(&magic_buf[2..4], order);
    let (is_bigtiff, ifd_offset) = match version {
        42 => (false, read_u32(&magic_buf[4..8], order) as u64),
        43 => {
            let off_size = read_u16(&magic_buf[4..6], order);
            let reserved = read_u16(&magic_buf[6..8], order);
            if off_size != 8 || reserved != 0 {
                return Err(BurstL2Error::DemDecode(
                    "invalid BigTIFF header".to_string(),
                ));
            }
            let mut off8 = [0u8; 8];
            r.read_exact(&mut off8)
                .map_err(|e| BurstL2Error::io("read BigTIFF IFD offset", e))?;
            (true, read_u64(&off8, order))
        }
        other => {
            return Err(BurstL2Error::DemDecode(format!(
                "unsupported TIFF magic version {other}"
            )));
        }
    };

    r.seek(SeekFrom::Start(ifd_offset))
        .map_err(|e| BurstL2Error::io("seek DEM IFD", e))?;
    let entry_count = if is_bigtiff {
        let mut b = [0u8; 8];
        r.read_exact(&mut b)
            .map_err(|e| BurstL2Error::io("read BigTIFF entry count", e))?;
        usize::try_from(read_u64(&b, order))
            .map_err(|_| BurstL2Error::DemDecode("IFD entry count overflow".to_string()))?
    } else {
        let mut b = [0u8; 2];
        r.read_exact(&mut b)
            .map_err(|e| BurstL2Error::io("read TIFF entry count", e))?;
        read_u16(&b, order) as usize
    };
    if entry_count == 0 || entry_count > MAX_IFD_ENTRIES {
        return Err(BurstL2Error::DemDecode(format!(
            "invalid IFD entry count {entry_count}"
        )));
    }

    let mut entries = std::collections::HashMap::with_capacity(entry_count);
    for _ in 0..entry_count {
        if is_bigtiff {
            let mut e = [0u8; 20];
            r.read_exact(&mut e)
                .map_err(|err| BurstL2Error::io("read BigTIFF IFD entry", err))?;
            let tag = read_u16(&e[0..2], order);
            let field_type = read_u16(&e[2..4], order);
            let count = read_u64(&e[4..12], order);
            let mut val = [0u8; 8];
            val.copy_from_slice(&e[12..20]);
            entries.insert(
                tag,
                RawIfdEntry {
                    tag,
                    field_type,
                    count,
                    value_offset_bytes: val,
                    is_bigtiff: true,
                },
            );
        } else {
            let mut e = [0u8; 12];
            r.read_exact(&mut e)
                .map_err(|err| BurstL2Error::io("read TIFF IFD entry", err))?;
            let tag = read_u16(&e[0..2], order);
            let field_type = read_u16(&e[2..4], order);
            let count = read_u32(&e[4..8], order) as u64;
            let mut val = [0u8; 8];
            val[0..4].copy_from_slice(&e[8..12]);
            entries.insert(
                tag,
                RawIfdEntry {
                    tag,
                    field_type,
                    count,
                    value_offset_bytes: val,
                    is_bigtiff: false,
                },
            );
        }
    }

    let width = read_u64_tag(r, &entries, 256, order)?
        .and_then(|v| v.first().copied())
        .ok_or_else(|| BurstL2Error::DemDecode("missing ImageWidth tag".to_string()))?
        as usize;
    let height = read_u64_tag(r, &entries, 257, order)?
        .and_then(|v| v.first().copied())
        .ok_or_else(|| BurstL2Error::DemDecode("missing ImageLength tag".to_string()))?
        as usize;
    if width == 0 || height == 0 {
        return Err(BurstL2Error::DemDecode(
            "DEM dimensions must be non-zero".to_string(),
        ));
    }

    let spp = read_u64_tag(r, &entries, 277, order)?
        .and_then(|v| v.first().copied())
        .unwrap_or(1);
    if spp != 1 {
        return Err(BurstL2Error::DemDecode(format!(
            "DEM must be single-band (SamplesPerPixel=1), got {spp}"
        )));
    }
    let bps = read_u64_tag(r, &entries, 258, order)?
        .and_then(|v| v.first().copied())
        .ok_or_else(|| BurstL2Error::DemDecode("missing BitsPerSample tag".to_string()))?;
    let sample_format = read_u64_tag(r, &entries, 339, order)?
        .and_then(|v| v.first().copied())
        .unwrap_or(1);
    let sample_kind = match (sample_format, bps) {
        (2, 16) => SampleKind::Int16,
        (3, 32) => SampleKind::Float32,
        (3, 64) => SampleKind::Float64,
        _ => {
            return Err(BurstL2Error::DemDecode(format!(
                "unsupported DEM sample format={sample_format}, bps={bps}"
            )));
        }
    };

    let compression = read_u64_tag(r, &entries, 259, order)?
        .and_then(|v| v.first().copied())
        .unwrap_or(1) as u16;
    if !matches!(compression, 1 | 8 | 32_946) {
        return Err(BurstL2Error::DemDecode(format!(
            "unsupported DEM compression {compression}"
        )));
    }
    let predictor = read_u64_tag(r, &entries, 317, order)?
        .and_then(|v| v.first().copied())
        .unwrap_or(1) as u16;
    if !matches!(predictor, 1..=3) {
        return Err(BurstL2Error::DemDecode(format!(
            "unsupported DEM predictor {predictor}"
        )));
    }

    let (layout, block_offsets, block_byte_counts) = if entries.contains_key(&322) {
        let tile_width = read_u64_tag(r, &entries, 322, order)?
            .and_then(|v| v.first().copied())
            .ok_or_else(|| BurstL2Error::DemDecode("missing TileWidth".to_string()))?
            as usize;
        let tile_height = read_u64_tag(r, &entries, 323, order)?
            .and_then(|v| v.first().copied())
            .ok_or_else(|| BurstL2Error::DemDecode("missing TileLength".to_string()))?
            as usize;
        if tile_width == 0 || tile_height == 0 {
            return Err(BurstL2Error::DemDecode(
                "TileWidth/TileLength must be non-zero".to_string(),
            ));
        }
        let offsets = read_u64_tag(r, &entries, 324, order)?
            .ok_or_else(|| BurstL2Error::DemDecode("missing TileOffsets".to_string()))?;
        let counts = read_u64_tag(r, &entries, 325, order)?
            .ok_or_else(|| BurstL2Error::DemDecode("missing TileByteCounts".to_string()))?;
        let tiles_across = width.div_ceil(tile_width);
        let tiles_down = height.div_ceil(tile_height);
        let expected = tiles_across * tiles_down;
        if offsets.len() != expected || counts.len() != expected {
            return Err(BurstL2Error::DemDecode(format!(
                "tile table length mismatch (expected {expected}, got {}/{})",
                offsets.len(),
                counts.len()
            )));
        }
        (
            BlockLayout::Tiles {
                tile_width,
                tile_height,
                tiles_across,
            },
            offsets,
            counts,
        )
    } else {
        let rps = read_u64_tag(r, &entries, 278, order)?
            .and_then(|v| v.first().copied())
            .unwrap_or(height as u64) as usize;
        if rps == 0 {
            return Err(BurstL2Error::DemDecode(
                "RowsPerStrip must be non-zero".to_string(),
            ));
        }
        let offsets = read_u64_tag(r, &entries, 273, order)?
            .ok_or_else(|| BurstL2Error::DemDecode("missing StripOffsets".to_string()))?;
        let counts = read_u64_tag(r, &entries, 279, order)?
            .ok_or_else(|| BurstL2Error::DemDecode("missing StripByteCounts".to_string()))?;
        if offsets.len() != counts.len() {
            return Err(BurstL2Error::DemDecode(
                "StripOffsets and StripByteCounts length mismatch".to_string(),
            ));
        }
        (
            BlockLayout::Strips {
                rows_per_strip: rps,
            },
            offsets,
            counts,
        )
    };

    // GeoKey CRS gate: require Geographic WGS84 (GTModelTypeGeoKey=2, GeographicTypeGeoKey=4326).
    let geokeys = read_u64_tag(r, &entries, 34_735, order)?.ok_or_else(|| {
        BurstL2Error::DemCrsUnsupported {
            reason: "missing GeoKeyDirectoryTag (34735)".to_string(),
        }
    })?;
    if geokeys.len() < 4 {
        return Err(BurstL2Error::DemCrsUnsupported {
            reason: "truncated GeoKeyDirectoryTag".to_string(),
        });
    }
    let key_count = geokeys[3] as usize;
    let mut model_type: Option<u64> = None;
    let mut raster_type: Option<u64> = None;
    let mut geographic_type: Option<u64> = None;
    for i in 0..key_count {
        let base = 4 + i * 4;
        if base + 3 >= geokeys.len() {
            break;
        }
        let key_id = geokeys[base];
        let tiff_tag_loc = geokeys[base + 1];
        let value = geokeys[base + 3];
        if tiff_tag_loc == 0 {
            match key_id {
                1024 => model_type = Some(value),
                1025 => raster_type = Some(value),
                2048 => geographic_type = Some(value),
                _ => {}
            }
        }
    }
    if model_type != Some(2) || geographic_type != Some(4326) {
        return Err(BurstL2Error::DemCrsUnsupported {
            reason: format!(
                "expected WGS84 geographic DEM (model_type=2, geog_type=4326), got model_type={model_type:?}, geog_type={geographic_type:?}"
            ),
        });
    }
    // GTRasterTypeGeoKey: 1 = PixelIsArea (default), 2 = PixelIsPoint.
    let pixel_is_area = raster_type != Some(2);

    let geotransform = if let Some(m) = read_f64_tag(r, &entries, 34_264, order)? {
        GeoTransform::from_matrix(&m, pixel_is_area)?
    } else {
        let scale = read_f64_tag(r, &entries, 33_550, order)?
            .ok_or_else(|| BurstL2Error::DemDecode("missing ModelPixelScaleTag".to_string()))?;
        let tie = read_f64_tag(r, &entries, 33_922, order)?
            .ok_or_else(|| BurstL2Error::DemDecode("missing ModelTiepointTag".to_string()))?;
        if scale.len() < 2 || tie.len() < 6 {
            return Err(BurstL2Error::DemDecode(
                "truncated ModelPixelScaleTag or ModelTiepointTag".to_string(),
            ));
        }
        GeoTransform::from_scale_tie(
            [scale[0], scale[1], scale.get(2).copied().unwrap_or(0.0)],
            [tie[0], tie[1], tie[2], tie[3], tie[4], tie[5]],
            pixel_is_area,
        )?
    };

    let nodata = if let Some(raw_nd) = read_ascii_tag(r, &entries, 42_113, order)? {
        let trimmed = raw_nd.trim_end_matches('\0').trim();
        if trimmed.eq_ignore_ascii_case("nan") {
            Some(f64::NAN)
        } else {
            trimmed.parse::<f64>().ok()
        }
    } else {
        None
    };

    let corners = [
        geotransform.pixel_to_geo(0.0, 0.0),
        geotransform.pixel_to_geo(width as f64, 0.0),
        geotransform.pixel_to_geo(0.0, height as f64),
        geotransform.pixel_to_geo(width as f64, height as f64),
    ];
    let min_lon = corners.iter().map(|c| c.0).fold(f64::INFINITY, f64::min);
    let max_lon = corners
        .iter()
        .map(|c| c.0)
        .fold(f64::NEG_INFINITY, f64::max);
    let min_lat = corners.iter().map(|c| c.1).fold(f64::INFINITY, f64::min);
    let max_lat = corners
        .iter()
        .map(|c| c.1)
        .fold(f64::NEG_INFINITY, f64::max);

    Ok(ParsedDemHeader {
        width,
        height,
        byte_order: order,
        sample_kind,
        compression,
        predictor,
        layout,
        block_offsets,
        block_byte_counts,
        nodata,
        geotransform,
        bbox_wgs84: [min_lon, min_lat, max_lon, max_lat],
    })
}

fn type_size(field_type: u16) -> Option<u64> {
    match field_type {
        1 | 2 | 6 | 7 => Some(1),
        3 | 8 => Some(2),
        4 | 9 | 11 => Some(4),
        5 | 10 | 12 | 16 | 17 | 18 => Some(8),
        _ => None,
    }
}

fn read_tag_raw_bytes<R: Read + Seek>(
    r: &mut R,
    entry: RawIfdEntry,
    order: ByteOrder,
) -> Result<Vec<u8>, BurstL2Error> {
    let elem = type_size(entry.field_type).ok_or_else(|| {
        BurstL2Error::DemDecode(format!("unsupported TIFF field type {}", entry.field_type))
    })?;
    let total = entry
        .count
        .checked_mul(elem)
        .ok_or_else(|| BurstL2Error::DemDecode("TIFF tag size overflow".to_string()))?;
    if total > MAX_TAG_BYTES {
        return Err(BurstL2Error::DemDecode(format!(
            "TIFF tag {} payload too large ({total} bytes)",
            entry.tag
        )));
    }
    let inline_limit = if entry.is_bigtiff { 8 } else { 4 };
    if total <= inline_limit {
        return Ok(entry.value_offset_bytes[..total as usize].to_vec());
    }
    let offset = if entry.is_bigtiff {
        read_u64(&entry.value_offset_bytes, order)
    } else {
        read_u32(&entry.value_offset_bytes[0..4], order) as u64
    };
    r.seek(SeekFrom::Start(offset))
        .map_err(|e| BurstL2Error::io("seek TIFF tag payload", e))?;
    let mut buf = vec![0u8; total as usize];
    r.read_exact(&mut buf)
        .map_err(|e| BurstL2Error::io("read TIFF tag payload", e))?;
    Ok(buf)
}

fn read_u64_tag<R: Read + Seek>(
    r: &mut R,
    entries: &std::collections::HashMap<u16, RawIfdEntry>,
    tag: u16,
    order: ByteOrder,
) -> Result<Option<Vec<u64>>, BurstL2Error> {
    let Some(&entry) = entries.get(&tag) else {
        return Ok(None);
    };
    let bytes = read_tag_raw_bytes(r, entry, order)?;
    let out = match entry.field_type {
        3 => bytes
            .chunks_exact(2)
            .map(|c| read_u16(c, order) as u64)
            .collect(),
        4 => bytes
            .chunks_exact(4)
            .map(|c| read_u32(c, order) as u64)
            .collect(),
        16 | 18 => bytes.chunks_exact(8).map(|c| read_u64(c, order)).collect(),
        other => {
            return Err(BurstL2Error::DemDecode(format!(
                "expected integer type for tag {tag}, got {other}"
            )));
        }
    };
    Ok(Some(out))
}

fn read_f64_tag<R: Read + Seek>(
    r: &mut R,
    entries: &std::collections::HashMap<u16, RawIfdEntry>,
    tag: u16,
    order: ByteOrder,
) -> Result<Option<Vec<f64>>, BurstL2Error> {
    let Some(&entry) = entries.get(&tag) else {
        return Ok(None);
    };
    let bytes = read_tag_raw_bytes(r, entry, order)?;
    let out = match entry.field_type {
        11 => bytes
            .chunks_exact(4)
            .map(|c| read_f32(c, order) as f64)
            .collect(),
        12 => bytes.chunks_exact(8).map(|c| read_f64(c, order)).collect(),
        other => {
            return Err(BurstL2Error::DemDecode(format!(
                "expected floating-point type for tag {tag}, got {other}"
            )));
        }
    };
    Ok(Some(out))
}

fn read_ascii_tag<R: Read + Seek>(
    r: &mut R,
    entries: &std::collections::HashMap<u16, RawIfdEntry>,
    tag: u16,
    order: ByteOrder,
) -> Result<Option<String>, BurstL2Error> {
    let Some(&entry) = entries.get(&tag) else {
        return Ok(None);
    };
    let bytes = read_tag_raw_bytes(r, entry, order)?;
    Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
}

#[inline]
fn read_u16(b: &[u8], order: ByteOrder) -> u16 {
    match order {
        ByteOrder::Le => u16::from_le_bytes([b[0], b[1]]),
        ByteOrder::Be => u16::from_be_bytes([b[0], b[1]]),
    }
}

#[inline]
fn read_u32(b: &[u8], order: ByteOrder) -> u32 {
    match order {
        ByteOrder::Le => u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        ByteOrder::Be => u32::from_be_bytes([b[0], b[1], b[2], b[3]]),
    }
}

#[inline]
fn read_u64(b: &[u8], order: ByteOrder) -> u64 {
    match order {
        ByteOrder::Le => u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]),
        ByteOrder::Be => u64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]),
    }
}

#[inline]
fn read_f32(b: &[u8], order: ByteOrder) -> f32 {
    match order {
        ByteOrder::Le => f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        ByteOrder::Be => f32::from_be_bytes([b[0], b[1], b[2], b[3]]),
    }
}

#[inline]
fn read_f64(b: &[u8], order: ByteOrder) -> f64 {
    match order {
        ByteOrder::Le => f64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]),
        ByteOrder::Be => f64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]),
    }
}
