use std::fs::{self, File};
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

use sha2::{Digest, Sha256};

use crate::error::BurstL2Error;

/// Automatic BigTIFF upgrade threshold (`3.5 GiB` = `3_758_096_384` bytes),
/// preventing Classic TIFF 4 GiB offset overflow on full-frame NISAR scenes.
pub const BIGTIFF_AUTO_THRESHOLD_BYTES: u64 = 3_758_096_384;

/// Default strip height for streaming GeoTIFF/BigTIFF exports.
pub const DEFAULT_STREAMING_ROWS_PER_STRIP: usize = 64;

/// Supported single-band GeoTIFF sample types for streaming writers/readers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TiffSampleType {
    Float32,
    UInt8,
}

impl TiffSampleType {
    #[inline]
    pub fn bytes_per_sample(self) -> usize {
        match self {
            Self::Float32 => 4,
            Self::UInt8 => 1,
        }
    }

    #[inline]
    fn bits_per_sample(self) -> u8 {
        match self {
            Self::Float32 => 32,
            Self::UInt8 => 8,
        }
    }

    #[inline]
    fn sample_format_code(self) -> u8 {
        match self {
            Self::Float32 => 3, // IEEEFP
            Self::UInt8 => 1,   // UINT
        }
    }

    #[inline]
    fn nodata_spec(self) -> (u32, [u8; 4]) {
        match self {
            Self::Float32 => (4, *b"NaN\0"),
            Self::UInt8 => (2, [b'0', 0, 0, 0]),
        }
    }
}

/// Options controlling streaming GeoTIFF/BigTIFF emission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamingTiffOptions {
    pub rows_per_strip: usize,
    pub force_bigtiff: bool,
}

impl Default for StreamingTiffOptions {
    fn default() -> Self {
        Self {
            rows_per_strip: DEFAULT_STREAMING_ROWS_PER_STRIP,
            force_bigtiff: false,
        }
    }
}

/// Summary returned upon finishing a streaming GeoTIFF/BigTIFF write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamingTiffSummary {
    pub width: usize,
    pub height: usize,
    pub is_bigtiff: bool,
    pub total_bytes: u64,
    pub rows_per_strip: usize,
    pub strip_count: usize,
    /// Streaming SHA-256 hex digest of all written pixel payload bytes (`O(1)` RAM).
    pub payload_sha256: String,
}

/// Precomputed deterministic byte layout for a projected UTM Classic TIFF or BigTIFF.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectedGeoTiffLayout {
    pub width: usize,
    pub height: usize,
    pub sample_type: TiffSampleType,
    pub rows_per_strip: usize,
    pub strip_count: usize,
    pub bytes_per_row: u64,
    pub is_bigtiff: bool,
    pub ifd_offset: u64,
    pub strip_offsets_pos: u64,
    pub strip_counts_pos: u64,
    pub pixel_scale_pos: u64,
    pub tiepoint_pos: u64,
    pub geokeys_pos: u64,
    pub geo_ascii_pos: u64,
    pub pixel_data_start: u64,
    pub total_file_bytes: u64,
    pub strip_offsets: Vec<u64>,
    pub strip_counts: Vec<u64>,
}

/// Computes the deterministic Classic TIFF (v42) or BigTIFF (v43) layout for a projected UTM raster.
///
/// Automatically upgrades to BigTIFF (64-bit offsets) whenever the total file size exceeds
/// [`BIGTIFF_AUTO_THRESHOLD_BYTES`] (`3.5 GiB`) or when `opts.force_bigtiff` is `true`.
#[allow(clippy::too_many_arguments)]
pub fn plan_projected_geotiff_layout(
    width: usize,
    height: usize,
    sample_type: TiffSampleType,
    epsg: u32,
    origin_x_m: f64,
    origin_y_m: f64,
    pixel_scale_x_m: f64,
    pixel_scale_y_m: f64,
    opts: StreamingTiffOptions,
) -> Result<ProjectedGeoTiffLayout, BurstL2Error> {
    if width == 0 || height == 0 {
        return Err(BurstL2Error::TiffEncode(
            "GeoTIFF dimensions must be non-zero".to_string(),
        ));
    }
    if !origin_x_m.is_finite()
        || !origin_y_m.is_finite()
        || !pixel_scale_x_m.is_finite()
        || !pixel_scale_y_m.is_finite()
        || pixel_scale_x_m <= 0.0
        || pixel_scale_y_m <= 0.0
    {
        return Err(BurstL2Error::TiffEncode(
            "GeoTIFF origin and pixel scales must be finite and positive".to_string(),
        ));
    }
    if u32::try_from(width).is_err() || u32::try_from(height).is_err() {
        return Err(BurstL2Error::TiffEncode(
            "GeoTIFF dimensions exceed u32".to_string(),
        ));
    }
    let (geo_keys, geo_ascii) = utm_geokeys_and_citation(epsg)?;
    let rps = opts.rows_per_strip.max(1).min(height);
    let strip_count = height.div_ceil(rps);
    let bps = sample_type.bytes_per_sample() as u64;
    let bytes_per_row = (width as u64)
        .checked_mul(bps)
        .ok_or_else(|| BurstL2Error::ArithmeticOverflow("GeoTIFF row bytes".to_string()))?;
    let total_pixel_bytes = (height as u64)
        .checked_mul(bytes_per_row)
        .ok_or_else(|| BurstL2Error::ArithmeticOverflow("GeoTIFF pixel bytes".to_string()))?;

    let compute_for = |bigtiff: bool| -> Result<ProjectedGeoTiffLayout, BurstL2Error> {
        let num_entries: u64 = 15;
        let ifd_offset: u64 = if bigtiff { 16 } else { 8 };
        let ifd_size: u64 = if bigtiff {
            8 + num_entries * 20 + 8
        } else {
            2 + num_entries * 12 + 4
        };
        let mut cursor = ifd_offset
            .checked_add(ifd_size)
            .ok_or_else(|| BurstL2Error::ArithmeticOverflow("IFD size".to_string()))?;
        let inline_strips = strip_count == 1;
        let entry_bytes: u64 = if bigtiff { 8 } else { 4 };
        let strip_offsets_pos = cursor;
        if !inline_strips {
            cursor = cursor
                .checked_add((strip_count as u64).saturating_mul(entry_bytes))
                .ok_or_else(|| BurstL2Error::ArithmeticOverflow("strip offsets".to_string()))?;
        }
        let strip_counts_pos = cursor;
        if !inline_strips {
            cursor = cursor
                .checked_add((strip_count as u64).saturating_mul(entry_bytes))
                .ok_or_else(|| BurstL2Error::ArithmeticOverflow("strip counts".to_string()))?;
        }
        let pixel_scale_pos = cursor;
        cursor = cursor
            .checked_add(24)
            .ok_or_else(|| BurstL2Error::ArithmeticOverflow("pixel scale".to_string()))?;
        let tiepoint_pos = cursor;
        cursor = cursor
            .checked_add(48)
            .ok_or_else(|| BurstL2Error::ArithmeticOverflow("tiepoint".to_string()))?;
        let geokeys_pos = cursor;
        cursor = cursor
            .checked_add((geo_keys.len() as u64) * 2)
            .ok_or_else(|| BurstL2Error::ArithmeticOverflow("geokeys".to_string()))?;
        let geo_ascii_pos = cursor;
        cursor = cursor
            .checked_add(geo_ascii.len() as u64)
            .ok_or_else(|| BurstL2Error::ArithmeticOverflow("geo ascii".to_string()))?;
        let align: u64 = if bigtiff { 8 } else { 4 };
        let pad = (align - (cursor % align)) % align;
        let pixel_data_start = cursor
            .checked_add(pad)
            .ok_or_else(|| BurstL2Error::ArithmeticOverflow("pixel start".to_string()))?;
        let total_file_bytes = pixel_data_start
            .checked_add(total_pixel_bytes)
            .ok_or_else(|| BurstL2Error::ArithmeticOverflow("GeoTIFF file bytes".to_string()))?;

        let mut strip_offsets = Vec::with_capacity(strip_count);
        let mut strip_counts = Vec::with_capacity(strip_count);
        let mut cur_off = pixel_data_start;
        for s in 0..strip_count {
            let h = rps.min(height - s * rps) as u64;
            let bc = h
                .checked_mul(bytes_per_row)
                .ok_or_else(|| BurstL2Error::ArithmeticOverflow("strip byte count".to_string()))?;
            strip_offsets.push(cur_off);
            strip_counts.push(bc);
            cur_off = cur_off
                .checked_add(bc)
                .ok_or_else(|| BurstL2Error::ArithmeticOverflow("strip offset".to_string()))?;
        }
        Ok(ProjectedGeoTiffLayout {
            width,
            height,
            sample_type,
            rows_per_strip: rps,
            strip_count,
            bytes_per_row,
            is_bigtiff: bigtiff,
            ifd_offset,
            strip_offsets_pos,
            strip_counts_pos,
            pixel_scale_pos,
            tiepoint_pos,
            geokeys_pos,
            geo_ascii_pos,
            pixel_data_start,
            total_file_bytes,
            strip_offsets,
            strip_counts,
        })
    };

    if opts.force_bigtiff {
        return compute_for(true);
    }
    let classic = compute_for(false)?;
    if classic.total_file_bytes > BIGTIFF_AUTO_THRESHOLD_BYTES
        || classic.total_file_bytes > u32::MAX as u64
    {
        compute_for(true)
    } else {
        Ok(classic)
    }
}

/// Incremental row-streaming projected UTM GeoTIFF / BigTIFF writer (`O(W)` RAM).
///
/// Writes header, IFD, strip offset/count tables, and GeoTIFF tags up front,
/// then streams pixel rows directly to disk without holding the full raster in RAM.
/// Automatically emits BigTIFF (version 43, 64-bit offsets) above `3.5 GiB`.
pub struct StreamingProjectedGeoTiffWriter {
    writer: BufWriter<File>,
    layout: ProjectedGeoTiffLayout,
    rows_written: usize,
    row_scratch: Vec<u8>,
    payload_hasher: Sha256,
}

impl StreamingProjectedGeoTiffWriter {
    /// Creates a streaming Float32 WGS84 UTM projected GeoTIFF/BigTIFF writer.
    #[allow(clippy::too_many_arguments)]
    pub fn create_float32(
        path: &Path,
        width: usize,
        height: usize,
        epsg: u32,
        origin_x_m: f64,
        origin_y_m: f64,
        pixel_scale_x_m: f64,
        pixel_scale_y_m: f64,
        opts: StreamingTiffOptions,
    ) -> Result<Self, BurstL2Error> {
        Self::create(
            path,
            width,
            height,
            TiffSampleType::Float32,
            epsg,
            origin_x_m,
            origin_y_m,
            pixel_scale_x_m,
            pixel_scale_y_m,
            opts,
        )
    }

    /// Creates a streaming UInt8 WGS84 UTM projected GeoTIFF/BigTIFF writer.
    #[allow(clippy::too_many_arguments)]
    pub fn create_u8(
        path: &Path,
        width: usize,
        height: usize,
        epsg: u32,
        origin_x_m: f64,
        origin_y_m: f64,
        pixel_scale_x_m: f64,
        pixel_scale_y_m: f64,
        opts: StreamingTiffOptions,
    ) -> Result<Self, BurstL2Error> {
        Self::create(
            path,
            width,
            height,
            TiffSampleType::UInt8,
            epsg,
            origin_x_m,
            origin_y_m,
            pixel_scale_x_m,
            pixel_scale_y_m,
            opts,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn create(
        path: &Path,
        width: usize,
        height: usize,
        sample_type: TiffSampleType,
        epsg: u32,
        origin_x_m: f64,
        origin_y_m: f64,
        pixel_scale_x_m: f64,
        pixel_scale_y_m: f64,
        opts: StreamingTiffOptions,
    ) -> Result<Self, BurstL2Error> {
        let (geo_keys, geo_ascii) = utm_geokeys_and_citation(epsg)?;
        let layout = plan_projected_geotiff_layout(
            width,
            height,
            sample_type,
            epsg,
            origin_x_m,
            origin_y_m,
            pixel_scale_x_m,
            pixel_scale_y_m,
            opts,
        )?;
        let file = File::create(path)
            .map_err(|e| BurstL2Error::io(format!("create GeoTIFF '{}'", path.display()), e))?;
        let mut w = BufWriter::with_capacity(256 * 1024, file);
        write_projected_header_and_metadata(
            &mut w,
            &layout,
            origin_x_m,
            origin_y_m,
            pixel_scale_x_m,
            pixel_scale_y_m,
            &geo_keys,
            &geo_ascii,
        )?;
        let scratch_cap = usize::try_from(layout.bytes_per_row).unwrap_or(0);
        Ok(Self {
            writer: w,
            layout,
            rows_written: 0,
            row_scratch: Vec::with_capacity(scratch_cap),
            payload_hasher: Sha256::new(),
        })
    }

    #[inline]
    pub fn is_bigtiff(&self) -> bool {
        self.layout.is_bigtiff
    }

    #[inline]
    pub fn width(&self) -> usize {
        self.layout.width
    }

    #[inline]
    pub fn height(&self) -> usize {
        self.layout.height
    }

    #[inline]
    pub fn rows_written(&self) -> usize {
        self.rows_written
    }

    /// Streams one or more complete Float32 rows (`rows.len()` must be a multiple of `width`).
    pub fn write_f32_rows(&mut self, rows: &[f32]) -> Result<(), BurstL2Error> {
        if self.layout.sample_type != TiffSampleType::Float32 {
            return Err(BurstL2Error::TiffEncode(
                "write_f32_rows called on non-Float32 GeoTIFF writer".to_string(),
            ));
        }
        if rows.is_empty() {
            return Ok(());
        }
        let w = self.layout.width;
        if !rows.len().is_multiple_of(w) {
            return Err(BurstL2Error::TiffEncode(format!(
                "row slice length {} is not a multiple of width {w}",
                rows.len()
            )));
        }
        let nrows = rows.len() / w;
        if self.rows_written.saturating_add(nrows) > self.layout.height {
            return Err(BurstL2Error::TiffEncode(format!(
                "writing {nrows} rows at row {} exceeds height {}",
                self.rows_written, self.layout.height
            )));
        }
        for row in rows.chunks_exact(w) {
            self.row_scratch.clear();
            for &val in row {
                self.row_scratch.extend_from_slice(&val.to_le_bytes());
            }
            self.payload_hasher.update(&self.row_scratch);
            self.writer
                .write_all(&self.row_scratch)
                .map_err(|e| BurstL2Error::io("write streaming Float32 GeoTIFF row", e))?;
        }
        self.rows_written += nrows;
        Ok(())
    }

    /// Streams one or more complete UInt8 rows (`rows.len()` must be a multiple of `width`).
    pub fn write_u8_rows(&mut self, rows: &[u8]) -> Result<(), BurstL2Error> {
        if self.layout.sample_type != TiffSampleType::UInt8 {
            return Err(BurstL2Error::TiffEncode(
                "write_u8_rows called on non-UInt8 GeoTIFF writer".to_string(),
            ));
        }
        if rows.is_empty() {
            return Ok(());
        }
        let w = self.layout.width;
        if !rows.len().is_multiple_of(w) {
            return Err(BurstL2Error::TiffEncode(format!(
                "row slice length {} is not a multiple of width {w}",
                rows.len()
            )));
        }
        let nrows = rows.len() / w;
        if self.rows_written.saturating_add(nrows) > self.layout.height {
            return Err(BurstL2Error::TiffEncode(format!(
                "writing {nrows} rows at row {} exceeds height {}",
                self.rows_written, self.layout.height
            )));
        }
        self.payload_hasher.update(rows);
        self.writer
            .write_all(rows)
            .map_err(|e| BurstL2Error::io("write streaming UInt8 GeoTIFF rows", e))?;
        self.rows_written += nrows;
        Ok(())
    }

    /// Verifies all rows were written, flushes buffers, and `sync_all`s the file handle.
    pub fn finish(mut self) -> Result<StreamingTiffSummary, BurstL2Error> {
        if self.rows_written != self.layout.height {
            return Err(BurstL2Error::TiffEncode(format!(
                "incomplete streaming GeoTIFF: wrote {} of {} rows",
                self.rows_written, self.layout.height
            )));
        }
        self.writer
            .flush()
            .map_err(|e| BurstL2Error::io("flush streaming GeoTIFF", e))?;
        self.writer
            .get_ref()
            .sync_all()
            .map_err(|e| BurstL2Error::io("sync streaming GeoTIFF", e))?;
        let digest = self.payload_hasher.finalize();
        let mut payload_sha256 = String::with_capacity(64);
        for b in digest {
            use std::fmt::Write as _;
            let _ = write!(payload_sha256, "{b:02x}");
        }
        Ok(StreamingTiffSummary {
            width: self.layout.width,
            height: self.layout.height,
            is_bigtiff: self.layout.is_bigtiff,
            total_bytes: self.layout.total_file_bytes,
            rows_per_strip: self.layout.rows_per_strip,
            strip_count: self.layout.strip_count,
            payload_sha256,
        })
    }
}

#[allow(clippy::too_many_arguments)]
fn write_projected_header_and_metadata(
    w: &mut BufWriter<File>,
    layout: &ProjectedGeoTiffLayout,
    origin_x: f64,
    origin_y: f64,
    scale_x: f64,
    scale_y: f64,
    geo_keys: &[u16],
    geo_ascii: &[u8],
) -> Result<(), BurstL2Error> {
    let write_all = |w: &mut BufWriter<File>, bytes: &[u8]| -> Result<(), BurstL2Error> {
        w.write_all(bytes)
            .map_err(|e| BurstL2Error::io("write GeoTIFF header", e))
    };
    let width_u32 = layout.width as u32;
    let height_u32 = layout.height as u32;
    let rps_u32 = layout.rows_per_strip as u32;
    let bits = layout.sample_type.bits_per_sample();
    let fmt = layout.sample_type.sample_format_code();
    let (nodata_len, nodata_bytes4) = layout.sample_type.nodata_spec();
    let inline_strips = layout.strip_count == 1;

    if layout.is_bigtiff {
        let write_entry = |w: &mut BufWriter<File>,
                           tag: u16,
                           ty: u16,
                           cnt: u64,
                           val: [u8; 8]|
         -> Result<(), BurstL2Error> {
            write_all(w, &tag.to_le_bytes())?;
            write_all(w, &ty.to_le_bytes())?;
            write_all(w, &cnt.to_le_bytes())?;
            write_all(w, &val)
        };
        let u32_inline = |v: u32| -> [u8; 8] {
            let b = v.to_le_bytes();
            [b[0], b[1], b[2], b[3], 0, 0, 0, 0]
        };
        let u8_inline = |v: u8| -> [u8; 8] { [v, 0, 0, 0, 0, 0, 0, 0] };

        write_all(w, b"II")?;
        write_all(w, &43u16.to_le_bytes())?;
        write_all(w, &8u16.to_le_bytes())?;
        write_all(w, &0u16.to_le_bytes())?;
        write_all(w, &layout.ifd_offset.to_le_bytes())?;
        write_all(w, &15u64.to_le_bytes())?;

        let off_val = if inline_strips {
            layout.strip_offsets[0].to_le_bytes()
        } else {
            layout.strip_offsets_pos.to_le_bytes()
        };
        let cnt_val = if inline_strips {
            layout.strip_counts[0].to_le_bytes()
        } else {
            layout.strip_counts_pos.to_le_bytes()
        };
        let nodata_val8 = [
            nodata_bytes4[0],
            nodata_bytes4[1],
            nodata_bytes4[2],
            nodata_bytes4[3],
            0,
            0,
            0,
            0,
        ];

        // Strictly ascending tag ID order (15 BigTIFF entries).
        write_entry(w, 256, 4, 1, u32_inline(width_u32))?;
        write_entry(w, 257, 4, 1, u32_inline(height_u32))?;
        write_entry(w, 258, 3, 1, u8_inline(bits))?;
        write_entry(w, 259, 3, 1, u8_inline(1))?;
        write_entry(w, 262, 3, 1, u8_inline(1))?;
        write_entry(w, 273, 16, layout.strip_count as u64, off_val)?;
        write_entry(w, 277, 3, 1, u8_inline(1))?;
        write_entry(w, 278, 4, 1, u32_inline(rps_u32))?;
        write_entry(w, 279, 16, layout.strip_count as u64, cnt_val)?;
        write_entry(w, 339, 3, 1, u8_inline(fmt))?;
        write_entry(w, 33_550, 12, 3, layout.pixel_scale_pos.to_le_bytes())?;
        write_entry(w, 33_922, 12, 6, layout.tiepoint_pos.to_le_bytes())?;
        write_entry(
            w,
            34_735,
            3,
            geo_keys.len() as u64,
            layout.geokeys_pos.to_le_bytes(),
        )?;
        write_entry(
            w,
            34_737,
            2,
            geo_ascii.len() as u64,
            layout.geo_ascii_pos.to_le_bytes(),
        )?;
        write_entry(w, 42_113, 2, nodata_len as u64, nodata_val8)?;
        write_all(w, &0u64.to_le_bytes())?;

        if !inline_strips {
            for &off in &layout.strip_offsets {
                write_all(w, &off.to_le_bytes())?;
            }
            for &bc in &layout.strip_counts {
                write_all(w, &bc.to_le_bytes())?;
            }
        }
    } else {
        let write_entry = |w: &mut BufWriter<File>,
                           tag: u16,
                           ty: u16,
                           cnt: u32,
                           val: [u8; 4]|
         -> Result<(), BurstL2Error> {
            write_all(w, &tag.to_le_bytes())?;
            write_all(w, &ty.to_le_bytes())?;
            write_all(w, &cnt.to_le_bytes())?;
            write_all(w, &val)
        };

        write_all(w, b"II")?;
        write_all(w, &42u16.to_le_bytes())?;
        write_all(w, &(layout.ifd_offset as u32).to_le_bytes())?;
        write_all(w, &15u16.to_le_bytes())?;

        let off_val = if inline_strips {
            (layout.strip_offsets[0] as u32).to_le_bytes()
        } else {
            (layout.strip_offsets_pos as u32).to_le_bytes()
        };
        let cnt_val = if inline_strips {
            (layout.strip_counts[0] as u32).to_le_bytes()
        } else {
            (layout.strip_counts_pos as u32).to_le_bytes()
        };

        write_entry(w, 256, 4, 1, width_u32.to_le_bytes())?;
        write_entry(w, 257, 4, 1, height_u32.to_le_bytes())?;
        write_entry(w, 258, 3, 1, [bits, 0, 0, 0])?;
        write_entry(w, 259, 3, 1, [1, 0, 0, 0])?;
        write_entry(w, 262, 3, 1, [1, 0, 0, 0])?;
        write_entry(w, 273, 4, layout.strip_count as u32, off_val)?;
        write_entry(w, 277, 3, 1, [1, 0, 0, 0])?;
        write_entry(w, 278, 4, 1, rps_u32.to_le_bytes())?;
        write_entry(w, 279, 4, layout.strip_count as u32, cnt_val)?;
        write_entry(w, 339, 3, 1, [fmt, 0, 0, 0])?;
        write_entry(
            w,
            33_550,
            12,
            3,
            (layout.pixel_scale_pos as u32).to_le_bytes(),
        )?;
        write_entry(w, 33_922, 12, 6, (layout.tiepoint_pos as u32).to_le_bytes())?;
        write_entry(
            w,
            34_735,
            3,
            geo_keys.len() as u32,
            (layout.geokeys_pos as u32).to_le_bytes(),
        )?;
        write_entry(
            w,
            34_737,
            2,
            geo_ascii.len() as u32,
            (layout.geo_ascii_pos as u32).to_le_bytes(),
        )?;
        write_entry(w, 42_113, 2, nodata_len, nodata_bytes4)?;
        write_all(w, &0u32.to_le_bytes())?;

        if !inline_strips {
            for &off in &layout.strip_offsets {
                write_all(w, &(off as u32).to_le_bytes())?;
            }
            for &bc in &layout.strip_counts {
                write_all(w, &(bc as u32).to_le_bytes())?;
            }
        }
    }

    for v in [
        scale_x, scale_y, 0.0, 0.0, 0.0, 0.0, origin_x, origin_y, 0.0,
    ] {
        write_all(w, &v.to_le_bytes())?;
    }
    for &k in geo_keys {
        write_all(w, &k.to_le_bytes())?;
    }
    write_all(w, geo_ascii)?;
    let written_before_pad = layout.geo_ascii_pos + geo_ascii.len() as u64;
    let pad = layout.pixel_data_start.saturating_sub(written_before_pad);
    for _ in 0..pad {
        write_all(w, &[0u8])?;
    }
    Ok(())
}

/// Random-access windowed reader for uncompressed single-band Classic TIFF (v42)
/// and BigTIFF (v43) files produced by EOStage, validating full IFD & strip byte bounds.
pub struct ProjectedGeoTiffReader {
    file: File,
    width: usize,
    height: usize,
    rows_per_strip: usize,
    sample_type: TiffSampleType,
    is_bigtiff: bool,
    strip_offsets: Vec<u64>,
    strip_counts: Vec<u64>,
    row_scratch: Vec<u8>,
}

impl ProjectedGeoTiffReader {
    /// Opens and structurally validates a Classic TIFF (v42) or BigTIFF (v43) file.
    pub fn open(path: &Path) -> Result<Self, BurstL2Error> {
        let md = fs::symlink_metadata(path)
            .map_err(|e| BurstL2Error::io(format!("stat GeoTIFF '{}'", path.display()), e))?;
        if md.file_type().is_symlink() || !md.file_type().is_file() {
            return Err(BurstL2Error::TiffEncode(format!(
                "GeoTIFF '{}' must be a regular non-symlink file",
                path.display()
            )));
        }
        let file_len = md.len();
        if file_len < 16 {
            return Err(BurstL2Error::TiffEncode(format!(
                "GeoTIFF '{}' is truncated ({file_len} bytes)",
                path.display()
            )));
        }
        let mut file = File::open(path)
            .map_err(|e| BurstL2Error::io(format!("open GeoTIFF '{}'", path.display()), e))?;
        let mut hdr = [0u8; 16];
        file.read_exact(&mut hdr)
            .map_err(|e| BurstL2Error::io("read GeoTIFF header", e))?;
        if &hdr[0..2] != b"II" {
            return Err(BurstL2Error::TiffEncode(
                "only little-endian ('II') TIFF/BigTIFF files are supported".to_string(),
            ));
        }
        let version = u16::from_le_bytes([hdr[2], hdr[3]]);
        let (is_bigtiff, ifd_offset) = match version {
            42 => (
                false,
                u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]) as u64,
            ),
            43 => {
                let off_size = u16::from_le_bytes([hdr[4], hdr[5]]);
                let zero = u16::from_le_bytes([hdr[6], hdr[7]]);
                if off_size != 8 || zero != 0 {
                    return Err(BurstL2Error::TiffEncode(format!(
                        "invalid BigTIFF header offset_size={off_size}, reserved={zero}"
                    )));
                }
                let off = u64::from_le_bytes([
                    hdr[8], hdr[9], hdr[10], hdr[11], hdr[12], hdr[13], hdr[14], hdr[15],
                ]);
                (true, off)
            }
            other => {
                return Err(BurstL2Error::TiffEncode(format!(
                    "unsupported TIFF version {other}"
                )));
            }
        };

        if ifd_offset >= file_len {
            return Err(BurstL2Error::TiffEncode(
                "IFD offset points past end of file".to_string(),
            ));
        }
        file.seek(SeekFrom::Start(ifd_offset))
            .map_err(|e| BurstL2Error::io("seek IFD", e))?;

        let (num_entries, entry_size): (usize, usize) = if is_bigtiff {
            let mut b = [0u8; 8];
            file.read_exact(&mut b)
                .map_err(|e| BurstL2Error::io("read BigTIFF IFD count", e))?;
            let n = u64::from_le_bytes(b);
            if n == 0 || n > 4096 {
                return Err(BurstL2Error::TiffEncode(format!(
                    "implausible BigTIFF IFD entry count {n}"
                )));
            }
            (n as usize, 20)
        } else {
            let mut b = [0u8; 2];
            file.read_exact(&mut b)
                .map_err(|e| BurstL2Error::io("read TIFF IFD count", e))?;
            let n = u16::from_le_bytes(b);
            if n == 0 || n > 4096 {
                return Err(BurstL2Error::TiffEncode(format!(
                    "implausible Classic TIFF IFD entry count {n}"
                )));
            }
            (n as usize, 12)
        };

        let table_bytes = num_entries
            .checked_mul(entry_size)
            .ok_or_else(|| BurstL2Error::ArithmeticOverflow("IFD bytes".to_string()))?;
        let header_prefix = if is_bigtiff { 8u64 } else { 2u64 };
        let ifd_end = ifd_offset
            .checked_add(header_prefix)
            .and_then(|v| v.checked_add(table_bytes as u64))
            .ok_or_else(|| BurstL2Error::ArithmeticOverflow("IFD end".to_string()))?;
        if ifd_end > file_len {
            return Err(BurstL2Error::TiffEncode(
                "IFD table extends past end of file".to_string(),
            ));
        }
        let mut raw_ifd = vec![0u8; table_bytes];
        file.read_exact(&mut raw_ifd)
            .map_err(|e| BurstL2Error::io("read IFD entries", e))?;

        let mut width: Option<usize> = None;
        let mut height: Option<usize> = None;
        let mut bits: Option<u16> = None;
        let mut compression: Option<u16> = None;
        let mut spp: Option<u16> = None;
        let mut rps: Option<usize> = None;
        let mut sample_fmt: Option<u16> = None;
        let mut strip_off_tag: Option<(u16, u64, [u8; 8])> = None;
        let mut strip_cnt_tag: Option<(u16, u64, [u8; 8])> = None;

        for i in 0..num_entries {
            let e = &raw_ifd[i * entry_size..(i + 1) * entry_size];
            let tag = u16::from_le_bytes([e[0], e[1]]);
            let ftype = u16::from_le_bytes([e[2], e[3]]);
            let (count, val8) = if is_bigtiff {
                let c = u64::from_le_bytes([e[4], e[5], e[6], e[7], e[8], e[9], e[10], e[11]]);
                let v = [e[12], e[13], e[14], e[15], e[16], e[17], e[18], e[19]];
                (c, v)
            } else {
                let c = u32::from_le_bytes([e[4], e[5], e[6], e[7]]) as u64;
                let v = [e[8], e[9], e[10], e[11], 0, 0, 0, 0];
                (c, v)
            };
            let inline_u64 = || -> Result<u64, BurstL2Error> {
                match ftype {
                    3 => Ok(u16::from_le_bytes([val8[0], val8[1]]) as u64),
                    4 => Ok(u32::from_le_bytes([val8[0], val8[1], val8[2], val8[3]]) as u64),
                    16 if is_bigtiff => Ok(u64::from_le_bytes(val8)),
                    _ => Err(BurstL2Error::TiffEncode(format!(
                        "unsupported scalar tag {tag} field type {ftype}"
                    ))),
                }
            };
            match tag {
                256 => width = Some(inline_u64()? as usize),
                257 => height = Some(inline_u64()? as usize),
                258 => bits = Some(inline_u64()? as u16),
                259 => compression = Some(inline_u64()? as u16),
                273 => strip_off_tag = Some((ftype, count, val8)),
                277 => spp = Some(inline_u64()? as u16),
                278 => rps = Some(inline_u64()? as usize),
                279 => strip_cnt_tag = Some((ftype, count, val8)),
                339 => sample_fmt = Some(inline_u64()? as u16),
                _ => {}
            }
        }

        let width = width
            .filter(|&w| w > 0)
            .ok_or_else(|| BurstL2Error::TiffEncode("missing or zero ImageWidth".to_string()))?;
        let height = height
            .filter(|&h| h > 0)
            .ok_or_else(|| BurstL2Error::TiffEncode("missing or zero ImageLength".to_string()))?;
        if compression.unwrap_or(1) != 1 {
            return Err(BurstL2Error::TiffEncode(format!(
                "unsupported TIFF compression {:?}; expected uncompressed (1)",
                compression
            )));
        }
        if spp.unwrap_or(1) != 1 {
            return Err(BurstL2Error::TiffEncode(format!(
                "unsupported SamplesPerPixel {:?}; expected 1",
                spp
            )));
        }
        let sample_type = match (bits, sample_fmt.unwrap_or(1)) {
            (Some(32), 3) => TiffSampleType::Float32,
            (Some(8), 1) => TiffSampleType::UInt8,
            (b, f) => {
                return Err(BurstL2Error::TiffEncode(format!(
                    "unsupported sample layout bits={b:?}, sample_format={f}"
                )));
            }
        };
        let rows_per_strip = rps.unwrap_or(height).clamp(1, height);
        let expected_strips = height.div_ceil(rows_per_strip);

        let read_u64_array = |file: &mut File,
                              spec: Option<(u16, u64, [u8; 8])>,
                              label: &str|
         -> Result<Vec<u64>, BurstL2Error> {
            let (ftype, count, val8) =
                spec.ok_or_else(|| BurstL2Error::TiffEncode(format!("missing {label} tag")))?;
            if count as usize != expected_strips {
                return Err(BurstL2Error::TiffEncode(format!(
                    "{label} count {count} does not match expected strip count {expected_strips}"
                )));
            }
            let elem_size: u64 = match ftype {
                3 => 2,
                4 => 4,
                16 if is_bigtiff => 8,
                _ => {
                    return Err(BurstL2Error::TiffEncode(format!(
                        "unsupported {label} field type {ftype}"
                    )));
                }
            };
            let inline_cap: u64 = if is_bigtiff { 8 } else { 4 };
            let total_bytes = count
                .checked_mul(elem_size)
                .ok_or_else(|| BurstL2Error::ArithmeticOverflow(label.to_string()))?;
            let raw = if total_bytes <= inline_cap {
                val8[..total_bytes as usize].to_vec()
            } else {
                let off = if is_bigtiff {
                    u64::from_le_bytes(val8)
                } else {
                    u32::from_le_bytes([val8[0], val8[1], val8[2], val8[3]]) as u64
                };
                let end = off
                    .checked_add(total_bytes)
                    .ok_or_else(|| BurstL2Error::ArithmeticOverflow(label.to_string()))?;
                if end > file_len {
                    return Err(BurstL2Error::TiffEncode(format!(
                        "{label} array [{off}..{end}) extends past file size {file_len}"
                    )));
                }
                let mut buf = vec![0u8; total_bytes as usize];
                file.seek(SeekFrom::Start(off))
                    .map_err(|e| BurstL2Error::io(format!("seek {label}"), e))?;
                file.read_exact(&mut buf)
                    .map_err(|e| BurstL2Error::io(format!("read {label}"), e))?;
                buf
            };
            let mut out = Vec::with_capacity(expected_strips);
            for chunk in raw.chunks_exact(elem_size as usize) {
                let v = match elem_size {
                    2 => u16::from_le_bytes([chunk[0], chunk[1]]) as u64,
                    4 => u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) as u64,
                    8 => u64::from_le_bytes([
                        chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6],
                        chunk[7],
                    ]),
                    _ => unreachable!(),
                };
                out.push(v);
            }
            Ok(out)
        };

        let strip_offsets = read_u64_array(&mut file, strip_off_tag, "StripOffsets")?;
        let strip_counts = read_u64_array(&mut file, strip_cnt_tag, "StripByteCounts")?;
        let bytes_per_row = (width as u64)
            .checked_mul(sample_type.bytes_per_sample() as u64)
            .ok_or_else(|| BurstL2Error::ArithmeticOverflow("row bytes".to_string()))?;
        for (s, (&off, &cnt)) in strip_offsets.iter().zip(strip_counts.iter()).enumerate() {
            let strip_h = rows_per_strip.min(height - s * rows_per_strip) as u64;
            let need = strip_h
                .checked_mul(bytes_per_row)
                .ok_or_else(|| BurstL2Error::ArithmeticOverflow("strip bytes".to_string()))?;
            if cnt < need {
                return Err(BurstL2Error::TiffEncode(format!(
                    "strip {s} byte count {cnt} is smaller than expected {need}"
                )));
            }
            let end = off
                .checked_add(cnt)
                .ok_or_else(|| BurstL2Error::ArithmeticOverflow("strip end".to_string()))?;
            if end > file_len {
                return Err(BurstL2Error::TiffEncode(format!(
                    "strip {s} range [{off}..{end}) extends past file size {file_len}"
                )));
            }
        }

        let row_bytes_usize = usize::try_from(bytes_per_row)
            .map_err(|_| BurstL2Error::ArithmeticOverflow("row bytes usize".to_string()))?;
        Ok(Self {
            file,
            width,
            height,
            rows_per_strip,
            sample_type,
            is_bigtiff,
            strip_offsets,
            strip_counts,
            row_scratch: vec![0u8; row_bytes_usize],
        })
    }

    #[inline]
    pub fn width(&self) -> usize {
        self.width
    }

    #[inline]
    pub fn height(&self) -> usize {
        self.height
    }

    #[inline]
    pub fn is_bigtiff(&self) -> bool {
        self.is_bigtiff
    }

    #[inline]
    pub fn sample_type(&self) -> TiffSampleType {
        self.sample_type
    }

    fn validate_window(
        &self,
        row_start: usize,
        row_end: usize,
        col_start: usize,
        col_end: usize,
    ) -> Result<(usize, usize), BurstL2Error> {
        if row_start > row_end
            || col_start > col_end
            || row_end > self.height
            || col_end > self.width
        {
            return Err(BurstL2Error::InvalidRequest(format!(
                "GeoTIFF window rows [{row_start}..{row_end}), cols [{col_start}..{col_end}) out of bounds {}x{}",
                self.height, self.width
            )));
        }
        Ok((row_end - row_start, col_end - col_start))
    }

    fn seek_row_offset(&self, row: usize, col_start: usize) -> Result<u64, BurstL2Error> {
        let strip_idx = row / self.rows_per_strip;
        let row_in_strip = (row % self.rows_per_strip) as u64;
        let bps = self.sample_type.bytes_per_sample() as u64;
        let row_bytes = (self.width as u64)
            .checked_mul(bps)
            .ok_or_else(|| BurstL2Error::ArithmeticOverflow("row bytes".to_string()))?;
        let col_off = (col_start as u64)
            .checked_mul(bps)
            .ok_or_else(|| BurstL2Error::ArithmeticOverflow("col offset".to_string()))?;
        let strip_off = self.strip_offsets[strip_idx];
        let strip_cnt = self.strip_counts[strip_idx];
        let rel = row_in_strip
            .checked_mul(row_bytes)
            .and_then(|v| v.checked_add(col_off))
            .ok_or_else(|| BurstL2Error::ArithmeticOverflow("strip rel offset".to_string()))?;
        if rel > strip_cnt {
            return Err(BurstL2Error::TiffEncode(
                "row offset exceeds strip byte count".to_string(),
            ));
        }
        strip_off
            .checked_add(rel)
            .ok_or_else(|| BurstL2Error::ArithmeticOverflow("file offset".to_string()))
    }

    /// Reads Float32 window `[row_start..row_end) x [col_start..col_end)` directly via seek.
    pub fn read_f32_window(
        &mut self,
        row_start: usize,
        row_end: usize,
        col_start: usize,
        col_end: usize,
    ) -> Result<Vec<f32>, BurstL2Error> {
        if self.sample_type != TiffSampleType::Float32 {
            return Err(BurstL2Error::TiffEncode(
                "read_f32_window called on non-Float32 GeoTIFF".to_string(),
            ));
        }
        let (wh_rows, wh_cols) = self.validate_window(row_start, row_end, col_start, col_end)?;
        let total = wh_rows
            .checked_mul(wh_cols)
            .ok_or_else(|| BurstL2Error::ArithmeticOverflow("window pixels".to_string()))?;
        let mut out = Vec::with_capacity(total);
        if total == 0 {
            return Ok(out);
        }
        let read_bytes = wh_cols
            .checked_mul(4)
            .ok_or_else(|| BurstL2Error::ArithmeticOverflow("window row bytes".to_string()))?;
        for r in row_start..row_end {
            let off = self.seek_row_offset(r, col_start)?;
            self.file
                .seek(SeekFrom::Start(off))
                .map_err(|e| BurstL2Error::io("seek GeoTIFF f32 row", e))?;
            let buf = &mut self.row_scratch[..read_bytes];
            self.file
                .read_exact(buf)
                .map_err(|e| BurstL2Error::io("read GeoTIFF f32 row", e))?;
            for &chunk in buf.as_chunks::<4>().0 {
                out.push(f32::from_le_bytes(chunk));
            }
        }
        Ok(out)
    }

    /// Reads UInt8 window `[row_start..row_end) x [col_start..col_end)` directly via seek.
    pub fn read_u8_window(
        &mut self,
        row_start: usize,
        row_end: usize,
        col_start: usize,
        col_end: usize,
    ) -> Result<Vec<u8>, BurstL2Error> {
        if self.sample_type != TiffSampleType::UInt8 {
            return Err(BurstL2Error::TiffEncode(
                "read_u8_window called on non-UInt8 GeoTIFF".to_string(),
            ));
        }
        let (wh_rows, wh_cols) = self.validate_window(row_start, row_end, col_start, col_end)?;
        let total = wh_rows
            .checked_mul(wh_cols)
            .ok_or_else(|| BurstL2Error::ArithmeticOverflow("window pixels".to_string()))?;
        let mut out = vec![0u8; total];
        if total == 0 {
            return Ok(out);
        }
        for (i, r) in (row_start..row_end).enumerate() {
            let off = self.seek_row_offset(r, col_start)?;
            self.file
                .seek(SeekFrom::Start(off))
                .map_err(|e| BurstL2Error::io("seek GeoTIFF u8 row", e))?;
            let dst = &mut out[i * wh_cols..(i + 1) * wh_cols];
            self.file
                .read_exact(dst)
                .map_err(|e| BurstL2Error::io("read GeoTIFF u8 row", e))?;
        }
        Ok(out)
    }
}

/// Exact Ground Control Point mapping a radar-grid `(pixel, line)` coordinate to WGS84 `(lon, lat, height_m)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GeoGcp {
    pub pixel: f64,
    pub line: f64,
    pub lon_deg: f64,
    pub lat_deg: f64,
    pub height_m: f64,
}

/// Classic GeoTIFF Float32 single-band writer for un-geocoded radar-grid products.
///
/// When `gcps` is `Some(points)` with non-empty GCPs, emits exact multi-point
/// `ModelTiepointTag` (33922) + WGS84 `GeoKeyDirectoryTag` (34735) + `GeoAsciiParamsTag` (34737)
/// with NO north-up axis-aligned `ModelPixelScaleTag` (avoiding Ascending/Descending flip).
/// When `gcps` is `None` or empty, writes a pure radar-grid Float32 TIFF with `GDAL_NODATA=NaN`.
pub fn write_float32_geotiff(
    path: &Path,
    width: usize,
    height: usize,
    data: &[f32],
    gcps: Option<&[GeoGcp]>,
) -> Result<(), BurstL2Error> {
    if width == 0 || height == 0 {
        return Err(BurstL2Error::TiffEncode(
            "GeoTIFF dimensions must be non-zero".to_string(),
        ));
    }
    let expected = width
        .checked_mul(height)
        .ok_or_else(|| BurstL2Error::ArithmeticOverflow("GeoTIFF pixel count".to_string()))?;
    if data.len() != expected {
        return Err(BurstL2Error::TiffEncode(format!(
            "pixel buffer length {} does not match {width}x{height}",
            data.len()
        )));
    }

    let width_u32 = u32::try_from(width)
        .map_err(|_| BurstL2Error::TiffEncode("width exceeds u32".to_string()))?;
    let height_u32 = u32::try_from(height)
        .map_err(|_| BurstL2Error::TiffEncode("height exceeds u32".to_string()))?;
    let rows_per_strip = 16usize.min(height);
    let strip_count = height.div_ceil(rows_per_strip);
    let bytes_per_row = width
        .checked_mul(4)
        .ok_or_else(|| BurstL2Error::ArithmeticOverflow("GeoTIFF row bytes".to_string()))?;
    let total_pixel_bytes = height
        .checked_mul(bytes_per_row)
        .ok_or_else(|| BurstL2Error::ArithmeticOverflow("GeoTIFF pixel bytes".to_string()))?;

    let nodata_ascii = b"NaN\0";
    let geo_ascii = b"WGS 84|\0";
    let geo_keys: [u16; 20] = [
        1, 1, 0, 4, // header: version 1.1.0, 4 keys
        1024, 0, 1, 2, // GTModelTypeGeoKey = Geographic
        1025, 0, 1, 1, // GTRasterTypeGeoKey = PixelIsArea
        2048, 0, 1, 4326, // GeographicTypeGeoKey = WGS 84
        2049, 34737, 7, 0, // GeogCitationGeoKey -> "WGS 84|"
    ];

    let active_gcps = gcps.filter(|pts| !pts.is_empty());
    let has_geo = active_gcps.is_some();
    // 10 base tags + GDAL_NODATA (42113) = 11; with GCPs add 33922, 34735, 34737 = 14.
    let num_entries: u16 = if has_geo { 14 } else { 11 };

    let ifd_offset: u64 = 8;
    let ifd_size: u64 = 2 + (num_entries as u64) * 12 + 4;
    let mut cursor = ifd_offset + ifd_size;

    let strip_offsets_pos = cursor;
    let strip_offsets_inline = strip_count == 1;
    if !strip_offsets_inline {
        cursor += (strip_count as u64) * 4;
    }

    let strip_counts_pos = cursor;
    let strip_counts_inline = strip_count == 1;
    if !strip_counts_inline {
        cursor += (strip_count as u64) * 4;
    }

    let tiepoint_pos = cursor;
    let mut geokeys_pos = cursor;
    let mut geo_ascii_pos = cursor;
    if let Some(pts) = active_gcps {
        cursor += (pts.len() as u64) * 6 * 8;
        geokeys_pos = cursor;
        cursor += (geo_keys.len() as u64) * 2;
        geo_ascii_pos = cursor;
        cursor += geo_ascii.len() as u64;
    }

    // Align pixel payload to 4-byte boundary.
    let pad = (4 - (cursor % 4)) % 4;
    cursor += pad;
    let pixel_data_start = cursor;

    let total_file_bytes = pixel_data_start
        .checked_add(total_pixel_bytes as u64)
        .ok_or_else(|| BurstL2Error::ArithmeticOverflow("GeoTIFF file bytes".to_string()))?;
    if total_file_bytes > u32::MAX as u64 {
        return Err(BurstL2Error::TiffEncode(
            "Float32 Classic GeoTIFF exceeds 4 GiB limit".to_string(),
        ));
    }

    let mut strip_offsets = Vec::with_capacity(strip_count);
    let mut strip_counts = Vec::with_capacity(strip_count);
    let mut cur_off = pixel_data_start;
    for s in 0..strip_count {
        let r0 = s * rows_per_strip;
        let h = rows_per_strip.min(height - r0);
        let bc = (h * bytes_per_row) as u32;
        strip_offsets.push(cur_off as u32);
        strip_counts.push(bc);
        cur_off += bc as u64;
    }

    let file = File::create(path)
        .map_err(|e| BurstL2Error::io(format!("create GeoTIFF '{}'", path.display()), e))?;
    let mut w = BufWriter::new(file);

    w.write_all(b"II")
        .map_err(|e| BurstL2Error::io("write TIFF magic", e))?;
    w.write_all(&42u16.to_le_bytes())
        .map_err(|e| BurstL2Error::io("write TIFF version", e))?;
    w.write_all(&(ifd_offset as u32).to_le_bytes())
        .map_err(|e| BurstL2Error::io("write IFD offset", e))?;
    w.write_all(&num_entries.to_le_bytes())
        .map_err(|e| BurstL2Error::io("write IFD count", e))?;

    let write_entry = |w: &mut BufWriter<File>,
                       tag: u16,
                       field_type: u16,
                       count: u32,
                       val_bytes: [u8; 4]|
     -> Result<(), BurstL2Error> {
        w.write_all(&tag.to_le_bytes())
            .map_err(|e| BurstL2Error::io("write IFD tag", e))?;
        w.write_all(&field_type.to_le_bytes())
            .map_err(|e| BurstL2Error::io("write IFD type", e))?;
        w.write_all(&count.to_le_bytes())
            .map_err(|e| BurstL2Error::io("write IFD count", e))?;
        w.write_all(&val_bytes)
            .map_err(|e| BurstL2Error::io("write IFD value", e))?;
        Ok(())
    };

    // Entries strictly sorted by ascending tag ID.
    write_entry(&mut w, 256, 4, 1, width_u32.to_le_bytes())?;
    write_entry(&mut w, 257, 4, 1, height_u32.to_le_bytes())?;
    write_entry(&mut w, 258, 3, 1, [32, 0, 0, 0])?;
    write_entry(&mut w, 259, 3, 1, [1, 0, 0, 0])?;
    write_entry(&mut w, 262, 3, 1, [1, 0, 0, 0])?;
    if strip_offsets_inline {
        write_entry(&mut w, 273, 4, 1, strip_offsets[0].to_le_bytes())?;
    } else {
        write_entry(
            &mut w,
            273,
            4,
            strip_count as u32,
            (strip_offsets_pos as u32).to_le_bytes(),
        )?;
    }
    write_entry(&mut w, 277, 3, 1, [1, 0, 0, 0])?;
    write_entry(&mut w, 278, 4, 1, (rows_per_strip as u32).to_le_bytes())?;
    if strip_counts_inline {
        write_entry(&mut w, 279, 4, 1, strip_counts[0].to_le_bytes())?;
    } else {
        write_entry(
            &mut w,
            279,
            4,
            strip_count as u32,
            (strip_counts_pos as u32).to_le_bytes(),
        )?;
    }
    write_entry(&mut w, 339, 3, 1, [3, 0, 0, 0])?; // SampleFormat = IEEEFP

    if let Some(pts) = active_gcps {
        let tie_count = u32::try_from(pts.len() * 6)
            .map_err(|_| BurstL2Error::ArithmeticOverflow("GCP tiepoint count".to_string()))?;
        write_entry(
            &mut w,
            33_922,
            12,
            tie_count,
            (tiepoint_pos as u32).to_le_bytes(),
        )?;
        write_entry(
            &mut w,
            34_735,
            3,
            geo_keys.len() as u32,
            (geokeys_pos as u32).to_le_bytes(),
        )?;
        write_entry(
            &mut w,
            34_737,
            2,
            geo_ascii.len() as u32,
            (geo_ascii_pos as u32).to_le_bytes(),
        )?;
    }
    write_entry(&mut w, 42_113, 2, nodata_ascii.len() as u32, *nodata_ascii)?;
    w.write_all(&0u32.to_le_bytes())
        .map_err(|e| BurstL2Error::io("write next IFD offset", e))?;

    if !strip_offsets_inline {
        for off in &strip_offsets {
            w.write_all(&off.to_le_bytes())
                .map_err(|e| BurstL2Error::io("write strip offset", e))?;
        }
    }
    if !strip_counts_inline {
        for bc in &strip_counts {
            w.write_all(&bc.to_le_bytes())
                .map_err(|e| BurstL2Error::io("write strip byte count", e))?;
        }
    }

    if let Some(pts) = active_gcps {
        for gcp in pts {
            for v in [
                gcp.pixel,
                gcp.line,
                0.0,
                gcp.lon_deg,
                gcp.lat_deg,
                gcp.height_m,
            ] {
                w.write_all(&v.to_le_bytes())
                    .map_err(|e| BurstL2Error::io("write GCP tiepoint", e))?;
            }
        }
        for k in &geo_keys {
            w.write_all(&k.to_le_bytes())
                .map_err(|e| BurstL2Error::io("write geo key", e))?;
        }
        w.write_all(geo_ascii)
            .map_err(|e| BurstL2Error::io("write geo ascii", e))?;
    }

    for _ in 0..pad {
        w.write_all(&[0u8])
            .map_err(|e| BurstL2Error::io("write padding", e))?;
    }

    let mut row_bytes = Vec::with_capacity(bytes_per_row);
    for row in data.chunks_exact(width) {
        row_bytes.clear();
        for &val in row {
            row_bytes.extend_from_slice(&val.to_le_bytes());
        }
        w.write_all(&row_bytes)
            .map_err(|e| BurstL2Error::io("write pixel row", e))?;
    }
    w.flush()
        .map_err(|e| BurstL2Error::io("flush GeoTIFF", e))?;
    w.get_ref()
        .sync_all()
        .map_err(|e| BurstL2Error::io("sync GeoTIFF", e))?;
    Ok(())
}

/// Classic North-up EPSG:4326 WGS84 Float32 GeoTIFF writer (`PixelIsArea`).
///
/// Emits tags strictly sorted by ascending ID including `ModelPixelScaleTag` (33550),
/// `ModelTiepointTag` (33922), WGS84 `GeoKeyDirectoryTag` (34735), `GeoAsciiParamsTag` (34737),
/// and `GDAL_NODATA` (`"NaN\0"`).
#[allow(clippy::too_many_arguments)]
pub fn write_wgs84_float32_geotiff(
    path: &Path,
    width: usize,
    height: usize,
    data: &[f32],
    west_deg: f64,
    north_deg: f64,
    pixel_scale_x_deg: f64,
    pixel_scale_y_deg: f64,
) -> Result<(), BurstL2Error> {
    let geo_keys: [u16; 20] = [
        1, 1, 0, 4, 1024, 0, 1, 2, 1025, 0, 1, 1, 2048, 0, 1, 4326, 2049, 34_737, 7, 0,
    ];
    write_north_up_geotiff(
        path,
        width,
        height,
        west_deg,
        north_deg,
        pixel_scale_x_deg,
        pixel_scale_y_deg,
        &geo_keys,
        b"WGS 84|\0",
        SampleBuf::Float32(data),
    )
}

/// Classic North-up EPSG:4326 UInt8 GeoTIFF writer (`PixelIsArea`, `GDAL_NODATA=0`).
///
/// Used for MintPy-compatible `*_conncomp_clip.tif` connected-component masks where
/// `0` denotes invalid/masked pixels, `1` denotes the primary component, and `2..=255`
/// denote secondary components.
#[allow(clippy::too_many_arguments)]
pub fn write_wgs84_u8_geotiff(
    path: &Path,
    width: usize,
    height: usize,
    data: &[u8],
    west_deg: f64,
    north_deg: f64,
    pixel_scale_x_deg: f64,
    pixel_scale_y_deg: f64,
) -> Result<(), BurstL2Error> {
    let geo_keys: [u16; 20] = [
        1, 1, 0, 4, 1024, 0, 1, 2, 1025, 0, 1, 1, 2048, 0, 1, 4326, 2049, 34_737, 7, 0,
    ];
    write_north_up_geotiff(
        path,
        width,
        height,
        west_deg,
        north_deg,
        pixel_scale_x_deg,
        pixel_scale_y_deg,
        &geo_keys,
        b"WGS 84|\0",
        SampleBuf::UInt8(data),
    )
}

/// Returns `true` if `epsg` is a WGS84 UTM projected CRS (`32601..=32660` or `32701..=32760`).
#[inline]
pub fn is_valid_utm_epsg(epsg: u32) -> bool {
    (32_601..=32_660).contains(&epsg) || (32_701..=32_760).contains(&epsg)
}

fn utm_geokeys_and_citation(epsg: u32) -> Result<([u16; 24], Vec<u8>), BurstL2Error> {
    let geo_ascii = if (32_601..=32_660).contains(&epsg) {
        format!("WGS 84 / UTM zone {}N|\0", epsg - 32_600).into_bytes()
    } else if (32_701..=32_760).contains(&epsg) {
        format!("WGS 84 / UTM zone {}S|\0", epsg - 32_700).into_bytes()
    } else {
        return Err(BurstL2Error::TiffEncode(format!(
            "unsupported projected UTM EPSG {epsg}; expected 32601..=32660 or 32701..=32760"
        )));
    };
    let epsg_u16 = u16::try_from(epsg)
        .map_err(|_| BurstL2Error::TiffEncode(format!("EPSG {epsg} exceeds u16")))?;
    let citation_chars = (geo_ascii.len() - 1) as u16;
    let geo_keys: [u16; 24] = [
        1,
        1,
        0,
        5, // version 1.1.0, 5 keys (strictly ascending key IDs)
        1024,
        0,
        1,
        1, // GTModelTypeGeoKey = ModelTypeProjected
        1025,
        0,
        1,
        1, // GTRasterTypeGeoKey = RasterPixelIsArea
        3072,
        0,
        1,
        epsg_u16, // ProjectedCSTypeGeoKey = UTM EPSG
        3073,
        34_737,
        citation_chars,
        0, // PCSCitationGeoKey -> GeoAsciiParamsTag
        3076,
        0,
        1,
        9001, // ProjLinearUnitsGeoKey = Linear_Meter
    ];
    Ok((geo_keys, geo_ascii))
}

/// North-up WGS84 UTM projected Float32 GeoTIFF writer (`PixelIsArea`, `GDAL_NODATA=NaN`).
/// Automatically upgrades to BigTIFF (v43, 64-bit offsets) above `3.5 GiB`.
#[allow(clippy::too_many_arguments)]
pub fn write_projected_float32_geotiff(
    path: &Path,
    width: usize,
    height: usize,
    data: &[f32],
    epsg: u32,
    origin_x_m: f64,
    origin_y_m: f64,
    pixel_scale_x_m: f64,
    pixel_scale_y_m: f64,
) -> Result<(), BurstL2Error> {
    let expected = width
        .checked_mul(height)
        .ok_or_else(|| BurstL2Error::ArithmeticOverflow("GeoTIFF pixel count".to_string()))?;
    if data.len() != expected {
        return Err(BurstL2Error::TiffEncode(format!(
            "pixel buffer length {} does not match {width}x{height}",
            data.len()
        )));
    }
    let est_bytes = (expected as u64).saturating_mul(4);
    if est_bytes > BIGTIFF_AUTO_THRESHOLD_BYTES {
        let mut writer = StreamingProjectedGeoTiffWriter::create_float32(
            path,
            width,
            height,
            epsg,
            origin_x_m,
            origin_y_m,
            pixel_scale_x_m,
            pixel_scale_y_m,
            StreamingTiffOptions::default(),
        )?;
        writer.write_f32_rows(data)?;
        let _ = writer.finish()?;
        return Ok(());
    }
    let (geo_keys, geo_ascii) = utm_geokeys_and_citation(epsg)?;
    write_north_up_geotiff(
        path,
        width,
        height,
        origin_x_m,
        origin_y_m,
        pixel_scale_x_m,
        pixel_scale_y_m,
        &geo_keys,
        &geo_ascii,
        SampleBuf::Float32(data),
    )
}

/// North-up WGS84 UTM projected UInt8 GeoTIFF writer (`PixelIsArea`, `GDAL_NODATA=0`).
/// Automatically upgrades to BigTIFF (v43, 64-bit offsets) above `3.5 GiB`.
#[allow(clippy::too_many_arguments)]
pub fn write_projected_u8_geotiff(
    path: &Path,
    width: usize,
    height: usize,
    data: &[u8],
    epsg: u32,
    origin_x_m: f64,
    origin_y_m: f64,
    pixel_scale_x_m: f64,
    pixel_scale_y_m: f64,
) -> Result<(), BurstL2Error> {
    let expected = width
        .checked_mul(height)
        .ok_or_else(|| BurstL2Error::ArithmeticOverflow("GeoTIFF pixel count".to_string()))?;
    if data.len() != expected {
        return Err(BurstL2Error::TiffEncode(format!(
            "pixel buffer length {} does not match {width}x{height}",
            data.len()
        )));
    }
    if (expected as u64) > BIGTIFF_AUTO_THRESHOLD_BYTES {
        let mut writer = StreamingProjectedGeoTiffWriter::create_u8(
            path,
            width,
            height,
            epsg,
            origin_x_m,
            origin_y_m,
            pixel_scale_x_m,
            pixel_scale_y_m,
            StreamingTiffOptions::default(),
        )?;
        writer.write_u8_rows(data)?;
        let _ = writer.finish()?;
        return Ok(());
    }
    let (geo_keys, geo_ascii) = utm_geokeys_and_citation(epsg)?;
    write_north_up_geotiff(
        path,
        width,
        height,
        origin_x_m,
        origin_y_m,
        pixel_scale_x_m,
        pixel_scale_y_m,
        &geo_keys,
        &geo_ascii,
        SampleBuf::UInt8(data),
    )
}

enum SampleBuf<'a> {
    Float32(&'a [f32]),
    UInt8(&'a [u8]),
}

#[allow(clippy::too_many_arguments)]
fn write_north_up_geotiff(
    path: &Path,
    width: usize,
    height: usize,
    origin_x: f64,
    origin_y: f64,
    scale_x: f64,
    scale_y: f64,
    geo_keys: &[u16],
    geo_ascii: &[u8],
    samples: SampleBuf<'_>,
) -> Result<(), BurstL2Error> {
    if width == 0 || height == 0 {
        return Err(BurstL2Error::TiffEncode(
            "GeoTIFF dimensions must be non-zero".to_string(),
        ));
    }
    if !origin_x.is_finite()
        || !origin_y.is_finite()
        || !scale_x.is_finite()
        || !scale_y.is_finite()
        || scale_x <= 0.0
        || scale_y <= 0.0
    {
        return Err(BurstL2Error::TiffEncode(
            "GeoTIFF origin and pixel scales must be finite and positive".to_string(),
        ));
    }
    let expected = width
        .checked_mul(height)
        .ok_or_else(|| BurstL2Error::ArithmeticOverflow("GeoTIFF pixel count".to_string()))?;
    let (bits, fmt, bps, nodata_len, nodata_bytes, buf_len): (u8, u8, usize, u32, [u8; 4], usize) =
        match samples {
            SampleBuf::Float32(d) => (32, 3, 4, 4, *b"NaN\0", d.len()),
            SampleBuf::UInt8(d) => (8, 1, 1, 2, [b'0', 0, 0, 0], d.len()),
        };
    if buf_len != expected {
        return Err(BurstL2Error::TiffEncode(format!(
            "pixel buffer length {buf_len} does not match {width}x{height}"
        )));
    }

    let width_u32 = u32::try_from(width)
        .map_err(|_| BurstL2Error::TiffEncode("width exceeds u32".to_string()))?;
    let height_u32 = u32::try_from(height)
        .map_err(|_| BurstL2Error::TiffEncode("height exceeds u32".to_string()))?;
    let rows_per_strip = 16usize.min(height);
    let strip_count = height.div_ceil(rows_per_strip);
    let bytes_per_row = width
        .checked_mul(bps)
        .ok_or_else(|| BurstL2Error::ArithmeticOverflow("GeoTIFF row bytes".to_string()))?;
    let total_pixel_bytes = height
        .checked_mul(bytes_per_row)
        .ok_or_else(|| BurstL2Error::ArithmeticOverflow("GeoTIFF pixel bytes".to_string()))?;

    let num_entries: u16 = 15;
    let ifd_offset: u64 = 8;
    let mut cursor = ifd_offset + 2 + (num_entries as u64) * 12 + 4;
    let inline_strips = strip_count == 1;
    let strip_offsets_pos = cursor;
    if !inline_strips {
        cursor += (strip_count as u64) * 4;
    }
    let strip_counts_pos = cursor;
    if !inline_strips {
        cursor += (strip_count as u64) * 4;
    }
    let pixel_scale_pos = cursor;
    cursor += 24;
    let tiepoint_pos = cursor;
    cursor += 48;
    let geokeys_pos = cursor;
    cursor += (geo_keys.len() as u64) * 2;
    let geo_ascii_pos = cursor;
    cursor += geo_ascii.len() as u64;
    let pad = (4 - (cursor % 4)) % 4;
    cursor += pad;
    let pixel_data_start = cursor;

    let total_file_bytes = pixel_data_start
        .checked_add(total_pixel_bytes as u64)
        .ok_or_else(|| BurstL2Error::ArithmeticOverflow("GeoTIFF file bytes".to_string()))?;
    if total_file_bytes > u32::MAX as u64 {
        return Err(BurstL2Error::TiffEncode(
            "Classic GeoTIFF exceeds 4 GiB limit".to_string(),
        ));
    }

    let mut strip_offsets = Vec::with_capacity(strip_count);
    let mut strip_counts = Vec::with_capacity(strip_count);
    let mut cur_off = pixel_data_start;
    for s in 0..strip_count {
        let h = rows_per_strip.min(height - s * rows_per_strip);
        let bc = (h * bytes_per_row) as u32;
        strip_offsets.push(cur_off as u32);
        strip_counts.push(bc);
        cur_off += bc as u64;
    }

    let file = File::create(path)
        .map_err(|e| BurstL2Error::io(format!("create GeoTIFF '{}'", path.display()), e))?;
    let mut w = BufWriter::new(file);
    let write_all = |w: &mut BufWriter<File>, bytes: &[u8]| -> Result<(), BurstL2Error> {
        w.write_all(bytes)
            .map_err(|e| BurstL2Error::io("write GeoTIFF", e))
    };
    let write_entry = |w: &mut BufWriter<File>,
                       tag: u16,
                       ty: u16,
                       cnt: u32,
                       val: [u8; 4]|
     -> Result<(), BurstL2Error> {
        write_all(w, &tag.to_le_bytes())?;
        write_all(w, &ty.to_le_bytes())?;
        write_all(w, &cnt.to_le_bytes())?;
        write_all(w, &val)
    };

    write_all(&mut w, b"II")?;
    write_all(&mut w, &42u16.to_le_bytes())?;
    write_all(&mut w, &(ifd_offset as u32).to_le_bytes())?;
    write_all(&mut w, &num_entries.to_le_bytes())?;

    let off_val = if inline_strips {
        strip_offsets[0].to_le_bytes()
    } else {
        (strip_offsets_pos as u32).to_le_bytes()
    };
    let cnt_val = if inline_strips {
        strip_counts[0].to_le_bytes()
    } else {
        (strip_counts_pos as u32).to_le_bytes()
    };
    // Strict ascending tag ID order (15 entries).
    write_entry(&mut w, 256, 4, 1, width_u32.to_le_bytes())?;
    write_entry(&mut w, 257, 4, 1, height_u32.to_le_bytes())?;
    write_entry(&mut w, 258, 3, 1, [bits, 0, 0, 0])?;
    write_entry(&mut w, 259, 3, 1, [1, 0, 0, 0])?;
    write_entry(&mut w, 262, 3, 1, [1, 0, 0, 0])?;
    write_entry(&mut w, 273, 4, strip_count as u32, off_val)?;
    write_entry(&mut w, 277, 3, 1, [1, 0, 0, 0])?;
    write_entry(&mut w, 278, 4, 1, (rows_per_strip as u32).to_le_bytes())?;
    write_entry(&mut w, 279, 4, strip_count as u32, cnt_val)?;
    write_entry(&mut w, 339, 3, 1, [fmt, 0, 0, 0])?;
    write_entry(
        &mut w,
        33_550,
        12,
        3,
        (pixel_scale_pos as u32).to_le_bytes(),
    )?;
    write_entry(&mut w, 33_922, 12, 6, (tiepoint_pos as u32).to_le_bytes())?;
    write_entry(
        &mut w,
        34_735,
        3,
        geo_keys.len() as u32,
        (geokeys_pos as u32).to_le_bytes(),
    )?;
    write_entry(
        &mut w,
        34_737,
        2,
        geo_ascii.len() as u32,
        (geo_ascii_pos as u32).to_le_bytes(),
    )?;
    write_entry(&mut w, 42_113, 2, nodata_len, nodata_bytes)?;
    write_all(&mut w, &0u32.to_le_bytes())?;

    if !inline_strips {
        for off in &strip_offsets {
            write_all(&mut w, &off.to_le_bytes())?;
        }
        for bc in &strip_counts {
            write_all(&mut w, &bc.to_le_bytes())?;
        }
    }
    for v in [
        scale_x, scale_y, 0.0, 0.0, 0.0, 0.0, origin_x, origin_y, 0.0,
    ] {
        write_all(&mut w, &v.to_le_bytes())?;
    }
    for &k in geo_keys {
        write_all(&mut w, &k.to_le_bytes())?;
    }
    write_all(&mut w, geo_ascii)?;
    for _ in 0..pad {
        write_all(&mut w, &[0u8])?;
    }

    match samples {
        SampleBuf::Float32(data) => {
            let mut row_bytes = Vec::with_capacity(bytes_per_row);
            for row in data.chunks_exact(width) {
                row_bytes.clear();
                for &val in row {
                    row_bytes.extend_from_slice(&val.to_le_bytes());
                }
                write_all(&mut w, &row_bytes)?;
            }
        }
        SampleBuf::UInt8(data) => write_all(&mut w, data)?,
    }
    w.flush()
        .map_err(|e| BurstL2Error::io("flush GeoTIFF", e))?;
    w.get_ref()
        .sync_all()
        .map_err(|e| BurstL2Error::io("sync GeoTIFF", e))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn read_u16_le(buf: &[u8], off: usize) -> u16 {
        u16::from_le_bytes([buf[off], buf[off + 1]])
    }

    fn read_u32_le(buf: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
    }

    fn read_f64_le(buf: &[u8], off: usize) -> f64 {
        f64::from_le_bytes(buf[off..off + 8].try_into().unwrap())
    }

    fn read_f32_le(buf: &[u8], off: usize) -> f32 {
        f32::from_le_bytes(buf[off..off + 4].try_into().unwrap())
    }

    #[derive(Debug)]
    struct IfdEntry {
        field_type: u16,
        count: u32,
        val_or_off: u32,
        raw_val: [u8; 4],
    }

    fn parse_classic_tiff_ifd(buf: &[u8]) -> (Vec<u16>, BTreeMap<u16, IfdEntry>) {
        assert_eq!(&buf[0..2], b"II");
        assert_eq!(read_u16_le(buf, 2), 42);
        let ifd_off = read_u32_le(buf, 4) as usize;
        let num_entries = read_u16_le(buf, ifd_off) as usize;
        let mut tags = Vec::with_capacity(num_entries);
        let mut map = BTreeMap::new();
        for i in 0..num_entries {
            let base = ifd_off + 2 + i * 12;
            let tag = read_u16_le(buf, base);
            let field_type = read_u16_le(buf, base + 2);
            let count = read_u32_le(buf, base + 4);
            let raw_val = [buf[base + 8], buf[base + 9], buf[base + 10], buf[base + 11]];
            let val_or_off = u32::from_le_bytes(raw_val);
            tags.push(tag);
            map.insert(
                tag,
                IfdEntry {
                    field_type,
                    count,
                    val_or_off,
                    raw_val,
                },
            );
        }
        (tags, map)
    }

    #[test]
    fn projected_utm_geotiff_emits_valid_geokeys() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let tmp_dir = std::env::temp_dir().join(format!("eostage_utm_tiff_test_{nonce}"));
        fs::create_dir_all(&tmp_dir).unwrap();

        // 1. Float32 UTM Zone 45N (EPSG:32645), multi-strip height (20 rows > 16 rows/strip).
        let f32_path = tmp_dir.join("utm_f32.tif");
        let w = 6usize;
        let h = 20usize;
        let mut f32_data = vec![0.0f32; w * h];
        for (i, slot) in f32_data.iter_mut().enumerate() {
            *slot = if i == 3 {
                f32::NAN
            } else {
                (i as f32) * 0.25 - 5.0
            };
        }
        write_projected_float32_geotiff(
            &f32_path,
            w,
            h,
            &f32_data,
            32_645,
            512_340.0,
            3_456_780.0,
            20.0,
            20.0,
        )
        .unwrap();

        let bytes = fs::read(&f32_path).unwrap();
        let (tags, ifd) = parse_classic_tiff_ifd(&bytes);
        assert!(
            tags.windows(2).all(|pair| pair[0] < pair[1]),
            "IFD tags must be strictly ascending: {tags:?}"
        );
        assert_eq!(ifd[&256].val_or_off, w as u32);
        assert_eq!(ifd[&257].val_or_off, h as u32);
        assert_eq!(ifd[&258].raw_val[0], 32);
        assert_eq!(ifd[&339].raw_val[0], 3); // IEEEFP
        assert_eq!(&ifd[&42_113].raw_val[..4], b"NaN\0");

        let scale_off = ifd[&33_550].val_or_off as usize;
        assert_eq!(read_f64_le(&bytes, scale_off), 20.0);
        assert_eq!(read_f64_le(&bytes, scale_off + 8), 20.0);
        assert_eq!(read_f64_le(&bytes, scale_off + 16), 0.0);

        let tie_off = ifd[&33_922].val_or_off as usize;
        assert_eq!(read_f64_le(&bytes, tie_off + 24), 512_340.0);
        assert_eq!(read_f64_le(&bytes, tie_off + 32), 3_456_780.0);

        let gk_entry = &ifd[&34_735];
        assert_eq!(gk_entry.field_type, 3);
        let gk_off = gk_entry.val_or_off as usize;
        let gk_vals: Vec<u16> = (0..gk_entry.count as usize)
            .map(|k| read_u16_le(&bytes, gk_off + k * 2))
            .collect();
        assert_eq!(&gk_vals[0..4], &[1, 1, 0, 5]);
        let mut gmap = BTreeMap::new();
        for k in 0..5 {
            let base = 4 + k * 4;
            gmap.insert(
                gk_vals[base],
                (gk_vals[base + 1], gk_vals[base + 2], gk_vals[base + 3]),
            );
        }
        assert_eq!(gmap[&1024], (0, 1, 1)); // GTModelTypeGeoKey = Projected
        assert_eq!(gmap[&1025], (0, 1, 1)); // GTRasterTypeGeoKey = PixelIsArea
        assert_eq!(gmap[&3072], (0, 1, 32_645)); // ProjectedCSTypeGeoKey = 32645
        assert_eq!(gmap[&3076], (0, 1, 9001)); // ProjLinearUnitsGeoKey = Linear_Meter

        let ascii_entry = &ifd[&34_737];
        let ascii_off = ascii_entry.val_or_off as usize;
        let ascii_str =
            std::str::from_utf8(&bytes[ascii_off..ascii_off + ascii_entry.count as usize]).unwrap();
        assert_eq!(ascii_str, "WGS 84 / UTM zone 45N|\0");

        // Verify Float32 pixel payload across both strips.
        let strip_off_pos = ifd[&273].val_or_off as usize;
        let first_strip_off = read_u32_le(&bytes, strip_off_pos) as usize;
        assert!((read_f32_le(&bytes, first_strip_off) - (-5.0)).abs() < 1e-6);
        assert!(read_f32_le(&bytes, first_strip_off + 3 * 4).is_nan());
        let last_px_off = first_strip_off + (w * h - 1) * 4;
        assert!(
            (read_f32_le(&bytes, last_px_off) - (((w * h - 1) as f32) * 0.25 - 5.0)).abs() < 1e-6
        );

        // 2. UInt8 UTM Zone 18S (EPSG:32718), single-strip.
        let u8_path = tmp_dir.join("utm_u8.tif");
        let u8_data = vec![0u8, 1, 1, 2, 0, 1, 3, 1, 0, 0, 1, 2];
        write_projected_u8_geotiff(
            &u8_path,
            4,
            3,
            &u8_data,
            32_718,
            280_000.0,
            8_640_000.0,
            40.0,
            40.0,
        )
        .unwrap();

        let u8_bytes = fs::read(&u8_path).unwrap();
        let (u8_tags, u8_ifd) = parse_classic_tiff_ifd(&u8_bytes);
        assert!(u8_tags.windows(2).all(|pair| pair[0] < pair[1]));
        assert_eq!(u8_ifd[&258].raw_val[0], 8);
        assert_eq!(u8_ifd[&339].raw_val[0], 1); // UINT
        assert_eq!(u8_ifd[&42_113].count, 2);
        assert_eq!(&u8_ifd[&42_113].raw_val[..2], b"0\0");
        let u8_gk_off = u8_ifd[&34_735].val_or_off as usize;
        // ProjectedCSTypeGeoKey is key index 2 (offset 4 + 2*4 + 3 = 15 u16s)
        assert_eq!(read_u16_le(&u8_bytes, u8_gk_off + 15 * 2), 32_718);
        let u8_px_off = u8_ifd[&273].val_or_off as usize;
        assert_eq!(
            &u8_bytes[u8_px_off..u8_px_off + u8_data.len()],
            &u8_data[..]
        );

        // 3. Reject non-UTM EPSG (e.g. 4326).
        let bad = write_projected_float32_geotiff(
            &tmp_dir.join("bad.tif"),
            2,
            2,
            &[0.0; 4],
            4326,
            0.0,
            0.0,
            20.0,
            20.0,
        );
        assert!(bad.is_err());

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn streaming_bigtiff_forced_write_and_window_readback_and_gt_4gib_layout() {
        // 1. Verify >4 GiB full-frame NISAR layout (40,000 x 30,000 Float32 = 4.8 GiB)
        // automatically upgrades to BigTIFF (v43) with 64-bit strip offsets > u32::MAX.
        let huge = plan_projected_geotiff_layout(
            40_000,
            30_000,
            TiffSampleType::Float32,
            32_645,
            500_000.0,
            3_400_000.0,
            10.0,
            10.0,
            StreamingTiffOptions::default(),
        )
        .unwrap();
        assert!(
            huge.is_bigtiff,
            "4.8 GiB raster must auto-upgrade to BigTIFF"
        );
        assert!(huge.total_file_bytes > u32::MAX as u64);
        assert!(*huge.strip_offsets.last().unwrap() > u32::MAX as u64);

        // 2. Write a forced BigTIFF incrementally (row-by-row) and validate binary header,
        // IFD ascending tag order, version=43, offset_size=8, GeoKeys, and windowed readback.
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let tmp_dir = std::env::temp_dir().join(format!("eostage_bigtiff_test_{nonce}"));
        fs::create_dir_all(&tmp_dir).unwrap();

        let w = 24usize;
        let h = 19usize;
        let f32_path = tmp_dir.join("forced_bigtiff_f32.tif");
        let mut writer = StreamingProjectedGeoTiffWriter::create_float32(
            &f32_path,
            w,
            h,
            32_645,
            512_000.0,
            3_450_000.0,
            20.0,
            20.0,
            StreamingTiffOptions {
                rows_per_strip: 5,
                force_bigtiff: true,
            },
        )
        .unwrap();
        assert!(writer.is_bigtiff());
        let mut expected = vec![0.0f32; w * h];
        for r in 0..h {
            let mut row = vec![0.0f32; w];
            for c in 0..w {
                let val = if r == 7 && c == 11 {
                    f32::NAN
                } else {
                    (r as f32) * 10.0 + (c as f32) * 0.25
                };
                row[c] = val;
                expected[r * w + c] = val;
            }
            writer.write_f32_rows(&row).unwrap();
        }
        let summary = writer.finish().unwrap();
        assert!(summary.is_bigtiff);
        assert_eq!(summary.strip_count, 4);

        // Raw BigTIFF header & IFD structure check.
        let bytes = fs::read(&f32_path).unwrap();
        assert_eq!(&bytes[0..2], b"II");
        assert_eq!(read_u16_le(&bytes, 2), 43);
        assert_eq!(read_u16_le(&bytes, 4), 8);
        assert_eq!(read_u16_le(&bytes, 6), 0);
        let ifd_off = u64::from_le_bytes(bytes[8..16].try_into().unwrap()) as usize;
        let num_entries =
            u64::from_le_bytes(bytes[ifd_off..ifd_off + 8].try_into().unwrap()) as usize;
        assert_eq!(num_entries, 15);
        let mut tags = Vec::with_capacity(num_entries);
        for i in 0..num_entries {
            let base = ifd_off + 8 + i * 20;
            tags.push(read_u16_le(&bytes, base));
        }
        assert!(
            tags.windows(2).all(|p| p[0] < p[1]),
            "BigTIFF IFD tags must be strictly ascending: {tags:?}"
        );

        // Windowed readback across strip boundaries.
        let mut reader = ProjectedGeoTiffReader::open(&f32_path).unwrap();
        assert!(reader.is_bigtiff());
        assert_eq!((reader.width(), reader.height()), (w, h));
        let win = reader.read_f32_window(4, 14, 5, 19).unwrap();
        assert_eq!(win.len(), 10 * 14);
        for lr in 0..10 {
            for lc in 0..14 {
                let got = win[lr * 14 + lc];
                let exp = expected[(4 + lr) * w + (5 + lc)];
                if exp.is_nan() {
                    assert!(got.is_nan());
                } else {
                    assert_eq!(got.to_bits(), exp.to_bits());
                }
            }
        }

        // Negative structural check: truncated BigTIFF must fail closed.
        let trunc_path = tmp_dir.join("truncated_bigtiff.tif");
        fs::write(&trunc_path, &bytes[..bytes.len() - 64]).unwrap();
        assert!(ProjectedGeoTiffReader::open(&trunc_path).is_err());

        // Forced BigTIFF UInt8 write & readback.
        let u8_path = tmp_dir.join("forced_bigtiff_u8.tif");
        let mut u8_writer = StreamingProjectedGeoTiffWriter::create_u8(
            &u8_path,
            w,
            h,
            32_718,
            280_000.0,
            8_640_000.0,
            40.0,
            40.0,
            StreamingTiffOptions {
                rows_per_strip: 8,
                force_bigtiff: true,
            },
        )
        .unwrap();
        let u8_data: Vec<u8> = (0..(w * h)).map(|i| (i % 5) as u8).collect();
        u8_writer.write_u8_rows(&u8_data).unwrap();
        let u8_sum = u8_writer.finish().unwrap();
        assert!(u8_sum.is_bigtiff);
        let mut u8_reader = ProjectedGeoTiffReader::open(&u8_path).unwrap();
        assert_eq!(u8_reader.read_u8_window(0, h, 0, w).unwrap(), u8_data);

        let _ = fs::remove_dir_all(&tmp_dir);
    }
}
