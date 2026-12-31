//! Clean-room, pure-Rust, disk-streaming BigTIFF v43 (`0x002B`) writer with exact
//! `EPSG:3857` GeoTIFF tags, MultiPolygon/hole AOI clipping, two-pass disk-streamed
//! pyramid overviews, disk-space preflight estimation, and optional Grid Auto-Split + `.vrt`.

use crate::bigtiff_clip::{
    apply_mask_to_rgba, epsg3857_resolution, AoiClipMask, TileClipClassification,
    EPSG3857_ORIGIN_SHIFT,
};
use crate::bigtiff_codec::{
    all_opaque_256_mask_deflate, bleed_rgb_into_masked_pixels, decode_and_composite_tile_256,
    encode_1bit_mask_deflate, encode_deflate_rgba_block, encode_jpeg_ycbcr420_rgb,
    encode_lzw_rgba_block, BigTiffCompression, BigTiffError, BIGTIFF_TILE_PIXELS,
    BIGTIFF_TILE_SIZE,
};
use crate::bigtiff_overview::{build_streamed_overviews, OverviewProgress, PyramidLevelData};
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// Default single-BigTIFF tile ceiling (500,000 tiles -> <128 MiB peak RAM).
pub const BIGTIFF_DEFAULT_MAX_TILES: u64 = 500_000;
/// Default disk-space safety headroom (512 MiB).
pub const BIGTIFF_DISK_HEADROOM_BYTES: u64 = 512 * 1024 * 1024;

// BigTIFF v43 constants.
const BIGTIFF_MAGIC_VERSION: u16 = 43;
const BIGTIFF_OFFSET_BYTE_SIZE: u16 = 8;

// TIFF / BigTIFF field types.
const TIFF_TYPE_ASCII: u16 = 2;
const TIFF_TYPE_SHORT: u16 = 3;
const TIFF_TYPE_LONG: u16 = 4;
const TIFF_TYPE_DOUBLE: u16 = 12;
const TIFF_TYPE_LONG8: u16 = 16;

// TIFF / GeoTIFF tag IDs (written strictly in ascending tag order).
const TAG_NEW_SUBFILE_TYPE: u16 = 254;
const TAG_IMAGE_WIDTH: u16 = 256;
const TAG_IMAGE_LENGTH: u16 = 257;
const TAG_BITS_PER_SAMPLE: u16 = 258;
const TAG_COMPRESSION: u16 = 259;
const TAG_PHOTOMETRIC: u16 = 262;
const TAG_SAMPLES_PER_PIXEL: u16 = 277;
const TAG_PLANAR_CONFIG: u16 = 284;
const TAG_PREDICTOR: u16 = 317;
const TAG_TILE_WIDTH: u16 = 322;
const TAG_TILE_LENGTH: u16 = 323;
const TAG_TILE_OFFSETS: u16 = 324;
const TAG_TILE_BYTE_COUNTS: u16 = 325;
const TAG_EXTRA_SAMPLES: u16 = 338;
const TAG_SAMPLE_FORMAT: u16 = 339;
const TAG_YCBCR_SUBSAMPLING: u16 = 530;
const TAG_MODEL_PIXEL_SCALE: u16 = 33550;
const TAG_MODEL_TIEPOINT: u16 = 33922;
const TAG_GEO_KEY_DIRECTORY: u16 = 34735;
const TAG_GEO_ASCII_PARAMS: u16 = 34737;
const TAG_GDAL_METADATA: u16 = 42112;

// Exact EPSG:3857 GeoAsciiParamsTag citation ("WGS 84 / Pseudo-Mercator|\0" = 26 bytes).
const EPSG3857_ASCII_PARAMS: &[u8] = b"WGS 84 / Pseudo-Mercator|\0";

/// Configuration for streaming one `EPSG:3857` BigTIFF v43 output file.
#[derive(Clone, Debug)]
pub struct BigTiffSpec {
    pub width: u32,
    pub height: u32,
    pub origin_x: f64,
    pub origin_y: f64,
    pub pixel_res: f64,
    pub compression: BigTiffCompression,
    pub build_pyramids: bool,
    pub clip_mask: Option<AoiClipMask>,
    pub source_label: Option<String>,
    pub max_tiles: u64,
    /// When true (default) and `compression == Jpeg75`, emit the GDAL/QGIS-standard
    /// 1-bit Deflate Transparency Mask IFD (`NewSubfileType=4` + `NewSubfileType=5` overviews).
    pub emit_jpeg_transparency_mask: bool,
}

impl BigTiffSpec {
    /// Construct a `BigTiffSpec` directly from a Web Mercator (`EPSG:3857`) XYZ tile grid.
    pub fn from_xyz_grid(
        zoom: u32,
        min_x: u32,
        max_x: u32,
        min_y: u32,
        max_y: u32,
        compression: BigTiffCompression,
        build_pyramids: bool,
    ) -> Result<Self, BigTiffError> {
        if zoom > 24 {
            return Err(BigTiffError::InvalidArgument(format!(
                "XYZ zoom {zoom} exceeds maximum supported zoom 24"
            )));
        }
        if max_x < min_x || max_y < min_y {
            return Err(BigTiffError::InvalidArgument(
                "XYZ tile grid max coordinates must be >= min coordinates".to_owned(),
            ));
        }
        let tiles_x = u64::from(max_x - min_x) + 1;
        let tiles_y = u64::from(max_y - min_y) + 1;
        let tile_count = tiles_x
            .checked_mul(tiles_y)
            .ok_or_else(|| BigTiffError::InvalidArgument("XYZ tile count overflow".to_owned()))?;
        let width_u64 = tiles_x
            .checked_mul(BIGTIFF_TILE_SIZE as u64)
            .ok_or_else(|| BigTiffError::InvalidArgument("BigTIFF width overflow".to_owned()))?;
        let height_u64 = tiles_y
            .checked_mul(BIGTIFF_TILE_SIZE as u64)
            .ok_or_else(|| BigTiffError::InvalidArgument("BigTIFF height overflow".to_owned()))?;
        let width = u32::try_from(width_u64).map_err(|_| {
            BigTiffError::InvalidArgument("BigTIFF width exceeds u32::MAX".to_owned())
        })?;
        let height = u32::try_from(height_u64).map_err(|_| {
            BigTiffError::InvalidArgument("BigTIFF height exceeds u32::MAX".to_owned())
        })?;
        if tile_count > BIGTIFF_DEFAULT_MAX_TILES {
            return Err(BigTiffError::TileLimitExceeded {
                tile_count,
                max_tiles: BIGTIFF_DEFAULT_MAX_TILES,
            });
        }

        let pixel_res = epsg3857_resolution(zoom);
        let tile_span = (BIGTIFF_TILE_SIZE as f64) * pixel_res;
        let origin_x = -EPSG3857_ORIGIN_SHIFT + f64::from(min_x) * tile_span;
        let origin_y = EPSG3857_ORIGIN_SHIFT - f64::from(min_y) * tile_span;

        Ok(Self {
            width,
            height,
            origin_x,
            origin_y,
            pixel_res,
            compression,
            build_pyramids,
            clip_mask: None,
            source_label: None,
            max_tiles: BIGTIFF_DEFAULT_MAX_TILES,
            emit_jpeg_transparency_mask: true,
        })
    }

    pub fn with_clip_mask(mut self, clip_mask: Option<AoiClipMask>) -> Self {
        self.clip_mask = clip_mask;
        self
    }

    pub fn with_source_label(mut self, label: Option<String>) -> Self {
        self.source_label = label;
        self
    }

    pub fn with_max_tiles(mut self, max_tiles: u64) -> Self {
        self.max_tiles = max_tiles;
        self
    }

    pub fn tiles_x(&self) -> u32 {
        self.width.div_ceil(BIGTIFF_TILE_SIZE as u32)
    }

    pub fn tiles_y(&self) -> u32 {
        self.height.div_ceil(BIGTIFF_TILE_SIZE as u32)
    }

    pub fn tile_count(&self) -> u64 {
        u64::from(self.tiles_x()) * u64::from(self.tiles_y())
    }

    pub fn geo_transform(&self) -> [f64; 6] {
        [
            self.origin_x,
            self.pixel_res,
            0.0,
            self.origin_y,
            0.0,
            -self.pixel_res,
        ]
    }
}

/// Outcome of writing a single `256x256` tile block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TileWriteOutcome {
    /// Tile fell outside AOI, inside an inner hole, or was completely transparent -> sparse `(0, 0)`.
    SkippedSparse,
    /// Tile was compressed and appended to disk (`compressed_bytes`).
    Written { compressed_bytes: u64 },
}

/// Summary returned after `BigTiffWriter::finalize`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BigTiffFinalizeReport {
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
    pub tiles_x: u32,
    pub tiles_y: u32,
    pub written_tiles: u64,
    pub sparse_tiles: u64,
    pub overview_levels: Vec<u32>,
    pub has_transparency_mask: bool,
    pub compression: BigTiffCompression,
    pub total_bytes: u64,
    pub geo_transform: [f64; 6],
}

/// Disk-streaming BigTIFF v43 writer (`<128 MiB` peak RAM up to 500,000 tiles).
pub struct BigTiffWriter {
    path: PathBuf,
    spec: BigTiffSpec,
    tiles_x: u32,
    tiles_y: u32,
    writer: BufWriter<File>,
    current_offset: u64,
    tile_offsets: Vec<u64>,
    tile_byte_counts: Vec<u64>,
    mask_offsets: Option<Vec<u64>>,
    mask_byte_counts: Option<Vec<u64>>,
    scratch_mask: Vec<u8>,
    scratch_rgb: Vec<u8>,
    scratch_rgba: Vec<u8>,
}

impl BigTiffWriter {
    /// Create a new BigTIFF v43 file at `path` and reserve the 16-byte BigTIFF header.
    pub fn create(path: impl AsRef<Path>, spec: BigTiffSpec) -> Result<Self, BigTiffError> {
        let path = path.as_ref().to_path_buf();
        if spec.width == 0 || spec.height == 0 {
            return Err(BigTiffError::InvalidArgument(
                "BigTIFF width and height must be non-zero".to_owned(),
            ));
        }
        if !spec.origin_x.is_finite()
            || !spec.origin_y.is_finite()
            || !spec.pixel_res.is_finite()
            || spec.pixel_res <= 0.0
        {
            return Err(BigTiffError::InvalidArgument(
                "BigTIFF georeferencing parameters must be finite with positive resolution"
                    .to_owned(),
            ));
        }
        let tiles_x = spec.tiles_x();
        let tiles_y = spec.tiles_y();
        let tile_count = u64::from(tiles_x)
            .checked_mul(u64::from(tiles_y))
            .ok_or_else(|| BigTiffError::InvalidArgument("tile count overflow".to_owned()))?;
        if tile_count == 0 || tile_count > spec.max_tiles {
            return Err(BigTiffError::TileLimitExceeded {
                tile_count,
                max_tiles: spec.max_tiles,
            });
        }
        let tile_count_usize = usize::try_from(tile_count)
            .map_err(|_| BigTiffError::InvalidArgument("tile count exceeds usize".to_owned()))?;

        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }

        // Open read+write so Pass 2 overviews can read back tile blocks from the same handle.
        let file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .read(true)
            .write(true)
            .open(&path)?;
        let mut writer = BufWriter::with_capacity(4 * 1024 * 1024, file);

        // Write 16-byte Little-Endian BigTIFF v43 header with placeholder IFD #0 offset.
        let mut header = [0u8; 16];
        header[0] = b'I';
        header[1] = b'I';
        header[2..4].copy_from_slice(&BIGTIFF_MAGIC_VERSION.to_le_bytes());
        header[4..6].copy_from_slice(&BIGTIFF_OFFSET_BYTE_SIZE.to_le_bytes());
        header[6..8].copy_from_slice(&0u16.to_le_bytes());
        header[8..16].copy_from_slice(&0u64.to_le_bytes());
        writer.write_all(&header)?;

        let has_mask =
            spec.compression == BigTiffCompression::Jpeg75 && spec.emit_jpeg_transparency_mask;

        Ok(Self {
            path,
            spec,
            tiles_x,
            tiles_y,
            writer,
            current_offset: 16,
            tile_offsets: vec![0u64; tile_count_usize],
            tile_byte_counts: vec![0u64; tile_count_usize],
            mask_offsets: has_mask.then(|| vec![0u64; tile_count_usize]),
            mask_byte_counts: has_mask.then(|| vec![0u64; tile_count_usize]),
            scratch_mask: vec![0u8; BIGTIFF_TILE_PIXELS],
            scratch_rgb: vec![0u8; BIGTIFF_TILE_PIXELS * 3],
            scratch_rgba: vec![0u8; BIGTIFF_TILE_PIXELS * 4],
        })
    }

    /// Fast-path AOI classification for tile `(tile_col, tile_row)` before even fetching/decoding it.
    pub fn classify_tile(&self, tile_col: u32, tile_row: u32) -> TileClipClassification {
        let Some(ref clip) = self.spec.clip_mask else {
            return TileClipClassification::InsideOpaque;
        };
        let tile_span = (BIGTIFF_TILE_SIZE as f64) * self.spec.pixel_res;
        let left_x = self.spec.origin_x + f64::from(tile_col) * tile_span;
        let top_y = self.spec.origin_y - f64::from(tile_row) * tile_span;
        clip.classify_tile_bbox([left_x, top_y - tile_span, left_x + tile_span, top_y])
    }

    /// Explicitly record a tile as sparse `(0, 0)` (no bytes written to disk).
    pub fn mark_tile_sparse(&mut self, tile_col: u32, tile_row: u32) -> Result<(), BigTiffError> {
        let idx = self.tile_index(tile_col, tile_row)?;
        self.tile_offsets[idx] = 0;
        self.tile_byte_counts[idx] = 0;
        if let (Some(mo), Some(mc)) = (self.mask_offsets.as_mut(), self.mask_byte_counts.as_mut()) {
            mo[idx] = 0;
            mc[idx] = 0;
        }
        Ok(())
    }

    /// Decode base PNG/JPEG tile bytes (plus optional overlay tile bytes & sub-tile upsampling),
    /// apply AOI clip mask if configured, compress, and stream into the BigTIFF file.
    pub fn write_tile_encoded(
        &mut self,
        tile_col: u32,
        tile_row: u32,
        base_tile_bytes: &[u8],
        overlay: Option<(&[u8], u32, u32, u32)>,
    ) -> Result<TileWriteOutcome, BigTiffError> {
        let _ = self.tile_index(tile_col, tile_row)?;
        if self.classify_tile(tile_col, tile_row) == TileClipClassification::Outside {
            self.mark_tile_sparse(tile_col, tile_row)?;
            return Ok(TileWriteOutcome::SkippedSparse);
        }
        let rgba = decode_and_composite_tile_256(base_tile_bytes, overlay)?;
        self.write_tile_rgba(tile_col, tile_row, &rgba)
    }

    /// Stream one `256x256` RGBA8 tile (`262_144` bytes) into the BigTIFF file, applying
    /// the configured AOI clip mask, compression, and JPEG-75 edge-bleed + 1-bit mask.
    pub fn write_tile_rgba(
        &mut self,
        tile_col: u32,
        tile_row: u32,
        rgba: &[u8],
    ) -> Result<TileWriteOutcome, BigTiffError> {
        let idx = self.tile_index(tile_col, tile_row)?;
        if rgba.len() != BIGTIFF_TILE_PIXELS * 4 {
            return Err(BigTiffError::InvalidArgument(format!(
                "tile RGBA byte count {} != expected {}",
                rgba.len(),
                BIGTIFF_TILE_PIXELS * 4
            )));
        }

        // Determine clip state and populate `scratch_rgba` + `scratch_mask`.
        let tile_span = (BIGTIFF_TILE_SIZE as f64) * self.spec.pixel_res;
        let left_x = self.spec.origin_x + f64::from(tile_col) * tile_span;
        let top_y = self.spec.origin_y - f64::from(tile_row) * tile_span;

        let mut clip_all_opaque = true;
        if let Some(ref clip) = self.spec.clip_mask {
            match clip.classify_tile_bbox([left_x, top_y - tile_span, left_x + tile_span, top_y]) {
                TileClipClassification::Outside => {
                    self.mark_tile_sparse(tile_col, tile_row)?;
                    return Ok(TileWriteOutcome::SkippedSparse);
                }
                TileClipClassification::InsideOpaque => {
                    self.scratch_rgba.copy_from_slice(rgba);
                    self.scratch_mask.fill(255);
                }
                TileClipClassification::Boundary => {
                    let inside = clip.rasterize_tile_256(
                        left_x,
                        top_y,
                        self.spec.pixel_res,
                        &mut self.scratch_mask,
                    );
                    if inside == 0 {
                        self.mark_tile_sparse(tile_col, tile_row)?;
                        return Ok(TileWriteOutcome::SkippedSparse);
                    }
                    self.scratch_rgba.copy_from_slice(rgba);
                    if inside < BIGTIFF_TILE_PIXELS {
                        apply_mask_to_rgba(&mut self.scratch_rgba, &self.scratch_mask);
                        clip_all_opaque = false;
                    }
                }
            }
        } else {
            self.scratch_rgba.copy_from_slice(rgba);
            self.scratch_mask.fill(255);
        }

        // Combine pixel alpha with clip mask to detect fully-transparent or partially-masked tiles.
        let mut any_opaque = false;
        let mut all_opaque = clip_all_opaque;
        for i in 0..BIGTIFF_TILE_PIXELS {
            let a = self.scratch_rgba[i * 4 + 3];
            if a == 0 {
                self.scratch_mask[i] = 0;
                all_opaque = false;
            } else {
                any_opaque = true;
                if a < 255 {
                    all_opaque = false;
                }
            }
        }

        if !any_opaque {
            self.mark_tile_sparse(tile_col, tile_row)?;
            return Ok(TileWriteOutcome::SkippedSparse);
        }

        // Check if partial edge tile extends past image width/height (u64 arithmetic avoids overflow).
        let tile_end_x = (u64::from(tile_col) + 1) * (BIGTIFF_TILE_SIZE as u64);
        let tile_end_y = (u64::from(tile_row) + 1) * (BIGTIFF_TILE_SIZE as u64);
        if tile_end_x > u64::from(self.spec.width) || tile_end_y > u64::from(self.spec.height) {
            let valid_w = u64::from(self.spec.width)
                .saturating_sub(u64::from(tile_col) * (BIGTIFF_TILE_SIZE as u64))
                .min(BIGTIFF_TILE_SIZE as u64) as usize;
            let valid_h = u64::from(self.spec.height)
                .saturating_sub(u64::from(tile_row) * (BIGTIFF_TILE_SIZE as u64))
                .min(BIGTIFF_TILE_SIZE as u64) as usize;
            for y in 0..BIGTIFF_TILE_SIZE {
                for x in 0..BIGTIFF_TILE_SIZE {
                    if x >= valid_w || y >= valid_h {
                        let i = y * BIGTIFF_TILE_SIZE + x;
                        self.scratch_mask[i] = 0;
                        self.scratch_rgba[i * 4] = 0;
                        self.scratch_rgba[i * 4 + 1] = 0;
                        self.scratch_rgba[i * 4 + 2] = 0;
                        self.scratch_rgba[i * 4 + 3] = 0;
                    }
                }
            }
            all_opaque = false;
        }

        let compressed_bytes: u64 = match self.spec.compression {
            BigTiffCompression::Deflate => {
                let encoded = encode_deflate_rgba_block(
                    &self.scratch_rgba,
                    BIGTIFF_TILE_SIZE,
                    BIGTIFF_TILE_SIZE,
                )?;
                let off = self.append_bytes(&encoded)?;
                self.tile_offsets[idx] = off;
                self.tile_byte_counts[idx] = encoded.len() as u64;
                encoded.len() as u64
            }
            BigTiffCompression::Lzw => {
                let encoded = encode_lzw_rgba_block(
                    &self.scratch_rgba,
                    BIGTIFF_TILE_SIZE,
                    BIGTIFF_TILE_SIZE,
                )?;
                let off = self.append_bytes(&encoded)?;
                self.tile_offsets[idx] = off;
                self.tile_byte_counts[idx] = encoded.len() as u64;
                encoded.len() as u64
            }
            BigTiffCompression::Jpeg75 => {
                for i in 0..BIGTIFF_TILE_PIXELS {
                    self.scratch_rgb[i * 3] = self.scratch_rgba[i * 4];
                    self.scratch_rgb[i * 3 + 1] = self.scratch_rgba[i * 4 + 1];
                    self.scratch_rgb[i * 3 + 2] = self.scratch_rgba[i * 4 + 2];
                }
                if !all_opaque {
                    bleed_rgb_into_masked_pixels(
                        &mut self.scratch_rgb,
                        &self.scratch_mask,
                        BIGTIFF_TILE_SIZE,
                        BIGTIFF_TILE_SIZE,
                    );
                }
                let encoded = encode_jpeg_ycbcr420_rgb(
                    &self.scratch_rgb,
                    BIGTIFF_TILE_SIZE,
                    BIGTIFF_TILE_SIZE,
                    75,
                )?;
                let off = self.append_bytes(&encoded)?;
                self.tile_offsets[idx] = off;
                self.tile_byte_counts[idx] = encoded.len() as u64;
                let mut total_written = encoded.len() as u64;

                if self.mask_offsets.is_some() {
                    let (mask_off, mask_len) = if all_opaque {
                        let cached = all_opaque_256_mask_deflate();
                        (self.append_bytes(cached)?, cached.len() as u64)
                    } else {
                        let mask_encoded = encode_1bit_mask_deflate(
                            &self.scratch_mask,
                            BIGTIFF_TILE_SIZE,
                            BIGTIFF_TILE_SIZE,
                        )?;
                        (self.append_bytes(&mask_encoded)?, mask_encoded.len() as u64)
                    };
                    if let (Some(mo), Some(mc)) =
                        (self.mask_offsets.as_mut(), self.mask_byte_counts.as_mut())
                    {
                        mo[idx] = mask_off;
                        mc[idx] = mask_len;
                    }
                    total_written += mask_len;
                }
                total_written
            }
        };

        Ok(TileWriteOutcome::Written { compressed_bytes })
    }

    /// Finalize the BigTIFF file (generating overviews if enabled), write all sorted BigTIFF IFDs,
    /// patch the header IFD #0 offset, flush, `sync_all`, and close the file handle.
    pub fn finalize(self) -> Result<BigTiffFinalizeReport, BigTiffError> {
        self.finalize_with_progress(|_| Ok(()))
    }

    /// Finalize with a cooperative progress/cancellation callback invoked during pyramid generation.
    pub fn finalize_with_progress<F>(
        mut self,
        mut on_overview_progress: F,
    ) -> Result<BigTiffFinalizeReport, BigTiffError>
    where
        F: FnMut(OverviewProgress) -> Result<(), BigTiffError>,
    {
        self.writer.flush()?;
        let mut file = self
            .writer
            .into_inner()
            .map_err(|e| BigTiffError::Io(e.into_error()))?;

        let has_mask = self.mask_offsets.is_some();
        let base_level = PyramidLevelData {
            factor: 1,
            width: self.spec.width,
            height: self.spec.height,
            tiles_x: self.tiles_x,
            tiles_y: self.tiles_y,
            tile_offsets: self.tile_offsets,
            tile_byte_counts: self.tile_byte_counts,
            mask_offsets: self.mask_offsets,
            mask_byte_counts: self.mask_byte_counts,
        };

        let mut current_end = self.current_offset;
        let overviews = if self.spec.build_pyramids {
            build_streamed_overviews(
                &mut file,
                &mut current_end,
                &base_level,
                self.spec.compression,
                has_mask,
                &mut on_overview_progress,
            )?
        } else {
            Vec::new()
        };

        // Build ordered IFD list:
        // IFD #0 (primary image, GeoKeys) -> Base Mask (if Jpeg75) -> Ovr1 -> Ovr1 Mask -> ...
        let mut ifd_descriptors: Vec<Vec<IfdTag>> = Vec::new();
        ifd_descriptors.push(build_image_ifd_tags(
            &base_level,
            self.spec.compression,
            0, // NewSubfileType = full-resolution primary image
            Some(&self.spec),
        ));
        if has_mask {
            if let (Some(mo), Some(mc)) = (
                base_level.mask_offsets.as_deref(),
                base_level.mask_byte_counts.as_deref(),
            ) {
                ifd_descriptors.push(build_mask_ifd_tags(
                    base_level.width,
                    base_level.height,
                    4, // NewSubfileType = Transparency Mask
                    mo,
                    mc,
                ));
            }
        }
        for ov in &overviews {
            ifd_descriptors.push(build_image_ifd_tags(
                ov,
                self.spec.compression,
                1, // NewSubfileType = Reduced-resolution overview
                None,
            ));
            if has_mask {
                if let (Some(mo), Some(mc)) =
                    (ov.mask_offsets.as_deref(), ov.mask_byte_counts.as_deref())
                {
                    ifd_descriptors.push(build_mask_ifd_tags(
                        ov.width, ov.height,
                        5, // NewSubfileType = Reduced-resolution + Transparency Mask
                        mo, mc,
                    ));
                }
            }
        }

        // Write all IFDs sequentially and chain their `next_ifd_offset` pointers.
        let mut first_ifd_offset: Option<u64> = None;
        let mut prev_next_ifd_field_pos: Option<u64> = None;

        for tags in &ifd_descriptors {
            let (ifd_offset, next_ifd_field_pos) =
                write_bigtiff_ifd(&mut file, &mut current_end, tags)?;
            if first_ifd_offset.is_none() {
                first_ifd_offset = Some(ifd_offset);
            }
            if let Some(prev_pos) = prev_next_ifd_field_pos {
                file.seek(SeekFrom::Start(prev_pos))?;
                file.write_all(&ifd_offset.to_le_bytes())?;
            }
            prev_next_ifd_field_pos = Some(next_ifd_field_pos);
        }

        let ifd0_offset = first_ifd_offset
            .ok_or_else(|| BigTiffError::Codec("no IFDs generated for BigTIFF".to_owned()))?;
        file.seek(SeekFrom::Start(8))?;
        file.write_all(&ifd0_offset.to_le_bytes())?;
        file.flush()?;
        file.sync_all()?;
        drop(file);

        let total_bytes = fs::metadata(&self.path)
            .map(|m| m.len())
            .unwrap_or(current_end);
        let overview_levels = overviews.iter().map(|o| o.factor).collect();
        let written_tiles = base_level
            .tile_offsets
            .iter()
            .zip(base_level.tile_byte_counts.iter())
            .filter(|(&off, &cnt)| off > 0 && cnt > 0)
            .count() as u64;
        let sparse_tiles = (base_level.tile_offsets.len() as u64).saturating_sub(written_tiles);

        Ok(BigTiffFinalizeReport {
            path: self.path,
            width: self.spec.width,
            height: self.spec.height,
            tiles_x: self.tiles_x,
            tiles_y: self.tiles_y,
            written_tiles,
            sparse_tiles,
            overview_levels,
            has_transparency_mask: has_mask,
            compression: self.spec.compression,
            total_bytes,
            geo_transform: self.spec.geo_transform(),
        })
    }

    #[inline]
    fn tile_index(&self, tile_col: u32, tile_row: u32) -> Result<usize, BigTiffError> {
        if tile_col >= self.tiles_x || tile_row >= self.tiles_y {
            return Err(BigTiffError::InvalidArgument(format!(
                "tile ({tile_col}, {tile_row}) out of bounds ({}x{})",
                self.tiles_x, self.tiles_y
            )));
        }
        Ok((tile_row as usize) * (self.tiles_x as usize) + (tile_col as usize))
    }

    #[inline]
    fn append_bytes(&mut self, bytes: &[u8]) -> Result<u64, BigTiffError> {
        let start = self.current_offset;
        self.writer.write_all(bytes)?;
        self.current_offset = self
            .current_offset
            .checked_add(bytes.len() as u64)
            .ok_or_else(|| BigTiffError::Codec("BigTIFF 64-bit file offset overflow".to_owned()))?;
        Ok(start)
    }
}

// ============================================================================
// BigTIFF v43 IFD Serialization Helpers
// ============================================================================

struct IfdTag {
    tag: u16,
    field_type: u16,
    count: u64,
    data: Vec<u8>,
}

impl IfdTag {
    fn long(tag: u16, val: u32) -> Self {
        Self {
            tag,
            field_type: TIFF_TYPE_LONG,
            count: 1,
            data: val.to_le_bytes().to_vec(),
        }
    }

    fn short(tag: u16, val: u16) -> Self {
        Self {
            tag,
            field_type: TIFF_TYPE_SHORT,
            count: 1,
            data: val.to_le_bytes().to_vec(),
        }
    }

    fn shorts(tag: u16, vals: &[u16]) -> Self {
        let mut data = Vec::with_capacity(vals.len() * 2);
        for &v in vals {
            data.extend_from_slice(&v.to_le_bytes());
        }
        Self {
            tag,
            field_type: TIFF_TYPE_SHORT,
            count: vals.len() as u64,
            data,
        }
    }

    fn doubles(tag: u16, vals: &[f64]) -> Self {
        let mut data = Vec::with_capacity(vals.len() * 8);
        for &v in vals {
            data.extend_from_slice(&v.to_le_bytes());
        }
        Self {
            tag,
            field_type: TIFF_TYPE_DOUBLE,
            count: vals.len() as u64,
            data,
        }
    }

    fn long8s(tag: u16, vals: &[u64]) -> Self {
        let mut data = Vec::with_capacity(vals.len() * 8);
        for &v in vals {
            data.extend_from_slice(&v.to_le_bytes());
        }
        Self {
            tag,
            field_type: TIFF_TYPE_LONG8,
            count: vals.len() as u64,
            data,
        }
    }

    fn ascii(tag: u16, bytes_with_nul: &[u8]) -> Self {
        Self {
            tag,
            field_type: TIFF_TYPE_ASCII,
            count: bytes_with_nul.len() as u64,
            data: bytes_with_nul.to_vec(),
        }
    }
}

fn build_image_ifd_tags(
    level: &PyramidLevelData,
    compression: BigTiffCompression,
    new_subfile_type: u32,
    geo_spec: Option<&BigTiffSpec>,
) -> Vec<IfdTag> {
    let mut tags = Vec::with_capacity(24);
    tags.push(IfdTag::long(TAG_NEW_SUBFILE_TYPE, new_subfile_type));
    tags.push(IfdTag::long(TAG_IMAGE_WIDTH, level.width));
    tags.push(IfdTag::long(TAG_IMAGE_LENGTH, level.height));

    match compression {
        BigTiffCompression::Deflate | BigTiffCompression::Lzw => {
            tags.push(IfdTag::shorts(TAG_BITS_PER_SAMPLE, &[8, 8, 8, 8]));
            tags.push(IfdTag::short(
                TAG_COMPRESSION,
                compression.tiff_compression_tag(),
            ));
            tags.push(IfdTag::short(TAG_PHOTOMETRIC, 2)); // RGB
            tags.push(IfdTag::short(TAG_SAMPLES_PER_PIXEL, 4));
            tags.push(IfdTag::short(TAG_PLANAR_CONFIG, 1));
            tags.push(IfdTag::short(TAG_PREDICTOR, 2)); // Horizontal differencing
            tags.push(IfdTag::long(TAG_TILE_WIDTH, BIGTIFF_TILE_SIZE as u32));
            tags.push(IfdTag::long(TAG_TILE_LENGTH, BIGTIFF_TILE_SIZE as u32));
            tags.push(IfdTag::long8s(TAG_TILE_OFFSETS, &level.tile_offsets));
            tags.push(IfdTag::long8s(
                TAG_TILE_BYTE_COUNTS,
                &level.tile_byte_counts,
            ));
            tags.push(IfdTag::shorts(TAG_EXTRA_SAMPLES, &[2])); // Unassociated alpha
            tags.push(IfdTag::shorts(TAG_SAMPLE_FORMAT, &[1, 1, 1, 1]));
        }
        BigTiffCompression::Jpeg75 => {
            tags.push(IfdTag::shorts(TAG_BITS_PER_SAMPLE, &[8, 8, 8]));
            tags.push(IfdTag::short(
                TAG_COMPRESSION,
                compression.tiff_compression_tag(),
            ));
            tags.push(IfdTag::short(TAG_PHOTOMETRIC, 6)); // YCbCr
            tags.push(IfdTag::short(TAG_SAMPLES_PER_PIXEL, 3));
            tags.push(IfdTag::short(TAG_PLANAR_CONFIG, 1));
            tags.push(IfdTag::long(TAG_TILE_WIDTH, BIGTIFF_TILE_SIZE as u32));
            tags.push(IfdTag::long(TAG_TILE_LENGTH, BIGTIFF_TILE_SIZE as u32));
            tags.push(IfdTag::long8s(TAG_TILE_OFFSETS, &level.tile_offsets));
            tags.push(IfdTag::long8s(
                TAG_TILE_BYTE_COUNTS,
                &level.tile_byte_counts,
            ));
            tags.push(IfdTag::shorts(TAG_SAMPLE_FORMAT, &[1, 1, 1]));
            tags.push(IfdTag::shorts(TAG_YCBCR_SUBSAMPLING, &[2, 2]));
        }
    }

    if let Some(spec) = geo_spec {
        tags.push(IfdTag::doubles(
            TAG_MODEL_PIXEL_SCALE,
            &[spec.pixel_res, spec.pixel_res, 0.0],
        ));
        tags.push(IfdTag::doubles(
            TAG_MODEL_TIEPOINT,
            &[0.0, 0.0, 0.0, spec.origin_x, spec.origin_y, 0.0],
        ));
        // GeoTIFF 1.1.0 directory: 5 keys sorted ascending by KeyID (1024, 1025, 3072, 3073, 3076).
        let geo_keys: [u16; 24] = [
            1, 1, 0, 5, // Version 1.1.0, 5 keys
            1024, 0, 1, 1, // GTModelTypeGeoKey = ModelTypeProjected
            1025, 0, 1, 1, // GTRasterTypeGeoKey = RasterPixelIsArea
            3072, 0, 1, 3857, // ProjectedCSTypeGeoKey = EPSG:3857
            3073, 34737, 25, 0, // PCSCitationGeoKey -> "WGS 84 / Pseudo-Mercator|" (25 bytes)
            3076, 0, 1, 9001, // ProjLinearUnitsGeoKey = Linear_Meter
        ];
        tags.push(IfdTag::shorts(TAG_GEO_KEY_DIRECTORY, &geo_keys));
        tags.push(IfdTag::ascii(TAG_GEO_ASCII_PARAMS, EPSG3857_ASCII_PARAMS));

        if let Some(ref label) = spec.source_label {
            let trimmed = label.trim();
            if !trimmed.is_empty() {
                let escaped = xml_escape(trimmed);
                let xml = format!(
                    "<GDALMetadata><Item name=\"EOSTAGE_SOURCE\">{escaped}</Item></GDALMetadata>\0"
                );
                tags.push(IfdTag::ascii(TAG_GDAL_METADATA, xml.as_bytes()));
            }
        }
    }

    tags.sort_by_key(|t| t.tag);
    tags
}

fn build_mask_ifd_tags(
    width: u32,
    height: u32,
    new_subfile_type: u32,
    mask_offsets: &[u64],
    mask_byte_counts: &[u64],
) -> Vec<IfdTag> {
    let mut tags = vec![
        IfdTag::long(TAG_NEW_SUBFILE_TYPE, new_subfile_type),
        IfdTag::long(TAG_IMAGE_WIDTH, width),
        IfdTag::long(TAG_IMAGE_LENGTH, height),
        IfdTag::short(TAG_BITS_PER_SAMPLE, 1),
        IfdTag::short(TAG_COMPRESSION, 8), // Adobe Deflate
        IfdTag::short(TAG_PHOTOMETRIC, 4), // Transparency Mask
        IfdTag::short(TAG_SAMPLES_PER_PIXEL, 1),
        IfdTag::short(TAG_PLANAR_CONFIG, 1),
        IfdTag::long(TAG_TILE_WIDTH, BIGTIFF_TILE_SIZE as u32),
        IfdTag::long(TAG_TILE_LENGTH, BIGTIFF_TILE_SIZE as u32),
        IfdTag::long8s(TAG_TILE_OFFSETS, mask_offsets),
        IfdTag::long8s(TAG_TILE_BYTE_COUNTS, mask_byte_counts),
        IfdTag::short(TAG_SAMPLE_FORMAT, 1),
    ];
    tags.sort_by_key(|t| t.tag);
    tags
}

fn align_file_8(file: &mut File, current_end: &mut u64) -> Result<(), BigTiffError> {
    let rem = (*current_end) % 8;
    if rem != 0 {
        let pad = (8 - rem) as usize;
        file.seek(SeekFrom::Start(*current_end))?;
        file.write_all(&[0u8; 8][..pad])?;
        *current_end = current_end
            .checked_add(pad as u64)
            .ok_or_else(|| BigTiffError::Codec("BigTIFF alignment overflow".to_owned()))?;
    }
    Ok(())
}

/// Write out-of-line tag payloads followed by the BigTIFF v43 IFD table.
/// Returns `(ifd_offset, next_ifd_offset_field_pos)`.
fn write_bigtiff_ifd(
    file: &mut File,
    current_end: &mut u64,
    tags: &[IfdTag],
) -> Result<(u64, u64), BigTiffError> {
    let mut entry_values: Vec<[u8; 8]> = Vec::with_capacity(tags.len());
    for t in tags {
        if t.data.len() <= 8 {
            let mut inline = [0u8; 8];
            inline[..t.data.len()].copy_from_slice(&t.data);
            entry_values.push(inline);
        } else {
            align_file_8(file, current_end)?;
            let data_offset = *current_end;
            file.seek(SeekFrom::Start(data_offset))?;
            file.write_all(&t.data)?;
            *current_end = current_end
                .checked_add(t.data.len() as u64)
                .ok_or_else(|| BigTiffError::Codec("BigTIFF data offset overflow".to_owned()))?;
            entry_values.push(data_offset.to_le_bytes());
        }
    }

    align_file_8(file, current_end)?;
    let ifd_offset = *current_end;
    file.seek(SeekFrom::Start(ifd_offset))?;

    let mut ifd_buf = Vec::with_capacity(8 + tags.len() * 20 + 8);
    ifd_buf.extend_from_slice(&(tags.len() as u64).to_le_bytes());
    for (t, val_bytes) in tags.iter().zip(entry_values.iter()) {
        ifd_buf.extend_from_slice(&t.tag.to_le_bytes());
        ifd_buf.extend_from_slice(&t.field_type.to_le_bytes());
        ifd_buf.extend_from_slice(&t.count.to_le_bytes());
        ifd_buf.extend_from_slice(val_bytes);
    }
    let next_ifd_field_pos = ifd_offset
        .checked_add(ifd_buf.len() as u64)
        .ok_or_else(|| BigTiffError::Codec("BigTIFF next_ifd_offset overflow".to_owned()))?;
    ifd_buf.extend_from_slice(&0u64.to_le_bytes());

    file.write_all(&ifd_buf)?;
    *current_end = current_end
        .checked_add(ifd_buf.len() as u64)
        .ok_or_else(|| BigTiffError::Codec("BigTIFF IFD end overflow".to_owned()))?;

    Ok((ifd_offset, next_ifd_field_pos))
}

// ============================================================================
// Pure-Rust BigTIFF v43 Structural Validator & Inspector
// ============================================================================

/// Summary of one parsed BigTIFF v43 IFD.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BigTiffIfdInfo {
    pub offset: u64,
    pub entry_count: u64,
    pub new_subfile_type: u32,
    pub width: u32,
    pub height: u32,
    pub compression: u16,
    pub photometric: u16,
    pub samples_per_pixel: u16,
    pub tile_width: u32,
    pub tile_length: u32,
    pub tile_count: u64,
    pub non_sparse_tiles: u64,
    pub has_epsg3857_geokeys: bool,
}

/// Structural validation summary of a BigTIFF v43 file.
#[derive(Clone, Debug)]
pub struct BigTiffInspection {
    pub file_size: u64,
    pub version: u16,
    pub offset_size: u16,
    pub ifd0_offset: u64,
    pub ifds: Vec<BigTiffIfdInfo>,
}

/// Strictly parse and validate BigTIFF v43 header, IFD chain, sorted tag order,
/// and all 64-bit tile data byte ranges against the real file length.
pub fn inspect_bigtiff_structure(path: &Path) -> Result<BigTiffInspection, BigTiffError> {
    let mut file = File::open(path)?;
    let file_size = file.metadata()?.len();
    if file_size < 16 {
        return Err(BigTiffError::Codec(
            "BigTIFF file truncated below 16-byte header".to_owned(),
        ));
    }

    let mut hdr = [0u8; 16];
    file.read_exact(&mut hdr)?;
    if &hdr[0..2] != b"II" {
        return Err(BigTiffError::Codec(
            "BigTIFF header missing little-endian 'II' magic".to_owned(),
        ));
    }
    let version = u16::from_le_bytes([hdr[2], hdr[3]]);
    let offset_size = u16::from_le_bytes([hdr[4], hdr[5]]);
    let reserved = u16::from_le_bytes([hdr[6], hdr[7]]);
    let ifd0_offset = u64::from_le_bytes(hdr[8..16].try_into().unwrap());
    if version != BIGTIFF_MAGIC_VERSION || offset_size != BIGTIFF_OFFSET_BYTE_SIZE || reserved != 0
    {
        return Err(BigTiffError::Codec(format!(
            "invalid BigTIFF header fields: version={version}, offset_size={offset_size}, reserved={reserved}"
        )));
    }
    if ifd0_offset < 16 || ifd0_offset >= file_size {
        return Err(BigTiffError::Codec(format!(
            "BigTIFF IFD #0 offset {ifd0_offset} out of bounds for file size {file_size}"
        )));
    }

    let mut ifds = Vec::new();
    let mut cur_off = ifd0_offset;
    let mut visited = std::collections::HashSet::new();

    while cur_off != 0 {
        if !visited.insert(cur_off) {
            return Err(BigTiffError::Codec(
                "cycle detected in BigTIFF IFD chain".to_owned(),
            ));
        }
        if cur_off + 8 > file_size {
            return Err(BigTiffError::Codec(format!(
                "BigTIFF IFD at {cur_off} truncated"
            )));
        }
        file.seek(SeekFrom::Start(cur_off))?;
        let mut count_buf = [0u8; 8];
        file.read_exact(&mut count_buf)?;
        let entry_count = u64::from_le_bytes(count_buf);
        if entry_count == 0 || entry_count > 1024 {
            return Err(BigTiffError::Codec(format!(
                "implausible BigTIFF IFD entry count {entry_count}"
            )));
        }
        let table_bytes = entry_count
            .checked_mul(20)
            .and_then(|b| b.checked_add(8))
            .ok_or_else(|| BigTiffError::Codec("IFD size overflow".to_owned()))?;
        if cur_off + 8 + table_bytes > file_size {
            return Err(BigTiffError::Codec(format!(
                "BigTIFF IFD entries at {cur_off} exceed file size {file_size}"
            )));
        }

        let mut raw_entries = vec![0u8; (entry_count as usize) * 20];
        file.read_exact(&mut raw_entries)?;
        let mut next_buf = [0u8; 8];
        file.read_exact(&mut next_buf)?;
        let next_ifd = u64::from_le_bytes(next_buf);

        let mut prev_tag: Option<u16> = None;
        let mut new_subfile_type = 0u32;
        let mut width = 0u32;
        let mut height = 0u32;
        let mut compression = 0u16;
        let mut photometric = 0u16;
        let mut samples_per_pixel = 0u16;
        let mut tile_width = 0u32;
        let mut tile_length = 0u32;
        let mut tile_offsets_loc: Option<(u64, [u8; 8])> = None;
        let mut tile_counts_loc: Option<(u64, [u8; 8])> = None;
        let mut has_epsg3857_geokeys = false;

        for chunk in raw_entries.as_chunks::<20>().0 {
            let tag = u16::from_le_bytes([chunk[0], chunk[1]]);
            let field_type = u16::from_le_bytes([chunk[2], chunk[3]]);
            let count = u64::from_le_bytes(chunk[4..12].try_into().unwrap());
            let val_raw: [u8; 8] = chunk[12..20].try_into().unwrap();

            if let Some(pt) = prev_tag {
                if tag <= pt {
                    return Err(BigTiffError::Codec(format!(
                        "BigTIFF IFD tags not strictly ascending: {pt} followed by {tag}"
                    )));
                }
            }
            prev_tag = Some(tag);

            let elem_size: u64 = match field_type {
                1 | 2 | 6 | 7 => 1,
                3 | 8 => 2,
                4 | 9 | 11 => 4,
                5 | 10 | 12 | 16 | 17 | 18 => 8,
                other => {
                    return Err(BigTiffError::Codec(format!(
                        "unsupported BigTIFF field type {other} on tag {tag}"
                    )));
                }
            };
            let total_len = count
                .checked_mul(elem_size)
                .ok_or_else(|| BigTiffError::Codec("tag byte length overflow".to_owned()))?;
            if total_len > 8 {
                let data_off = u64::from_le_bytes(val_raw);
                if data_off
                    .checked_add(total_len)
                    .is_none_or(|e| e > file_size)
                {
                    return Err(BigTiffError::Codec(format!(
                        "tag {tag} data range [{data_off}..+{total_len}] exceeds file size {file_size}"
                    )));
                }
            }

            match tag {
                TAG_NEW_SUBFILE_TYPE => {
                    new_subfile_type = u32::from_le_bytes(val_raw[0..4].try_into().unwrap())
                }
                TAG_IMAGE_WIDTH => width = u32::from_le_bytes(val_raw[0..4].try_into().unwrap()),
                TAG_IMAGE_LENGTH => height = u32::from_le_bytes(val_raw[0..4].try_into().unwrap()),
                TAG_COMPRESSION => compression = u16::from_le_bytes([val_raw[0], val_raw[1]]),
                TAG_PHOTOMETRIC => photometric = u16::from_le_bytes([val_raw[0], val_raw[1]]),
                TAG_SAMPLES_PER_PIXEL => {
                    samples_per_pixel = u16::from_le_bytes([val_raw[0], val_raw[1]])
                }
                TAG_TILE_WIDTH => {
                    tile_width = u32::from_le_bytes(val_raw[0..4].try_into().unwrap())
                }
                TAG_TILE_LENGTH => {
                    tile_length = u32::from_le_bytes(val_raw[0..4].try_into().unwrap())
                }
                TAG_TILE_OFFSETS => tile_offsets_loc = Some((count, val_raw)),
                TAG_TILE_BYTE_COUNTS => tile_counts_loc = Some((count, val_raw)),
                TAG_GEO_KEY_DIRECTORY if field_type == TIFF_TYPE_SHORT && count >= 16 => {
                    let off = u64::from_le_bytes(val_raw);
                    let mut gk_bytes = vec![0u8; (count as usize) * 2];
                    file.seek(SeekFrom::Start(off))?;
                    file.read_exact(&mut gk_bytes)?;
                    let shorts: Vec<u16> = gk_bytes
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|c| u16::from_le_bytes([c[0], c[1]]))
                        .collect();
                    if shorts.len() >= 8 {
                        for key_chunk in shorts[4..].as_chunks::<4>().0 {
                            if key_chunk[0] == 3072 && key_chunk[3] == 3857 {
                                has_epsg3857_geokeys = true;
                            }
                        }
                    }
                }
                _ => {}
            }
        }

        let (off_count, off_raw) = tile_offsets_loc
            .ok_or_else(|| BigTiffError::Codec("BigTIFF IFD missing TileOffsets tag".to_owned()))?;
        let (cnt_count, cnt_raw) = tile_counts_loc.ok_or_else(|| {
            BigTiffError::Codec("BigTIFF IFD missing TileByteCounts tag".to_owned())
        })?;
        if off_count != cnt_count {
            return Err(BigTiffError::Codec(format!(
                "TileOffsets count {off_count} != TileByteCounts count {cnt_count}"
            )));
        }

        // Validate every non-sparse tile's [offset .. offset + byte_count] lies within file_size.
        let mut non_sparse_tiles = 0u64;
        if off_count == 1 {
            let toff = u64::from_le_bytes(off_raw);
            let tcnt = u64::from_le_bytes(cnt_raw);
            if toff > 0 || tcnt > 0 {
                if toff.checked_add(tcnt).is_none_or(|e| e > file_size) {
                    return Err(BigTiffError::Codec(
                        "single tile byte range exceeds file size".to_owned(),
                    ));
                }
                non_sparse_tiles = 1;
            }
        } else {
            let offs_pos = u64::from_le_bytes(off_raw);
            let cnts_pos = u64::from_le_bytes(cnt_raw);
            const CHUNK_TILES: usize = 16_384;
            let mut off_buf = vec![0u8; CHUNK_TILES * 8];
            let mut cnt_buf = vec![0u8; CHUNK_TILES * 8];
            let mut remaining = off_count;
            let mut done = 0u64;
            while remaining > 0 {
                let batch = remaining.min(CHUNK_TILES as u64) as usize;
                let bytes = batch * 8;
                file.seek(SeekFrom::Start(offs_pos + done * 8))?;
                file.read_exact(&mut off_buf[..bytes])?;
                file.seek(SeekFrom::Start(cnts_pos + done * 8))?;
                file.read_exact(&mut cnt_buf[..bytes])?;
                for i in 0..batch {
                    let toff = u64::from_le_bytes(off_buf[i * 8..(i + 1) * 8].try_into().unwrap());
                    let tcnt = u64::from_le_bytes(cnt_buf[i * 8..(i + 1) * 8].try_into().unwrap());
                    if toff > 0 || tcnt > 0 {
                        if toff.checked_add(tcnt).is_none_or(|e| e > file_size) {
                            return Err(BigTiffError::Codec(format!(
                                "tile {} byte range [{toff}..+{tcnt}] exceeds file size {file_size}",
                                done + i as u64
                            )));
                        }
                        non_sparse_tiles += 1;
                    }
                }
                done += batch as u64;
                remaining -= batch as u64;
            }
        }

        ifds.push(BigTiffIfdInfo {
            offset: cur_off,
            entry_count,
            new_subfile_type,
            width,
            height,
            compression,
            photometric,
            samples_per_pixel,
            tile_width,
            tile_length,
            tile_count: off_count,
            non_sparse_tiles,
            has_epsg3857_geokeys,
        });
        cur_off = next_ifd;
    }

    Ok(BigTiffInspection {
        file_size,
        version,
        offset_size,
        ifd0_offset,
        ifds,
    })
}

// ============================================================================
// Disk-Space Preflight Estimator & Volume Free-Space Guard
// ============================================================================

/// Estimated disk space breakdown for a BigTIFF tile export.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BigTiffDiskEstimate {
    pub tile_count: u64,
    pub estimated_output_bytes: u64,
    pub cache_bytes: u64,
    pub safety_headroom_bytes: u64,
    pub total_required_bytes: u64,
}

/// Typical compressed byte estimate per 256x256 tile for preflight disk-space checks.
pub const fn bytes_per_tile_estimate(compression: BigTiffCompression) -> u64 {
    match compression {
        BigTiffCompression::Deflate => 144 * 1024, // ~0.55x of 256 KiB RGBA
        BigTiffCompression::Lzw => 170 * 1024,     // ~0.65x of 256 KiB RGBA
        BigTiffCompression::Jpeg75 => 48 * 1024,   // ~0.18x of 256 KiB RGBA + 1-bit mask
    }
}

/// Estimate required disk bytes using checked arithmetic.
pub fn estimate_bigtiff_bytes(
    tile_count: u64,
    compression: BigTiffCompression,
    build_pyramids: bool,
    cache_bytes: u64,
) -> Result<BigTiffDiskEstimate, BigTiffError> {
    let base_bytes = tile_count
        .checked_mul(bytes_per_tile_estimate(compression))
        .ok_or_else(|| BigTiffError::InvalidArgument("disk estimate overflow".to_owned()))?;
    let estimated_output_bytes = if build_pyramids {
        // 1.35x via exact integer arithmetic: base * 135 / 100
        base_bytes
            .checked_mul(135)
            .map(|v| v / 100)
            .ok_or_else(|| {
                BigTiffError::InvalidArgument("pyramid disk estimate overflow".to_owned())
            })?
    } else {
        base_bytes
    };
    let total_required_bytes = estimated_output_bytes
        .checked_add(cache_bytes)
        .and_then(|v| v.checked_add(BIGTIFF_DISK_HEADROOM_BYTES))
        .ok_or_else(|| BigTiffError::InvalidArgument("total disk estimate overflow".to_owned()))?;
    Ok(BigTiffDiskEstimate {
        tile_count,
        estimated_output_bytes,
        cache_bytes,
        safety_headroom_bytes: BIGTIFF_DISK_HEADROOM_BYTES,
        total_required_bytes,
    })
}

/// Query free bytes available to unprivileged callers on the volume containing `path`
/// (walking up to the nearest existing ancestor directory).
pub fn available_disk_bytes(path: &Path) -> Result<u64, BigTiffError> {
    let mut probe = path;
    while !probe.exists() {
        let Some(parent) = probe.parent() else {
            break;
        };
        if parent.as_os_str().is_empty() {
            probe = Path::new(".");
            break;
        }
        probe = parent;
    }
    let probe_path = if probe.as_os_str().is_empty() {
        Path::new(".")
    } else {
        probe
    };

    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let c_str = CString::new(probe_path.as_os_str().as_bytes()).map_err(|_| {
            BigTiffError::InvalidArgument("path contains interior NUL byte".to_owned())
        })?;
        let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
        let rc = unsafe { libc::statvfs(c_str.as_ptr(), &mut stat) };
        if rc != 0 {
            return Err(BigTiffError::Io(std::io::Error::last_os_error()));
        }
        let block_size = if stat.f_frsize > 0 {
            stat.f_frsize as u64
        } else {
            stat.f_bsize as u64
        };
        Ok((stat.f_bavail as u64).saturating_mul(block_size))
    }

    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
        let wide: Vec<u16> = probe_path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut free_avail: u64 = 0;
        let mut total_bytes: u64 = 0;
        let mut total_free: u64 = 0;
        let ok = unsafe {
            GetDiskFreeSpaceExW(
                wide.as_ptr(),
                &mut free_avail,
                &mut total_bytes,
                &mut total_free,
            )
        };
        if ok == 0 {
            return Err(BigTiffError::Io(std::io::Error::last_os_error()));
        }
        Ok(free_avail)
    }

    #[cfg(not(any(unix, windows)))]
    {
        let _ = probe_path;
        Ok(u64::MAX)
    }
}

/// Fail-fast disk space guard checking both the output directory volume and optional cache volume.
pub fn preflight_bigtiff_disk_space(
    output_dir: &Path,
    cache_dir: Option<&Path>,
    tile_count: u64,
    compression: BigTiffCompression,
    build_pyramids: bool,
    cache_bytes: u64,
) -> Result<BigTiffDiskEstimate, BigTiffError> {
    let estimate = estimate_bigtiff_bytes(tile_count, compression, build_pyramids, cache_bytes)?;
    let out_avail = available_disk_bytes(output_dir)?;
    if out_avail < estimate.total_required_bytes {
        return Err(BigTiffError::InsufficientDiskSpace {
            required_bytes: estimate.total_required_bytes,
            available_bytes: out_avail,
            path: output_dir.display().to_string(),
        });
    }
    if let Some(c_dir) = cache_dir {
        if cache_bytes > 0 {
            let cache_required = cache_bytes.saturating_add(BIGTIFF_DISK_HEADROOM_BYTES);
            let cache_avail = available_disk_bytes(c_dir)?;
            if cache_avail < cache_required {
                return Err(BigTiffError::InsufficientDiskSpace {
                    required_bytes: cache_required,
                    available_bytes: cache_avail,
                    path: c_dir.display().to_string(),
                });
            }
        }
    }
    Ok(estimate)
}

// ============================================================================
// Grid Auto-Split Planner & Pure-Rust GDAL VRT Mosaic Index Writer
// ============================================================================

/// One sub-BigTIFF partition planned by `plan_grid_split`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GridSplitPart {
    pub row: u32,
    pub col: u32,
    pub min_x: u32,
    pub max_x: u32,
    pub min_y: u32,
    pub max_y: u32,
    pub dst_pixel_x: u64,
    pub dst_pixel_y: u64,
    pub width: u32,
    pub height: u32,
}

impl GridSplitPart {
    pub fn file_name(&self, stem: &str) -> String {
        format!("{stem}_r{}_c{}.tif", self.row, self.col)
    }
}

/// Partition an XYZ tile grid into `N x M` sub-BigTIFF parts where each part is at most
/// `max_part_px` pixels wide/tall (aligned to 256-pixel tile boundaries, minimum 256 px).
pub fn plan_grid_split(
    min_x: u32,
    max_x: u32,
    min_y: u32,
    max_y: u32,
    max_part_px: u32,
) -> Result<Vec<GridSplitPart>, BigTiffError> {
    if max_x < min_x || max_y < min_y {
        return Err(BigTiffError::InvalidArgument(
            "grid split max coordinates must be >= min coordinates".to_owned(),
        ));
    }
    let tile_u32 = BIGTIFF_TILE_SIZE as u32;
    let tiles_per_part = (max_part_px / tile_u32).max(1);
    let total_tiles_x = max_x - min_x + 1;
    let total_tiles_y = max_y - min_y + 1;

    let mut parts = Vec::new();
    let mut row = 0u32;
    let mut y_off_tiles = 0u32;
    while y_off_tiles < total_tiles_y {
        let part_ty = (total_tiles_y - y_off_tiles).min(tiles_per_part);
        let mut col = 0u32;
        let mut x_off_tiles = 0u32;
        while x_off_tiles < total_tiles_x {
            let part_tx = (total_tiles_x - x_off_tiles).min(tiles_per_part);
            parts.push(GridSplitPart {
                row,
                col,
                min_x: min_x + x_off_tiles,
                max_x: min_x + x_off_tiles + part_tx - 1,
                min_y: min_y + y_off_tiles,
                max_y: min_y + y_off_tiles + part_ty - 1,
                dst_pixel_x: u64::from(x_off_tiles) * (BIGTIFF_TILE_SIZE as u64),
                dst_pixel_y: u64::from(y_off_tiles) * (BIGTIFF_TILE_SIZE as u64),
                width: part_tx * tile_u32,
                height: part_ty * tile_u32,
            });
            x_off_tiles += part_tx;
            col += 1;
        }
        y_off_tiles += part_ty;
        row += 1;
    }
    Ok(parts)
}

/// Source entry for `write_vrt_mosaic_index`.
#[derive(Clone, Debug)]
pub struct VrtMosaicSource {
    /// Filename relative to the `.vrt` directory (e.g. `"export_r0_c0.tif"`).
    pub relative_filename: String,
    pub src_width: u32,
    pub src_height: u32,
    pub dst_x_off: u64,
    pub dst_y_off: u64,
}

/// Write a pure-Rust GDAL Virtual Raster (`.vrt`) XML mosaic index referencing relative
/// sub-BigTIFF files in `EPSG:3857`. Opens seamlessly in GDAL, QGIS, and ArcGIS with zero GDAL
/// dependency at creation time.
pub fn write_vrt_mosaic_index(
    vrt_path: &Path,
    total_width: u64,
    total_height: u64,
    geo_transform: [f64; 6],
    band_count: u32,
    has_per_dataset_mask: bool,
    sources: &[VrtMosaicSource],
) -> Result<(), BigTiffError> {
    if total_width == 0 || total_height == 0 {
        return Err(BigTiffError::InvalidArgument(
            "VRT dimensions must be non-zero".to_owned(),
        ));
    }
    if band_count != 3 && band_count != 4 {
        return Err(BigTiffError::InvalidArgument(format!(
            "VRT supports 3 (RGB) or 4 (RGBA) bands, got {band_count}"
        )));
    }
    if sources.is_empty() {
        return Err(BigTiffError::InvalidArgument(
            "VRT mosaic requires at least one source tile".to_owned(),
        ));
    }

    let mut xml = String::with_capacity(1024 + sources.len() * 512);
    xml.push_str(&format!(
        "<VRTDataset rasterXSize=\"{total_width}\" rasterYSize=\"{total_height}\">\n"
    ));
    xml.push_str("  <SRS dataAxisToSRSAxisMapping=\"1,2\">EPSG:3857</SRS>\n");
    xml.push_str(&format!(
        "  <GeoTransform>{:.16}, {:.16}, {:.16}, {:.16}, {:.16}, {:.16}</GeoTransform>\n",
        geo_transform[0],
        geo_transform[1],
        geo_transform[2],
        geo_transform[3],
        geo_transform[4],
        geo_transform[5]
    ));

    let color_interps: &[&str] = if band_count == 4 {
        &["Red", "Green", "Blue", "Alpha"]
    } else {
        &["Red", "Green", "Blue"]
    };

    for (idx, interp) in color_interps.iter().enumerate() {
        let band_num = idx + 1;
        xml.push_str(&format!(
            "  <VRTRasterBand dataType=\"Byte\" band=\"{band_num}\">\n"
        ));
        xml.push_str(&format!("    <ColorInterp>{interp}</ColorInterp>\n"));
        for src in sources {
            let escaped = xml_escape(&src.relative_filename);
            xml.push_str("    <SimpleSource>\n");
            xml.push_str(&format!(
                "      <SourceFilename relativeToVRT=\"1\">{escaped}</SourceFilename>\n"
            ));
            xml.push_str(&format!("      <SourceBand>{band_num}</SourceBand>\n"));
            xml.push_str(&format!(
                "      <SourceProperties RasterXSize=\"{}\" RasterYSize=\"{}\" DataType=\"Byte\" BlockXSize=\"{BIGTIFF_TILE_SIZE}\" BlockYSize=\"{BIGTIFF_TILE_SIZE}\" />\n",
                src.src_width, src.src_height
            ));
            xml.push_str(&format!(
                "      <SrcRect xOff=\"0\" yOff=\"0\" xSize=\"{}\" ySize=\"{}\" />\n",
                src.src_width, src.src_height
            ));
            xml.push_str(&format!(
                "      <DstRect xOff=\"{}\" yOff=\"{}\" xSize=\"{}\" ySize=\"{}\" />\n",
                src.dst_x_off, src.dst_y_off, src.src_width, src.src_height
            ));
            xml.push_str("    </SimpleSource>\n");
        }
        xml.push_str("  </VRTRasterBand>\n");
    }

    if band_count == 3 && has_per_dataset_mask {
        xml.push_str("  <MaskBand>\n");
        xml.push_str("    <VRTRasterBand dataType=\"Byte\">\n");
        for src in sources {
            let escaped = xml_escape(&src.relative_filename);
            xml.push_str("      <SimpleSource>\n");
            xml.push_str(&format!(
                "        <SourceFilename relativeToVRT=\"1\">{escaped}</SourceFilename>\n"
            ));
            xml.push_str("        <SourceBand>mask,1</SourceBand>\n");
            xml.push_str(&format!(
                "        <SourceProperties RasterXSize=\"{}\" RasterYSize=\"{}\" DataType=\"Byte\" BlockXSize=\"{BIGTIFF_TILE_SIZE}\" BlockYSize=\"{BIGTIFF_TILE_SIZE}\" />\n",
                src.src_width, src.src_height
            ));
            xml.push_str(&format!(
                "        <SrcRect xOff=\"0\" yOff=\"0\" xSize=\"{}\" ySize=\"{}\" />\n",
                src.src_width, src.src_height
            ));
            xml.push_str(&format!(
                "        <DstRect xOff=\"{}\" yOff=\"{}\" xSize=\"{}\" ySize=\"{}\" />\n",
                src.dst_x_off, src.dst_y_off, src.src_width, src.src_height
            ));
            xml.push_str("      </SimpleSource>\n");
        }
        xml.push_str("    </VRTRasterBand>\n");
        xml.push_str("  </MaskBand>\n");
    }

    xml.push_str("</VRTDataset>\n");

    if let Some(parent) = vrt_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    let mut file = File::create(vrt_path)?;
    file.write_all(xml.as_bytes())?;
    file.flush()?;
    file.sync_all()?;
    Ok(())
}

fn xml_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disk_estimate_scales_with_compression_and_pyramids() {
        let est_deflate =
            estimate_bigtiff_bytes(10_000, BigTiffCompression::Deflate, false, 0).unwrap();
        let est_jpeg =
            estimate_bigtiff_bytes(10_000, BigTiffCompression::Jpeg75, false, 0).unwrap();
        let est_pyr = estimate_bigtiff_bytes(10_000, BigTiffCompression::Deflate, true, 0).unwrap();
        assert!(est_jpeg.estimated_output_bytes < est_deflate.estimated_output_bytes);
        assert!(est_pyr.estimated_output_bytes > est_deflate.estimated_output_bytes);
        assert_eq!(
            est_deflate.total_required_bytes,
            est_deflate.estimated_output_bytes + BIGTIFF_DISK_HEADROOM_BYTES
        );
    }

    #[test]
    fn plan_grid_split_partitions_exact_tile_boundaries() {
        let parts = plan_grid_split(100, 104, 200, 203, 512).unwrap();
        // 5x4 tiles split into 2x2-tile parts -> 3 cols x 2 rows = 6 parts.
        assert_eq!(parts.len(), 6);
        assert_eq!(parts[0].width, 512);
        assert_eq!(parts[0].height, 512);
        assert_eq!(parts[2].width, 256); // trailing single tile column
        assert_eq!(parts[2].dst_pixel_x, 1024);
        assert_eq!(parts[5].file_name("mosaic"), "mosaic_r1_c2.tif");
    }
}
