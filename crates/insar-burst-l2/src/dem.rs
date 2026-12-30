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
/// Maximum allowed compressed or decompressed byte size for a single DEM strip or tile (32 MiB).
pub const MAX_DEM_BLOCK_BYTES: usize = 32 * 1024 * 1024;
/// Maximum allowed memory footprint for a pre-loaded lock-free `DemSubgrid` (128 MiB).
pub const MAX_DEM_SUBGRID_BYTES: usize = 128 * 1024 * 1024;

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
    File { file: Mutex<File>, file_len: u64 },
    Memory(Vec<u8>),
}

impl DemBacking {
    fn file_len(&self) -> u64 {
        match self {
            Self::File { file_len, .. } => *file_len,
            Self::Memory(buf) => buf.len() as u64,
        }
    }

    fn read_at(&self, offset: u64, len: usize) -> Result<Vec<u8>, BurstL2Error> {
        if len > MAX_DEM_BLOCK_BYTES {
            return Err(BurstL2Error::DemDecode(format!(
                "DEM block length {len} exceeds MAX_DEM_BLOCK_BYTES ({MAX_DEM_BLOCK_BYTES})"
            )));
        }
        let end = offset
            .checked_add(len as u64)
            .ok_or_else(|| BurstL2Error::DemDecode("block offset + length overflow".to_string()))?;
        if end > self.file_len() {
            return Err(BurstL2Error::DemDecode(format!(
                "block range [{offset}, {end}) extends past EOF ({})",
                self.file_len()
            )));
        }
        match self {
            Self::Memory(buf) => {
                let start = usize::try_from(offset)
                    .map_err(|_| BurstL2Error::DemDecode("block offset overflow".to_string()))?;
                let end_u = start
                    .checked_add(len)
                    .ok_or_else(|| BurstL2Error::DemDecode("block length overflow".to_string()))?;
                buf.get(start..end_u)
                    .map(|s| s.to_vec())
                    .ok_or_else(|| BurstL2Error::DemDecode("block extends past EOF".to_string()))
            }
            Self::File { file, .. } => {
                let mut f = file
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

/// Lock-free immutable elevation subgrid pre-loaded for a burst WGS84 bounding box.
///
/// Guarantees zero mutex contention and zero heap allocation inside `sample_bilinear`,
/// while preserving exact numerical parity with `GeoTiffDem::sample_bilinear`.
pub struct DemSubgrid {
    width: usize,
    height: usize,
    row_offset: usize,
    col_offset: usize,
    full_width: usize,
    full_height: usize,
    geotransform: GeoTransform,
    data: Vec<f32>,
}

impl DemSubgrid {
    pub fn width(&self) -> usize {
        self.width
    }

    pub fn height(&self) -> usize {
        self.height
    }

    /// Samples WGS84 elevation at `(lat_deg, lon_deg)` using bilinear interpolation.
    /// Returns `None` for out-of-bounds or NoData pixels with zero locking.
    #[inline]
    pub fn sample_bilinear(&self, lat_deg: f64, lon_deg: f64) -> Option<f64> {
        let (col, row) = self.geotransform.geo_to_pixel_center(lon_deg, lat_deg);
        if col < -0.5
            || row < -0.5
            || col > (self.full_width as f64) - 0.5
            || row > (self.full_height as f64) - 0.5
        {
            return None;
        }
        let col_c = col.clamp(0.0, (self.full_width.saturating_sub(1)) as f64);
        let row_c = row.clamp(0.0, (self.full_height.saturating_sub(1)) as f64);
        let c0 = col_c.floor() as usize;
        let r0 = row_c.floor() as usize;
        let c1 = (c0 + 1).min(self.full_width - 1);
        let r1 = (r0 + 1).min(self.full_height - 1);
        let fx = col_c - c0 as f64;
        let fy = row_c - r0 as f64;

        let v00 = self.read_local(r0, c0);
        let v01 = self.read_local(r0, c1);
        let v10 = self.read_local(r1, c0);
        let v11 = self.read_local(r1, c1);

        if let (Some(a), Some(b), Some(c), Some(d)) = (v00, v01, v10, v11) {
            let w00 = (1.0 - fy) * (1.0 - fx);
            let w01 = (1.0 - fy) * fx;
            let w10 = fy * (1.0 - fx);
            let w11 = fy * fx;
            return Some(w00 * a + w01 * b + w10 * c + w11 * d);
        }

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

    #[inline]
    fn read_local(&self, full_row: usize, full_col: usize) -> Option<f64> {
        let lr = full_row.checked_sub(self.row_offset)?;
        let lc = full_col.checked_sub(self.col_offset)?;
        if lr >= self.height || lc >= self.width {
            return None;
        }
        let val = self.data[lr * self.width + lc] as f64;
        if val.is_finite() {
            Some(val)
        } else {
            None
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
        let file_len = f
            .metadata()
            .map_err(|e| BurstL2Error::io(format!("stat DEM '{}'", path.display()), e))?
            .len();
        let parsed = parse_dem_header(&mut f, file_len)?;
        Ok(Self::from_parsed(
            parsed,
            DemBacking::File {
                file: Mutex::new(f),
                file_len,
            },
        ))
    }

    /// Parses a WGS84 GeoTIFF DEM directly from in-memory bytes.
    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self, BurstL2Error> {
        let file_len = bytes.len() as u64;
        let mut cur = Cursor::new(&bytes);
        let parsed = parse_dem_header(&mut cur, file_len)?;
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
    /// Returns `Ok(None)` only for out-of-bounds or NoData pixels; propagates decode/I/O errors.
    pub fn sample_bilinear(&self, lat_deg: f64, lon_deg: f64) -> Result<Option<f64>, BurstL2Error> {
        let (col, row) = self.geotransform.geo_to_pixel_center(lon_deg, lat_deg);
        if col < -0.5
            || row < -0.5
            || col > (self.width as f64) - 0.5
            || row > (self.height as f64) - 0.5
        {
            return Ok(None);
        }
        let col_c = col.clamp(0.0, (self.width.saturating_sub(1)) as f64);
        let row_c = row.clamp(0.0, (self.height.saturating_sub(1)) as f64);
        let c0 = col_c.floor() as usize;
        let r0 = row_c.floor() as usize;
        let c1 = (c0 + 1).min(self.width - 1);
        let r1 = (r0 + 1).min(self.height - 1);
        let fx = col_c - c0 as f64;
        let fy = row_c - r0 as f64;

        let v00 = self.read_pixel(r0, c0)?;
        let v01 = self.read_pixel(r0, c1)?;
        let v10 = self.read_pixel(r1, c0)?;
        let v11 = self.read_pixel(r1, c1)?;

        if let (Some(a), Some(b), Some(c), Some(d)) = (v00, v01, v10, v11) {
            let w00 = (1.0 - fy) * (1.0 - fx);
            let w01 = (1.0 - fy) * fx;
            let w10 = fy * (1.0 - fx);
            let w11 = fy * fx;
            return Ok(Some(w00 * a + w01 * b + w10 * c + w11 * d));
        }

        // Fallback to nearest valid neighbor among the 4 corners.
        let candidates = [
            (v00, fx * fx + fy * fy),
            (v01, (1.0 - fx) * (1.0 - fx) + fy * fy),
            (v10, fx * fx + (1.0 - fy) * (1.0 - fy)),
            (v11, (1.0 - fx) * (1.0 - fx) + (1.0 - fy) * (1.0 - fy)),
        ];
        Ok(candidates
            .into_iter()
            .filter_map(|(v, dist)| v.map(|val| (val, dist)))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(val, _)| val))
    }

    /// Pre-loads a lock-free `DemSubgrid` covering `bbox_wsen` (`[west, south, east, north]`)
    /// expanded by `margin_deg`. Returns `Ok(None)` if the DEM does not overlap or the subgrid
    /// would exceed `MAX_DEM_SUBGRID_BYTES` (128 MiB), allowing safe fallback to `GeoTiffDem`.
    pub fn extract_subgrid(
        &self,
        bbox_wsen: [f64; 4],
        margin_deg: f64,
    ) -> Result<Option<DemSubgrid>, BurstL2Error> {
        let [west, south, east, north] = bbox_wsen;
        if !west.is_finite()
            || !south.is_finite()
            || !east.is_finite()
            || !north.is_finite()
            || !margin_deg.is_finite()
            || margin_deg < 0.0
        {
            return Ok(None);
        }
        let w = west - margin_deg;
        let e = east + margin_deg;
        let s = (south - margin_deg).max(-90.0);
        let n = (north + margin_deg).min(90.0);

        let corners = [(w, s), (w, n), (e, s), (e, n)];
        let mut min_col = f64::INFINITY;
        let mut max_col = f64::NEG_INFINITY;
        let mut min_row = f64::INFINITY;
        let mut max_row = f64::NEG_INFINITY;
        for &(lon, lat) in &corners {
            let (col, row) = self.geotransform.geo_to_pixel_center(lon, lat);
            min_col = min_col.min(col);
            max_col = max_col.max(col);
            min_row = min_row.min(row);
            max_row = max_row.max(row);
        }
        if max_col < -0.5
            || max_row < -0.5
            || min_col > (self.width as f64) - 0.5
            || min_row > (self.height as f64) - 0.5
        {
            return Ok(None);
        }

        // Guard band of 2 pixels guarantees bilinear stencil stays inside subgrid.
        let col_offset = (min_col.floor() - 2.0).max(0.0) as usize;
        let row_offset = (min_row.floor() - 2.0).max(0.0) as usize;
        let col_end = (max_col.ceil() + 3.0).clamp(0.0, self.width as f64) as usize;
        let row_end = (max_row.ceil() + 3.0).clamp(0.0, self.height as f64) as usize;
        if col_end <= col_offset || row_end <= row_offset {
            return Ok(None);
        }

        let sub_w = col_end - col_offset;
        let sub_h = row_end - row_offset;
        let Some(pixels) = sub_w.checked_mul(sub_h) else {
            return Ok(None);
        };
        let Some(bytes) = pixels.checked_mul(4) else {
            return Ok(None);
        };
        if bytes > MAX_DEM_SUBGRID_BYTES {
            return Ok(None);
        }

        let mut data = vec![f32::NAN; pixels];
        let nodata = self.nodata;
        let normalize = |raw: f32| -> f32 {
            let v = raw as f64;
            if !v.is_finite() {
                return f32::NAN;
            }
            if let Some(nd) = nodata {
                if nd.is_finite() && (v - nd).abs() <= 1e-6 * nd.abs().max(1.0) {
                    return f32::NAN;
                }
            }
            raw
        };

        match self.layout {
            BlockLayout::Strips { rows_per_strip } => {
                let first_s = row_offset / rows_per_strip;
                let last_s = (row_end - 1) / rows_per_strip;
                for bi in first_s..=last_s {
                    let block = self.get_or_decode_block(bi)?;
                    let b_r0 = bi * rows_per_strip;
                    let b_h = rows_per_strip.min(self.height.saturating_sub(b_r0));
                    let r_start = row_offset.max(b_r0);
                    let r_end = row_end.min(b_r0 + b_h);
                    for fr in r_start..r_end {
                        let lr = fr - b_r0;
                        let dst_row = (fr - row_offset) * sub_w;
                        let src_row = lr * self.width;
                        for fc in col_offset..col_end {
                            if let Some(&val) = block.get(src_row + fc) {
                                data[dst_row + (fc - col_offset)] = normalize(val);
                            }
                        }
                    }
                }
            }
            BlockLayout::Tiles {
                tile_width,
                tile_height,
                tiles_across,
            } => {
                let tr0 = row_offset / tile_height;
                let tr1 = (row_end - 1) / tile_height;
                let tc0 = col_offset / tile_width;
                let tc1 = (col_end - 1) / tile_width;
                for tr in tr0..=tr1 {
                    let b_r0 = tr * tile_height;
                    let r_start = row_offset.max(b_r0);
                    let r_end = row_end.min(b_r0 + tile_height);
                    for tc in tc0..=tc1 {
                        let b_c0 = tc * tile_width;
                        let c_start = col_offset.max(b_c0);
                        let c_end = col_end.min(b_c0 + tile_width);
                        let bi = tr
                            .checked_mul(tiles_across)
                            .and_then(|v| v.checked_add(tc))
                            .ok_or_else(|| {
                                BurstL2Error::DemDecode("tile index overflow".to_string())
                            })?;
                        let block = self.get_or_decode_block(bi)?;
                        for fr in r_start..r_end {
                            let lr = fr - b_r0;
                            let dst_row = (fr - row_offset) * sub_w;
                            let src_row = lr * tile_width;
                            for fc in c_start..c_end {
                                let lc = fc - b_c0;
                                if let Some(&val) = block.get(src_row + lc) {
                                    data[dst_row + (fc - col_offset)] = normalize(val);
                                }
                            }
                        }
                    }
                }
            }
        }

        Ok(Some(DemSubgrid {
            width: sub_w,
            height: sub_h,
            row_offset,
            col_offset,
            full_width: self.width,
            full_height: self.height,
            geotransform: self.geotransform,
            data,
        }))
    }

    /// Estimates fraction of valid DEM coverage over a burst geolocation grid.
    pub fn estimate_coverage_ratio(&self, points: &[(f64, f64)]) -> Result<f64, BurstL2Error> {
        if points.is_empty() {
            return Ok(0.0);
        }
        let mut valid = 0usize;
        for &(lat, lon) in points {
            if self.sample_bilinear(lat, lon)?.is_some() {
                valid += 1;
            }
        }
        Ok(valid as f64 / points.len() as f64)
    }

    fn read_pixel(&self, row: usize, col: usize) -> Result<Option<f64>, BurstL2Error> {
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
                let bi = tr
                    .checked_mul(tiles_across)
                    .and_then(|v| v.checked_add(tc))
                    .ok_or_else(|| BurstL2Error::DemDecode("tile index overflow".to_string()))?;
                (bi, row % tile_height, col % tile_width, tile_width)
            }
        };
        let block = self.get_or_decode_block(block_idx)?;
        let pixel_idx = local_r
            .checked_mul(block_w)
            .and_then(|v| v.checked_add(local_c))
            .ok_or_else(|| BurstL2Error::DemDecode("block pixel index overflow".to_string()))?;
        let Some(&raw_val) = block.get(pixel_idx) else {
            return Err(BurstL2Error::DemDecode(format!(
                "pixel index {pixel_idx} out of bounds in decoded block {block_idx}"
            )));
        };
        let val = raw_val as f64;
        if !val.is_finite() {
            return Ok(None);
        }
        if let Some(nd) = self.nodata {
            if nd.is_finite() && (val - nd).abs() <= 1e-6 * nd.abs().max(1.0) {
                return Ok(None);
            }
        }
        Ok(Some(val))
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
                let row_start = block_idx.checked_mul(rows_per_strip).ok_or_else(|| {
                    BurstL2Error::DemDecode("strip row_start overflow".to_string())
                })?;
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
        let pixel_count = block_w
            .checked_mul(block_h)
            .ok_or_else(|| BurstL2Error::DemDecode("block pixel count overflow".to_string()))?;
        let expected_bytes = pixel_count
            .checked_mul(bps)
            .ok_or_else(|| BurstL2Error::DemDecode("block byte size overflow".to_string()))?;
        if expected_bytes > MAX_DEM_BLOCK_BYTES {
            return Err(BurstL2Error::DemDecode(format!(
                "decoded block size {expected_bytes} exceeds MAX_DEM_BLOCK_BYTES ({MAX_DEM_BLOCK_BYTES})"
            )));
        }

        let decoded_arc = if byte_count == 0 {
            Arc::new(vec![f32::NAN; pixel_count])
        } else {
            let bc_usize = usize::try_from(byte_count).map_err(|_| {
                BurstL2Error::DemDecode("block byte count exceeds usize".to_string())
            })?;
            if bc_usize > MAX_DEM_BLOCK_BYTES {
                return Err(BurstL2Error::DemDecode(format!(
                    "compressed block size {bc_usize} exceeds MAX_DEM_BLOCK_BYTES ({MAX_DEM_BLOCK_BYTES})"
                )));
            }
            let compressed = self.backing.read_at(offset, bc_usize)?;
            let mut raw = match self.compression {
                1 => compressed,
                8 | 32_946 => {
                    let dec = ZlibDecoder::new(compressed.as_slice());
                    // Bound decompression stream to expected_bytes + 1 to defeat Zlib bombs.
                    let limit = (expected_bytes as u64).saturating_add(1);
                    let mut bounded = dec.take(limit);
                    let mut out = Vec::with_capacity(expected_bytes.min(MAX_DEM_BLOCK_BYTES));
                    bounded.read_to_end(&mut out).map_err(|e| {
                        BurstL2Error::DemDecode(format!("deflate decode failed: {e}"))
                    })?;
                    if out.len() > expected_bytes {
                        return Err(BurstL2Error::DemDecode(format!(
                            "deflate block expanded beyond expected {expected_bytes} bytes"
                        )));
                    }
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

fn parse_dem_header<R: Read + Seek>(
    r: &mut R,
    file_len: u64,
) -> Result<ParsedDemHeader, BurstL2Error> {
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
        let expected = tiles_across
            .checked_mul(tiles_down)
            .ok_or_else(|| BurstL2Error::DemDecode("tile grid count overflow".to_string()))?;
        let tile_bytes = tile_width
            .checked_mul(tile_height)
            .and_then(|n| n.checked_mul(sample_kind.bytes_per_sample()))
            .ok_or_else(|| BurstL2Error::DemDecode("tile byte size overflow".to_string()))?;
        if tile_bytes > MAX_DEM_BLOCK_BYTES {
            return Err(BurstL2Error::DemDecode(format!(
                "tile byte size {tile_bytes} exceeds MAX_DEM_BLOCK_BYTES ({MAX_DEM_BLOCK_BYTES})"
            )));
        }
        if offsets.len() != expected || counts.len() != expected {
            return Err(BurstL2Error::DemDecode(format!(
                "tile table length mismatch (expected {expected}, got {}/{})",
                offsets.len(),
                counts.len()
            )));
        }
        validate_block_ranges(&offsets, &counts, file_len)?;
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
        let expected_strips = height.div_ceil(rps);
        if offsets.len() != counts.len() {
            return Err(BurstL2Error::DemDecode(
                "StripOffsets and StripByteCounts length mismatch".to_string(),
            ));
        }
        if offsets.len() < expected_strips {
            return Err(BurstL2Error::DemDecode(format!(
                "StripOffsets length {} is fewer than expected {expected_strips} strips",
                offsets.len()
            )));
        }
        let max_strip_rows = rps.min(height);
        let strip_bytes = width
            .checked_mul(max_strip_rows)
            .and_then(|n| n.checked_mul(sample_kind.bytes_per_sample()))
            .ok_or_else(|| BurstL2Error::DemDecode("strip byte size overflow".to_string()))?;
        if strip_bytes > MAX_DEM_BLOCK_BYTES {
            return Err(BurstL2Error::DemDecode(format!(
                "strip byte size {strip_bytes} exceeds MAX_DEM_BLOCK_BYTES ({MAX_DEM_BLOCK_BYTES})"
            )));
        }
        validate_block_ranges(&offsets, &counts, file_len)?;
        (
            BlockLayout::Strips {
                rows_per_strip: rps,
            },
            offsets,
            counts,
        )
    };

    // GeoKey CRS gate: require Geographic WGS84 (GTModelTypeGeoKey=2, GeographicTypeGeoKey=4326 or 4979)
    // and fail closed on explicit orthometric vertical datums (e.g. EGM2008/EGM96/NAVD88/MSL).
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
    let geo_ascii_bytes = if let Some(&entry) = entries.get(&34_737) {
        Some(read_tag_raw_bytes(r, entry, order)?)
    } else {
        None
    };
    let key_count = geokeys[3] as usize;
    let mut model_type: Option<u64> = None;
    let mut raster_type: Option<u64> = None;
    let mut geographic_type: Option<u64> = None;
    let mut vertical_cs_type: Option<u64> = None;
    let mut vertical_datum: Option<u64> = None;
    let mut gt_citation: Option<String> = None;
    let mut vertical_citation: Option<String> = None;
    for i in 0..key_count {
        let base = 4 + i * 4;
        if base + 3 >= geokeys.len() {
            break;
        }
        let key_id = geokeys[base];
        let tiff_tag_loc = geokeys[base + 1];
        let count = geokeys[base + 2];
        let value = geokeys[base + 3];
        if tiff_tag_loc == 0 {
            match key_id {
                1024 => model_type = Some(value),
                1025 => raster_type = Some(value),
                2048 => geographic_type = Some(value),
                4096 => vertical_cs_type = Some(value),
                4098 => vertical_datum = Some(value),
                _ => {}
            }
        } else if tiff_tag_loc == 34_737 {
            match key_id {
                1026 => {
                    gt_citation = extract_geo_ascii_param(geo_ascii_bytes.as_deref(), value, count);
                }
                4097 => {
                    vertical_citation =
                        extract_geo_ascii_param(geo_ascii_bytes.as_deref(), value, count);
                }
                _ => {}
            }
        }
    }
    if model_type != Some(2) || !matches!(geographic_type, Some(4326 | 4979)) {
        return Err(BurstL2Error::DemCrsUnsupported {
            reason: format!(
                "expected WGS84 geographic DEM (model_type=2, geog_type=4326 or 4979), got model_type={model_type:?}, geog_type={geographic_type:?}"
            ),
        });
    }
    validate_dem_vertical_datum(
        vertical_cs_type,
        vertical_datum,
        gt_citation.as_deref(),
        vertical_citation.as_deref(),
    )?;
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
        let trimmed = raw_nd.split('\0').next().unwrap_or("").trim();
        if trimmed.is_empty() {
            None
        } else if trimmed.eq_ignore_ascii_case("nan") {
            Some(f64::NAN)
        } else {
            let parsed = trimmed.parse::<f64>().map_err(|_| {
                BurstL2Error::DemDecode(format!("invalid GDAL_NODATA value '{trimmed}'"))
            })?;
            if !parsed.is_finite() {
                return Err(BurstL2Error::DemDecode(format!(
                    "non-finite GDAL_NODATA value '{trimmed}'"
                )));
            }
            Some(parsed)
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

fn validate_block_ranges(
    offsets: &[u64],
    counts: &[u64],
    file_len: u64,
) -> Result<(), BurstL2Error> {
    for (idx, (&off, &cnt)) in offsets.iter().zip(counts.iter()).enumerate() {
        if cnt == 0 {
            continue;
        }
        if cnt > MAX_DEM_BLOCK_BYTES as u64 {
            return Err(BurstL2Error::DemDecode(format!(
                "block {idx} byte count {cnt} exceeds MAX_DEM_BLOCK_BYTES ({MAX_DEM_BLOCK_BYTES})"
            )));
        }
        let end = off.checked_add(cnt).ok_or_else(|| {
            BurstL2Error::DemDecode(format!("block {idx} offset + byte count overflow"))
        })?;
        if end > file_len {
            return Err(BurstL2Error::DemDecode(format!(
                "block {idx} range [{off}, {end}) exceeds file length {file_len}"
            )));
        }
    }
    Ok(())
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
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| read_u16(c, order) as u64)
            .collect(),
        4 => bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| read_u32(c, order) as u64)
            .collect(),
        16 | 18 => bytes
            .as_chunks::<8>()
            .0
            .iter()
            .map(|c| read_u64(c, order))
            .collect(),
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
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| read_f32(c, order) as f64)
            .collect(),
        12 => bytes
            .as_chunks::<8>()
            .0
            .iter()
            .map(|c| read_f64(c, order))
            .collect(),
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

/// Extracts one GeoKey ASCII citation slice from raw `GeoAsciiParamsTag (34737)`
/// bytes using exact byte offsets before UTF-8 conversion.
fn extract_geo_ascii_param(ascii_bytes: Option<&[u8]>, offset: u64, count: u64) -> Option<String> {
    let bytes = ascii_bytes?;
    if count == 0 {
        return None;
    }
    let start = usize::try_from(offset).ok()?;
    if start >= bytes.len() {
        return None;
    }
    let len = usize::try_from(count).ok()?;
    // Clamp slightly-overlong GeoKey counts (e.g. writers omitting trailing NUL
    // on GeoAsciiParamsTag) so orthometric citations are never silently skipped.
    let end = start.checked_add(len)?.min(bytes.len());
    let slice = bytes.get(start..end)?;
    let trimmed = slice
        .split(|&b| b == b'|' || b == 0)
        .next()
        .unwrap_or(slice);
    let text = String::from_utf8_lossy(trimmed).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

fn citation_indicates_orthometric_datum(citation: &str) -> Option<&'static str> {
    let lower = citation.to_ascii_lowercase();
    for (needle, label) in [
        ("egm2008", "EGM2008"),
        ("egm 2008", "EGM2008"),
        ("egm_2008", "EGM2008"),
        ("egm08", "EGM2008"),
        ("egm96", "EGM96"),
        ("egm 96", "EGM96"),
        ("egm_96", "EGM96"),
        ("egm84", "EGM84"),
        ("egm 84", "EGM84"),
        ("egm_84", "EGM84"),
        ("navd88", "NAVD88"),
        ("navd 88", "NAVD88"),
        ("ngvd29", "NGVD29"),
        ("orthometric", "orthometric"),
        ("geoid", "geoid"),
        ("mean sea level", "Mean Sea Level"),
    ] {
        if lower.contains(needle) {
            return Some(label);
        }
    }
    if lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|tok| tok == "msl")
    {
        return Some("MSL");
    }
    None
}

fn citation_explicitly_confirms_ellipsoidal(
    gt_citation: Option<&str>,
    vertical_citation: Option<&str>,
) -> bool {
    [vertical_citation, gt_citation]
        .into_iter()
        .flatten()
        .any(|text| {
            let lower = text.to_ascii_lowercase();
            lower.contains("ellipsoid") || lower.contains("4979")
        })
}

fn validate_dem_vertical_datum(
    vertical_cs_type: Option<u64>,
    vertical_datum: Option<u64>,
    gt_citation: Option<&str>,
    vertical_citation: Option<&str>,
) -> Result<(), BurstL2Error> {
    if let Some(vcs) = vertical_cs_type {
        match vcs {
            // GeoTIFF 1.0 VertCS_WGS_84_ellipsoid (5030) or explicit 3D WGS84 (4979).
            5030 | 4979 => {}
            // User-defined vertical CS: validated fail-closed below against citations.
            32_767 => {}
            3855 => {
                return Err(BurstL2Error::DemCrsUnsupported {
                    reason: "orthometric DEM vertical datum EGM2008 (VerticalCSTypeGeoKey=3855) is unsupported for Range-Doppler ECEF geometry; convert the DEM to WGS84 ellipsoid height (EPSG:4979 / *_ellipsoid.tif) first".to_string(),
                });
            }
            5773 => {
                return Err(BurstL2Error::DemCrsUnsupported {
                    reason: "orthometric DEM vertical datum EGM96 (VerticalCSTypeGeoKey=5773) is unsupported for Range-Doppler ECEF geometry; convert the DEM to WGS84 ellipsoid height (EPSG:4979 / *_ellipsoid.tif) first".to_string(),
                });
            }
            5703 => {
                return Err(BurstL2Error::DemCrsUnsupported {
                    reason: "orthometric DEM vertical datum NAVD88 (VerticalCSTypeGeoKey=5703) is unsupported for Range-Doppler ECEF geometry; convert the DEM to WGS84 ellipsoid height (EPSG:4979 / *_ellipsoid.tif) first".to_string(),
                });
            }
            5702 => {
                return Err(BurstL2Error::DemCrsUnsupported {
                    reason: "orthometric DEM vertical datum NGVD29 (VerticalCSTypeGeoKey=5702) is unsupported for Range-Doppler ECEF geometry; convert the DEM to WGS84 ellipsoid height (EPSG:4979 / *_ellipsoid.tif) first".to_string(),
                });
            }
            5714 | 5715 => {
                return Err(BurstL2Error::DemCrsUnsupported {
                    reason: format!(
                        "orthometric DEM vertical datum MSL (VerticalCSTypeGeoKey={vcs}) is unsupported for Range-Doppler ECEF geometry; convert the DEM to WGS84 ellipsoid height (EPSG:4979 / *_ellipsoid.tif) first"
                    ),
                });
            }
            other => {
                return Err(BurstL2Error::DemCrsUnsupported {
                    reason: format!(
                        "unsupported non-ellipsoidal DEM vertical CRS (VerticalCSTypeGeoKey={other}); convert the DEM to WGS84 ellipsoid height (EPSG:4979 / *_ellipsoid.tif) first"
                    ),
                });
            }
        }
    }

    // Fail-closed allowlist for VerticalDatumGeoKey (4098): only WGS84 ellipsoid
    // datum codes (5030/6030/6326) or user-defined (32767, checked below) may pass.
    if let Some(vdatum) = vertical_datum {
        match vdatum {
            5030 | 6030 | 6326 | 32_767 => {}
            other => {
                return Err(BurstL2Error::DemCrsUnsupported {
                    reason: format!(
                        "unsupported non-ellipsoidal DEM vertical datum (VerticalDatumGeoKey={other}); convert the DEM to WGS84 ellipsoid height (EPSG:4979 / *_ellipsoid.tif) first"
                    ),
                });
            }
        }
    }

    for (key_label, citation) in [
        ("VerticalCitationGeoKey (4097)", vertical_citation),
        ("GTCitationGeoKey (1026)", gt_citation),
    ] {
        if let Some(text) = citation {
            if let Some(detected) = citation_indicates_orthometric_datum(text) {
                return Err(BurstL2Error::DemCrsUnsupported {
                    reason: format!(
                        "orthometric DEM vertical datum '{detected}' detected in {key_label} ('{text}'); convert the DEM to WGS84 ellipsoid height (EPSG:4979 / *_ellipsoid.tif) first"
                    ),
                });
            }
        }
    }

    // User-defined vertical CS or datum (32767) must explicitly confirm ellipsoidal
    // height in its citation; otherwise fail closed so regional datums (e.g. Yellow Sea 1985,
    // CGVD2013, EVRF) cannot silently slip through.
    if (vertical_cs_type == Some(32_767) || vertical_datum == Some(32_767))
        && !citation_explicitly_confirms_ellipsoidal(gt_citation, vertical_citation)
    {
        return Err(BurstL2Error::DemCrsUnsupported {
            reason: "user-defined DEM vertical CRS/datum (32767) without explicit WGS84 ellipsoid confirmation is unsupported for Range-Doppler ECEF geometry; convert the DEM to WGS84 ellipsoid height (EPSG:4979 / *_ellipsoid.tif) first".to_string(),
        });
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn build_minimal_geotiff(geokeys: &[u16], geo_ascii: Option<&[u8]>) -> Vec<u8> {
        let mut buf = Vec::new();
        // Little-endian Classic TIFF header
        buf.extend_from_slice(b"II");
        buf.extend_from_slice(&42u16.to_le_bytes());
        buf.extend_from_slice(&8u32.to_le_bytes()); // IFD at offset 8

        let num_entries: u16 = if geo_ascii.is_some() { 13 } else { 12 };
        buf.extend_from_slice(&num_entries.to_le_bytes());

        let ifd_end = 8 + 2 + (num_entries as usize) * 12 + 4;
        let mut payload_offset = ifd_end as u32;
        let mut payload = Vec::new();

        let mut push_payload = |data: &[u8]| -> u32 {
            let off = payload_offset;
            payload.extend_from_slice(data);
            payload_offset += data.len() as u32;
            off
        };

        let pixel_bytes = [0.0f32; 4]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<_>>();
        let strip_off = push_payload(&pixel_bytes);

        let scale_bytes = [0.01f64, 0.01f64, 0.0f64]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<_>>();
        let scale_off = push_payload(&scale_bytes);

        let tie_bytes = [0.0f64, 0.0, 0.0, 100.0, 30.0, 0.0]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<_>>();
        let tie_off = push_payload(&tie_bytes);

        let geokey_bytes = geokeys
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<_>>();
        let geokey_off = push_payload(&geokey_bytes);

        let ascii_off = geo_ascii.map(&mut push_payload);

        let mut write_entry = |tag: u16, field_type: u16, count: u32, val: u32| {
            buf.extend_from_slice(&tag.to_le_bytes());
            buf.extend_from_slice(&field_type.to_le_bytes());
            buf.extend_from_slice(&count.to_le_bytes());
            buf.extend_from_slice(&val.to_le_bytes());
        };

        // Tags in ascending order
        write_entry(256, 4, 1, 2); // ImageWidth
        write_entry(257, 4, 1, 2); // ImageLength
        write_entry(258, 3, 1, 32); // BitsPerSample
        write_entry(259, 3, 1, 1); // Compression = None
        write_entry(273, 4, 1, strip_off); // StripOffsets
        write_entry(277, 3, 1, 1); // SamplesPerPixel
        write_entry(278, 4, 1, 2); // RowsPerStrip
        write_entry(279, 4, 1, pixel_bytes.len() as u32); // StripByteCounts
        write_entry(339, 3, 1, 3); // SampleFormat = IEEEFloat
        write_entry(33_550, 12, 3, scale_off); // ModelPixelScaleTag
        write_entry(33_922, 12, 6, tie_off); // ModelTiepointTag
        write_entry(34_735, 3, geokeys.len() as u32, geokey_off); // GeoKeyDirectoryTag
        if let (Some(bytes), Some(off)) = (geo_ascii, ascii_off) {
            if bytes.len() <= 4 {
                let mut inline = [0u8; 4];
                inline[..bytes.len()].copy_from_slice(bytes);
                write_entry(34_737, 2, bytes.len() as u32, u32::from_le_bytes(inline));
            } else {
                write_entry(34_737, 2, bytes.len() as u32, off);
            }
        }
        buf.extend_from_slice(&0u32.to_le_bytes()); // next IFD = 0
        buf.extend_from_slice(&payload);
        buf
    }

    #[test]
    fn parse_dem_header_accepts_wgs84_4326_and_4979_ellipsoidal_dems() {
        for geog_epsg in [4326u16, 4979u16] {
            let geokeys = [
                1, 1, 0, 2, // header: 2 keys
                1024, 0, 1, 2, // GTModelTypeGeoKey = Geographic
                2048, 0, 1, geog_epsg, // GeographicTypeGeoKey
            ];
            let data = build_minimal_geotiff(&geokeys, None);
            let len = data.len() as u64;
            let mut cursor = Cursor::new(data);
            parse_dem_header(&mut cursor, len)
                .unwrap_or_else(|e| panic!("EPSG:{geog_epsg} DEM must be accepted, got {e}"));
        }

        // Explicit ellipsoidal vertical CS (5030) + ellipsoidal citation must also pass.
        let ascii = b"WGS 84 ellipsoid height|\0";
        let geokeys = [
            1,
            1,
            0,
            4,
            1024,
            0,
            1,
            2,
            2048,
            0,
            1,
            4326,
            4096,
            0,
            1,
            5030,
            4097,
            34_737,
            (ascii.len() - 1) as u16,
            0,
        ];
        let data = build_minimal_geotiff(&geokeys, Some(ascii));
        let len = data.len() as u64;
        let mut cursor = Cursor::new(data);
        parse_dem_header(&mut cursor, len).expect("WGS84 ellipsoid height DEM must pass");
    }

    #[test]
    fn parse_dem_header_rejects_explicit_orthometric_vertical_cs_codes() {
        for (vcs, expected_label) in [
            (3855u16, "EGM2008"),
            (5773u16, "EGM96"),
            (5703u16, "NAVD88"),
            (5714u16, "MSL"),
        ] {
            let geokeys = [1, 1, 0, 3, 1024, 0, 1, 2, 2048, 0, 1, 4326, 4096, 0, 1, vcs];
            let data = build_minimal_geotiff(&geokeys, None);
            let len = data.len() as u64;
            let mut cursor = Cursor::new(data);
            let err = parse_dem_header(&mut cursor, len)
                .err()
                .expect("orthometric VerticalCSTypeGeoKey must be rejected");
            match err {
                BurstL2Error::DemCrsUnsupported { reason } => {
                    assert!(
                        reason.contains(expected_label) && reason.contains("WGS84 ellipsoid"),
                        "unexpected rejection reason for {vcs}: {reason}"
                    );
                }
                other => panic!("expected DemCrsUnsupported, got {other:?}"),
            }
        }
    }

    #[test]
    fn parse_dem_header_rejects_orthometric_ascii_citations_with_byte_accurate_offsets() {
        // Prefix with a non-UTF-8 byte (0xFF) before the second citation to ensure
        // byte-offset slicing on GeoAsciiParamsTag (34737) is unaffected by UTF-8 expansion.
        let mut ascii = Vec::new();
        ascii.extend_from_slice(b"bad\xffprefix|");
        let cit_offset = ascii.len() as u16;
        let cit = b"WGS 84 + EGM2008 height|";
        ascii.extend_from_slice(cit);
        ascii.push(0);

        let geokeys_1026 = [
            1,
            1,
            0,
            3,
            1024,
            0,
            1,
            2,
            2048,
            0,
            1,
            4326,
            1026,
            34_737,
            cit.len() as u16,
            cit_offset,
        ];
        let data = build_minimal_geotiff(&geokeys_1026, Some(&ascii));
        let len = data.len() as u64;
        let mut cursor = Cursor::new(data);
        let err = parse_dem_header(&mut cursor, len)
            .err()
            .expect("GTCitationGeoKey EGM2008 must be rejected");
        assert!(matches!(
            err,
            BurstL2Error::DemCrsUnsupported { ref reason }
                if reason.contains("EGM2008") && reason.contains("WGS84 ellipsoid")
        ));

        // VerticalCitationGeoKey (4097) with user-defined VerticalCSTypeGeoKey (32767)
        let ascii2 = b"EGM96 orthometric height|\0";
        let geokeys_4097 = [
            1,
            1,
            0,
            4,
            1024,
            0,
            1,
            2,
            2048,
            0,
            1,
            4326,
            4096,
            0,
            1,
            32_767,
            4097,
            34_737,
            (ascii2.len() - 1) as u16,
            0,
        ];
        let data2 = build_minimal_geotiff(&geokeys_4097, Some(ascii2));
        let len2 = data2.len() as u64;
        let mut cursor2 = Cursor::new(data2);
        let err2 = parse_dem_header(&mut cursor2, len2)
            .err()
            .expect("VerticalCitationGeoKey EGM96 must be rejected");
        assert!(matches!(
            err2,
            BurstL2Error::DemCrsUnsupported { ref reason }
                if reason.contains("EGM96") && reason.contains("WGS84 ellipsoid")
        ));

        // User-defined VerticalCSTypeGeoKey (32767) with unlisted regional datum must fail closed.
        let ascii_regional = b"Yellow Sea 1985 height|\0";
        let geokeys_regional = [
            1,
            1,
            0,
            4,
            1024,
            0,
            1,
            2,
            2048,
            0,
            1,
            4326,
            4096,
            0,
            1,
            32_767,
            4097,
            34_737,
            (ascii_regional.len() - 1) as u16,
            0,
        ];
        let data3 = build_minimal_geotiff(&geokeys_regional, Some(ascii_regional));
        let len3 = data3.len() as u64;
        let mut cursor3 = Cursor::new(data3);
        let err3 = parse_dem_header(&mut cursor3, len3)
            .err()
            .expect("user-defined regional vertical datum must fail closed");
        assert!(matches!(
            err3,
            BurstL2Error::DemCrsUnsupported { ref reason } if reason.contains("32767")
        ));

        // Unlisted regional VerticalDatumGeoKey (5136 = Yellow Sea 1985) must fail closed.
        let geokeys_vdatum = [
            1, 1, 0, 3, 1024, 0, 1, 2, 2048, 0, 1, 4326, 4098, 0, 1, 5136,
        ];
        let data4 = build_minimal_geotiff(&geokeys_vdatum, None);
        let len4 = data4.len() as u64;
        let mut cursor4 = Cursor::new(data4);
        assert!(matches!(
            parse_dem_header(&mut cursor4, len4),
            Err(BurstL2Error::DemCrsUnsupported { .. })
        ));

        // Overlong ASCII GeoKey count (missing trailing NUL in tag) must still be clamped & inspected.
        let ascii_no_nul = b"WGS 84 + EGM2008 height|";
        let geokeys_overlong = [
            1,
            1,
            0,
            3,
            1024,
            0,
            1,
            2,
            2048,
            0,
            1,
            4326,
            1026,
            34_737,
            (ascii_no_nul.len() + 1) as u16,
            0,
        ];
        let data5 = build_minimal_geotiff(&geokeys_overlong, Some(ascii_no_nul));
        let len5 = data5.len() as u64;
        let mut cursor5 = Cursor::new(data5);
        assert!(matches!(
            parse_dem_header(&mut cursor5, len5),
            Err(BurstL2Error::DemCrsUnsupported { ref reason }) if reason.contains("EGM2008")
        ));
    }
}
