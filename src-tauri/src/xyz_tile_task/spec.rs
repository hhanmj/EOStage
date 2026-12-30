//! Typed specification, validation, SSRF/allowlist guards, and deterministic
//! resume fingerprinting for async XYZ / Wayback / NASA GIBS tile download tasks.

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::path::{Component, Path, PathBuf};

use insar_gis::{AoiClipMask, BigTiffCompression, BIGTIFF_DEFAULT_MAX_TILES};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::geodata_tools::wayback;
use crate::geodata_tools::{
    check_no_symlink_ancestors_io, extract_geojson_polygon_rings, is_gcj02_tile_source,
    normalize_xyz_overlay_source, resolve_xyz_output_crs, transform_rings_wgs84_to_gcj02,
    validate_custom_tile_headers, validate_optional_absolute_output_path, validate_wgs84_bbox,
    xyz_source_max_zoom,
};
use crate::xyz_tile_task::overlay::overlay_requires_tianditu_token;
use crate::xyz_tile_task::sources::{
    build_nasa_gibs_tile_url, is_nasa_gibs_source, nasa_gibs_max_zoom, nasa_gibs_provider_label,
    validate_nasa_gibs_date,
};

pub const XYZ_TILE_TASK_DATASET: &str = "xyz_tiles";
pub const XYZ_TILE_DEFAULT_CONCURRENCY: usize = 6;
pub const XYZ_TILE_MAX_CONCURRENCY: usize = 16;
pub const XYZ_TILE_DEFAULT_MAX_QPS: f64 = 24.0;
pub const XYZ_TILE_MAX_QPS_LIMIT: f64 = 128.0;
pub const XYZ_TILE_MAX_ZOOM_LIMIT: u32 = 22;

/// Maximum tiles for single-file pure-Rust BigTIFF before auto-upgrading to Grid Split + VRT.
pub const XYZ_SINGLE_BIGTIFF_MAX_TILES: u64 = BIGTIFF_DEFAULT_MAX_TILES;
/// Maximum tiles for Grid Auto-Split + VRT, PMTiles, MBTiles, RawFolder, ZIP.
pub const XYZ_GRID_SPLIT_MAX_TILES: u64 = 2_000_000;
/// Maximum pixel count for a single stitched PNG / JPG raster canvas (256 MiB RGBA).
pub const MAX_SINGLE_PNG_JPG_PIXELS: u64 = 64_000_000;
/// Maximum single-axis pixel dimension supported by JPEG baseline SOF0 (`u16::MAX`).
pub const MAX_JPEG_AXIS_PX: u64 = 65_535;
/// Maximum tiles for single stitched PNG / JPG raster exports (`64_000_000 / 65_536 = 976`).
pub const XYZ_SINGLE_IMAGE_MAX_TILES: u64 = MAX_SINGLE_PNG_JPG_PIXELS / (256 * 256);
/// Default max pixel dimension per sub-BigTIFF when auto-splitting above 500,000 tiles.
pub const XYZ_AUTO_GRID_SPLIT_DEFAULT_MAX_PX: u32 = 65_536;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum XyzExportFormat {
    #[default]
    #[serde(alias = "geotiff", alias = "tif", alias = "tiff")]
    Gtiff,
    Cog,
    Png,
    #[serde(alias = "jpeg")]
    Jpg,
    Envi,
    Vrt,
    Zip,
    #[serde(alias = "raw", alias = "folder", alias = "tiles", alias = "directory")]
    RawFolder,
    #[serde(alias = "pmtiles_v2", alias = "pmtiles_v3")]
    Pmtiles,
    Mbtiles,
}

impl XyzExportFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Gtiff => "gtiff",
            Self::Cog => "cog",
            Self::Png => "png",
            Self::Jpg => "jpg",
            Self::Envi => "envi",
            Self::Vrt => "vrt",
            Self::Zip => "zip",
            Self::RawFolder => "raw_folder",
            Self::Pmtiles => "pmtiles",
            Self::Mbtiles => "mbtiles",
        }
    }

    pub fn parse_alias(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "gtiff" | "geotiff" | "tif" | "tiff" => Ok(Self::Gtiff),
            "cog" => Ok(Self::Cog),
            "png" => Ok(Self::Png),
            "jpg" | "jpeg" => Ok(Self::Jpg),
            "envi" => Ok(Self::Envi),
            "vrt" => Ok(Self::Vrt),
            "zip" => Ok(Self::Zip),
            "raw_folder" | "raw" | "folder" | "tiles" | "directory" => Ok(Self::RawFolder),
            "pmtiles" | "pmtiles_v2" | "pmtiles_v3" => Ok(Self::Pmtiles),
            "mbtiles" => Ok(Self::Mbtiles),
            other => Err(format!(
                "XYZ_UNSUPPORTED_EXPORT_FORMAT: unsupported export_format '{other}' (expected gtiff | cog | png | jpg | envi | vrt | zip | raw_folder | pmtiles | mbtiles)"
            )),
        }
    }

    pub fn default_extension(self) -> Option<&'static str> {
        match self {
            Self::Gtiff | Self::Cog => Some("tif"),
            Self::Png => Some("png"),
            Self::Jpg => Some("jpg"),
            Self::Envi => Some("bin"),
            Self::Vrt => Some("vrt"),
            Self::Zip => Some("zip"),
            Self::RawFolder => None,
            Self::Pmtiles => Some("pmtiles"),
            Self::Mbtiles => Some("mbtiles"),
        }
    }

    /// True for raster/mosaic formats stitched per zoom grid.
    pub fn is_raster_mosaic(self) -> bool {
        matches!(
            self,
            Self::Gtiff | Self::Cog | Self::Png | Self::Jpg | Self::Envi | Self::Vrt
        )
    }

    /// True for streaming tile container formats (`pmtiles`, `mbtiles`, `raw_folder`).
    pub fn is_streaming_container(self) -> bool {
        matches!(self, Self::Pmtiles | Self::Mbtiles | Self::RawFolder)
    }
}

fn default_resume_true() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct XyzTileTaskSpec {
    pub source_key: String,
    #[serde(default)]
    pub wayback_release: Option<String>,
    #[serde(default)]
    pub custom_url_template: Option<String>,
    pub bbox: [f64; 4],
    #[serde(default)]
    pub aoi_polygon_rings: Option<Vec<Vec<[f64; 2]>>>,
    #[serde(default)]
    pub aoi_geojson: Option<serde_json::Value>,
    pub zoom_levels: Vec<u32>,
    pub export_format: XyzExportFormat,
    pub output_dir: String,
    #[serde(default)]
    pub output_name: Option<String>,
    #[serde(default)]
    pub max_qps: Option<f64>,
    #[serde(default)]
    pub concurrency: Option<usize>,
    #[serde(default = "default_resume_true")]
    pub resume: bool,
    #[serde(default)]
    pub custom_headers: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub compression: BigTiffCompression,
    #[serde(default)]
    pub build_pyramids: Option<bool>,
    #[serde(default)]
    pub output_crs: Option<String>,
    #[serde(default)]
    pub overlay_source: Option<String>,
    #[serde(default)]
    pub rectify_gcj02: Option<bool>,
    #[serde(default)]
    pub coord_sys_override: Option<String>,
    #[serde(default)]
    pub grid_split_max_px: Option<u32>,
    #[serde(default)]
    pub allow_missing_tiles: bool,
    #[serde(default)]
    pub date: Option<String>,
    #[serde(default)]
    pub repair_missing_only: bool,
    #[serde(default)]
    pub tile_cache_dir: Option<String>,
    #[serde(skip)]
    pub(crate) allow_loopback_for_test: bool,
}

impl Default for XyzTileTaskSpec {
    fn default() -> Self {
        Self {
            source_key: String::new(),
            wayback_release: None,
            custom_url_template: None,
            bbox: [0.0, 0.0, 0.0, 0.0],
            aoi_polygon_rings: None,
            aoi_geojson: None,
            zoom_levels: Vec::new(),
            export_format: XyzExportFormat::Gtiff,
            output_dir: String::new(),
            output_name: None,
            max_qps: None,
            concurrency: None,
            resume: true,
            custom_headers: None,
            display_name: None,
            compression: BigTiffCompression::Deflate,
            build_pyramids: None,
            output_crs: None,
            overlay_source: None,
            rectify_gcj02: None,
            coord_sys_override: None,
            grid_split_max_px: None,
            allow_missing_tiles: false,
            date: None,
            repair_missing_only: false,
            tile_cache_dir: None,
            allow_loopback_for_test: false,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ResolvedXyzTileSpec {
    pub raw_spec: XyzTileTaskSpec,
    pub effective_source_key: String,
    pub custom_url_template: String,
    /// Active tile-fetch bbox (GCJ-02 shifted when `is_gcj02` is true, WGS84 otherwise).
    pub bbox: [f64; 4],
    /// Original validated WGS84 bbox before any GCJ-02 shift.
    pub wgs84_bbox: [f64; 4],
    /// Active tile-fetch polygon rings (GCJ-02 shifted when `is_gcj02` is true, WGS84 otherwise).
    pub polygon_rings: Option<Vec<Vec<[f64; 2]>>>,
    /// Original validated WGS84 polygon rings.
    pub wgs84_polygon_rings: Option<Vec<Vec<[f64; 2]>>>,
    /// Structured `(exterior, holes)` polygons in active tile-fetch CRS (GCJ-02 when `is_gcj02`, WGS84 otherwise).
    pub aoi_polygons: Option<Vec<PolygonRingsWithHoles>>,
    /// Structured `(exterior, holes)` polygons in original validated WGS84 CRS.
    pub wgs84_aoi_polygons: Option<Vec<PolygonRingsWithHoles>>,
    /// Preserved raw GeoJSON AOI geometry (MultiPolygon + inner holes).
    pub aoi_geojson: Option<serde_json::Value>,
    pub zoom_levels: Vec<u32>,
    pub export_format: XyzExportFormat,
    pub output_dir: PathBuf,
    pub output_path: PathBuf,
    pub tile_cache_dir: PathBuf,
    pub max_qps: f64,
    pub concurrency: usize,
    pub resume: bool,
    pub validated_headers: Vec<(String, String)>,
    pub display_name: String,
    pub resume_fingerprint: String,
    pub is_gcj02: bool,
    pub rectify_gcj02: bool,
    pub coord_sys_override: Option<String>,
    pub compression: BigTiffCompression,
    pub build_pyramids: bool,
    pub output_crs: String,
    pub overlay_source: Option<String>,
    pub grid_split_max_px: Option<u32>,
    pub allow_missing_tiles: bool,
    pub date: String,
    pub repair_missing_only: bool,
    pub requires_native_gis: bool,
    pub allow_loopback_for_test: bool,
}

impl ResolvedXyzTileSpec {
    /// Build a pure-Rust `EPSG:3857` `AoiClipMask` preserving MultiPolygons and
    /// interior holes from `aoi_geojson` (preferred) or `polygon_rings`.
    pub fn build_aoi_clip_mask(&self) -> Result<Option<AoiClipMask>, String> {
        let apply_gcj_shift = self.is_gcj02 && !self.rectify_gcj02;
        if let Some(ref gj) = self.aoi_geojson {
            if !apply_gcj_shift {
                return AoiClipMask::from_geojson(gj)
                    .map(Some)
                    .map_err(|e| format!("XYZ_INVALID_AOI_GEOJSON: {e}"));
            }
            if let Some(ref polys) = self.aoi_polygons {
                if polys.is_empty() {
                    return Ok(None);
                }
                return AoiClipMask::from_lonlat_polygons(polys)
                    .map(Some)
                    .map_err(|e| format!("XYZ_INVALID_AOI_GEOJSON: {e}"));
            }
            return Ok(None);
        }

        let polys_opt = if apply_gcj_shift {
            self.aoi_polygons.as_ref()
        } else {
            self.wgs84_aoi_polygons.as_ref()
        };
        if let Some(polys) = polys_opt {
            if polys.is_empty() {
                return Ok(None);
            }
            return AoiClipMask::from_lonlat_polygons(polys)
                .map(Some)
                .map_err(|e| format!("XYZ_INVALID_AOI_RINGS: {e}"));
        }
        Ok(None)
    }

    /// True if either the primary tile source or the overlay source requires a Tianditu token.
    pub fn requires_tianditu_token(&self) -> bool {
        is_tianditu_source_spec(&self.effective_source_key, &self.custom_url_template)
            || self
                .overlay_source
                .as_deref()
                .is_some_and(overlay_requires_tianditu_token)
    }

    /// True when the task should run through the unified `tiles.sqlite`-backed
    /// pipeline instead of direct single-pass container streaming.
    pub fn uses_sqlite_tile_cache(&self) -> bool {
        !self.export_format.is_streaming_container()
            || self.overlay_source.is_some()
            || self.rectify_gcj02
    }
}

impl XyzTileTaskSpec {
    pub fn validate_and_resolve(&self) -> Result<ResolvedXyzTileSpec, String> {
        let allow_loopback = cfg!(test) && self.allow_loopback_for_test;
        let bbox = validate_wgs84_bbox(self.bbox)?;

        // Resolve source key (including optional explicit wayback_release).
        let raw_source = self.source_key.trim();
        let effective_source_key = if let Some(rel) = self
            .wayback_release
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if wayback::parse_wayback_version_id(raw_source).is_some() {
                raw_source.to_owned()
            } else if rel.chars().all(|c| c.is_ascii_digit()) {
                format!("wayback_{rel}")
            } else if wayback::parse_wayback_version_id(rel).is_some() {
                rel.to_owned()
            } else {
                return Err(format!(
                    "XYZ_INVALID_WAYBACK_RELEASE: wayback_release '{rel}' must be a numeric release ID"
                ));
            }
        } else if raw_source.is_empty() {
            return Err("XYZ_MISSING_SOURCE_KEY: source_key must not be empty".to_owned());
        } else {
            raw_source.to_owned()
        };

        // Strict source key allowlist: reject bare 'esri_wayback' without
        // wayback_release and reject unknown source keys instead of silently
        // falling back to a default imagery source.
        if !is_known_source_key(&effective_source_key) {
            return Err(format!(
                "XYZ_UNKNOWN_SOURCE_KEY: unsupported source_key '{effective_source_key}' (use a supported built-in key, 'wayback_<release_id>', or 'custom' with custom_url_template)"
            ));
        }

        // Validate custom URL template when custom source or explicitly provided.
        let is_custom = is_custom_xyz_source_key(&effective_source_key);
        let custom_url_template = match self
            .custom_url_template
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(tpl) => validate_custom_url_template(tpl, allow_loopback)?,
            None if is_custom => {
                return Err(
                    "XYZ_MISSING_CUSTOM_TEMPLATE: custom_url_template is required for custom XYZ sources"
                        .to_owned(),
                );
            }
            None => String::new(),
        };

        // Validate NASA GIBS date when targeting a NASA GIBS dated layer.
        let resolved_date = if is_nasa_gibs_source(&effective_source_key) {
            validate_nasa_gibs_date(self.date.as_deref())?
        } else {
            self.date
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("default")
                .to_owned()
        };

        // Validate zoom levels.
        if self.zoom_levels.is_empty() {
            return Err("XYZ_EMPTY_ZOOM_LEVELS: at least one zoom level is required".to_owned());
        }
        let max_source_zoom = if is_custom {
            XYZ_TILE_MAX_ZOOM_LIMIT
        } else {
            effective_xyz_source_max_zoom(&effective_source_key).min(XYZ_TILE_MAX_ZOOM_LIMIT)
        };
        let mut zoom_levels = self.zoom_levels.clone();
        zoom_levels.sort_unstable();
        zoom_levels.dedup();
        for &z in &zoom_levels {
            if z > max_source_zoom {
                return Err(format!(
                    "XYZ_ZOOM_OUT_OF_RANGE: zoom level {z} exceeds maximum {max_source_zoom} for source '{effective_source_key}'"
                ));
            }
        }
        if self.export_format.is_raster_mosaic() && zoom_levels.len() > 1 {
            return Err(format!(
                "XYZ_MULTI_ZOOM_NOT_SUPPORTED_FOR_RASTER: raster mosaic format '{}' requires exactly one zoom level (got {}); use pmtiles, mbtiles, raw_folder, or zip for multi-zoom exports",
                self.export_format.as_str(),
                zoom_levels.len()
            ));
        }

        // Validate output CRS and overlay source via geodata_tools canonical validators.
        let output_crs = resolve_xyz_output_crs(self.output_crs.as_deref(), bbox)?;
        let overlay_source = normalize_xyz_overlay_source(self.overlay_source.as_deref())?;

        // Validate optional grid_split_max_px.
        if let Some(max_px) = self.grid_split_max_px {
            if max_px < 256 {
                return Err(format!(
                    "XYZ_INVALID_GRID_SPLIT_MAX_PX: grid_split_max_px ({max_px}) must be >= 256"
                ));
            }
        }

        // Validate output directory (absolute, no `..`, no symlink ancestors).
        let out_dir_trimmed = self.output_dir.trim();
        if out_dir_trimmed.is_empty() {
            return Err("XYZ_MISSING_OUTPUT_DIR: output_dir must not be empty".to_owned());
        }
        validate_optional_absolute_output_path(Some(out_dir_trimmed), "XYZ_TILE_OUTPUT_DIR")?;
        let output_dir = PathBuf::from(out_dir_trimmed);
        if output_dir
            .components()
            .any(|c| matches!(c, Component::ParentDir))
        {
            return Err("XYZ_INVALID_OUTPUT_DIR: output_dir must not contain '..'".to_owned());
        }
        if output_dir.exists() {
            let meta = std::fs::symlink_metadata(&output_dir).map_err(|err| {
                format!("XYZ_OUTPUT_DIR_METADATA_FAILED: cannot inspect output_dir: {err}")
            })?;
            if meta.file_type().is_symlink() {
                return Err("XYZ_OUTPUT_DIR_SYMLINK: output_dir must not be a symlink".to_owned());
            }
            if !meta.is_dir() {
                return Err("XYZ_OUTPUT_DIR_NOT_DIR: output_dir must be a directory".to_owned());
            }
        }
        check_no_symlink_ancestors_io(&output_dir.join("probe.tmp"), "XYZ_TILE_OUTPUT_DIR")?;

        // Validate custom HTTP headers.
        let (raw_headers, _header_names) =
            validate_custom_tile_headers(self.custom_headers.as_ref())?;
        let mut validated_headers = Vec::with_capacity(raw_headers.len());
        for (name, value) in raw_headers {
            let val_str = value.to_str().map_err(|e| {
                format!(
                    "XYZ_INVALID_HEADER_VALUE: header '{}' is not valid ASCII: {e}",
                    name.as_str()
                )
            })?;
            validated_headers.push((name.as_str().to_owned(), val_str.to_owned()));
        }

        // Validate rate limit and concurrency.
        let max_qps = match self.max_qps {
            Some(qps) if qps.is_finite() && qps > 0.0 => qps.clamp(0.5, XYZ_TILE_MAX_QPS_LIMIT),
            Some(_) => {
                return Err(
                    "XYZ_INVALID_MAX_QPS: max_qps must be a finite positive number".to_owned(),
                );
            }
            None => XYZ_TILE_DEFAULT_MAX_QPS,
        };
        let concurrency = self
            .concurrency
            .unwrap_or(XYZ_TILE_DEFAULT_CONCURRENCY)
            .clamp(1, XYZ_TILE_MAX_CONCURRENCY);

        // Validate `coord_sys_override` (`"wgs84"` | `"gcj02"`).
        // When `"wgs84"`, explicitly suppress auto-detected GCJ-02 bbox/polygon
        // shifting and rectification even on amap/autonavi/qq custom hosts.
        let coord_sys_override = match self
            .coord_sys_override
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            None => None,
            Some(raw) if raw.eq_ignore_ascii_case("wgs84") => Some("wgs84".to_owned()),
            Some(raw) if raw.eq_ignore_ascii_case("gcj02") => Some("gcj02".to_owned()),
            Some(other) => {
                return Err(format!(
                    "XYZ_INVALID_COORD_SYS_OVERRIDE: unsupported coord_sys_override '{other}' (expected 'wgs84' or 'gcj02')"
                ));
            }
        };

        let gcj02_probe_url = if custom_url_template.is_empty() {
            String::new()
        } else {
            substitute_sample_template(&custom_url_template)
        };
        let is_gcj02 = match coord_sys_override.as_deref() {
            Some("wgs84") => false,
            Some("gcj02") => true,
            _ => {
                is_gcj02_tile_source(&effective_source_key, &gcj02_probe_url)
                    || is_additional_gcj02_custom_host(&effective_source_key, &gcj02_probe_url)
            }
        };
        let rectify_gcj02 = if is_gcj02 {
            self.rectify_gcj02.unwrap_or(true)
        } else {
            false
        };

        let build_pyramids = self.build_pyramids.unwrap_or(matches!(
            self.export_format,
            XyzExportFormat::Gtiff | XyzExportFormat::Cog
        ));

        let requires_native_gis = matches!(
            self.export_format,
            XyzExportFormat::Cog | XyzExportFormat::Envi
        ) || !output_crs.eq_ignore_ascii_case("EPSG:3857")
            || (is_gcj02 && rectify_gcj02);

        // Eagerly validate GeoJSON AOI when provided so malformed or
        // non-polygonal GeoJSON (Point, LineString, empty FeatureCollection)
        // fails fast before task creation or network I/O.
        let geojson_polygons = if let Some(gj) = &self.aoi_geojson {
            let raw_gj_rings = extract_geojson_polygon_rings(gj);
            for ring in &raw_gj_rings {
                for &[lon, lat] in ring {
                    if !lon.is_finite()
                        || !lat.is_finite()
                        || !(-180.0..=180.0).contains(&lon)
                        || !(-90.0..=90.0).contains(&lat)
                    {
                        return Err(
                            "XYZ_INVALID_POLYGON_COORD: GeoJSON polygon vertices must be finite WGS84 coordinates"
                                .to_owned(),
                        );
                    }
                }
            }
            AoiClipMask::from_geojson(gj).map_err(|e| format!("XYZ_INVALID_AOI_GEOJSON: {e}"))?;
            let polys = extract_geojson_polygons_with_holes(gj);
            if polys.is_empty() {
                return Err(
                    "XYZ_INVALID_AOI_GEOJSON: GeoJSON AOI must contain at least one valid Polygon or MultiPolygon"
                        .to_owned(),
                );
            }
            for (ext, holes) in &polys {
                for ring in std::iter::once(ext).chain(holes.iter()) {
                    for &[lon, lat] in ring {
                        if !lon.is_finite()
                            || !lat.is_finite()
                            || !(-180.0..=180.0).contains(&lon)
                            || !(-90.0..=90.0).contains(&lat)
                        {
                            return Err(
                                "XYZ_INVALID_POLYGON_COORD: GeoJSON polygon vertices must be finite WGS84 coordinates"
                                    .to_owned(),
                            );
                        }
                    }
                }
            }
            Some(polys)
        } else {
            None
        };

        // Extract, validate finite coordinates, and optionally transform AOI
        // polygons/rings and bbox into GCJ-02 so cursor bbox and polygons share
        // the exact same CRS.
        let (wgs84_aoi_polygons, raw_rings) = if let Some(polys) = geojson_polygons {
            let mut flat = Vec::new();
            for (ext, holes) in &polys {
                flat.push(ext.clone());
                flat.extend(holes.iter().cloned());
            }
            (Some(polys), Some(flat))
        } else if let Some(rings) = &self.aoi_polygon_rings {
            for ring in rings {
                for &[lon, lat] in ring {
                    if !lon.is_finite()
                        || !lat.is_finite()
                        || !(-180.0..=180.0).contains(&lon)
                        || !(-90.0..=90.0).contains(&lat)
                    {
                        return Err(
                            "XYZ_INVALID_POLYGON_COORD: polygon vertices must be finite WGS84 coordinates"
                                .to_owned(),
                        );
                    }
                }
            }
            let filtered: Vec<Vec<[f64; 2]>> =
                rings.iter().filter(|r| r.len() >= 3).cloned().collect();
            if filtered.is_empty() {
                (None, None)
            } else {
                let polys = vec![(filtered[0].clone(), filtered[1..].to_vec())];
                (Some(polys), Some(filtered))
            }
        } else {
            (None, None)
        };
        let resolved_bbox = if is_gcj02 {
            bbox_wgs84_to_gcj02(bbox)
        } else {
            bbox
        };
        let aoi_polygons = wgs84_aoi_polygons.as_ref().map(|polys| {
            if is_gcj02 {
                polys
                    .iter()
                    .map(|(ext, holes)| {
                        let s_ext = transform_rings_wgs84_to_gcj02(std::slice::from_ref(ext))
                            .into_iter()
                            .next()
                            .unwrap_or_default();
                        let s_holes = transform_rings_wgs84_to_gcj02(holes);
                        (s_ext, s_holes)
                    })
                    .collect()
            } else {
                polys.clone()
            }
        });
        let polygon_rings = raw_rings.as_ref().map(|rings| {
            if is_gcj02 {
                transform_rings_wgs84_to_gcj02(rings)
            } else {
                rings.clone()
            }
        });

        // Preflight exact stitched canvas dimensions for single-image PNG / JPG
        // exports against the 64M-pixel budget and JPEG 65,535-px axis ceiling.
        if matches!(
            self.export_format,
            XyzExportFormat::Png | XyzExportFormat::Jpg
        ) {
            let out_bbox = if is_gcj02 && !rectify_gcj02 {
                resolved_bbox
            } else {
                bbox
            };
            for &z in &zoom_levels {
                let (x_min, x_max, y_min, y_max) =
                    crate::xyz_tile_task::cursor::zoom_tile_range(out_bbox, z);
                let tiles_x = u64::from(x_max - x_min) + 1;
                let tiles_y = u64::from(y_max - y_min) + 1;
                let width_u64 = tiles_x.saturating_mul(insar_gis::BIGTIFF_TILE_SIZE as u64);
                let height_u64 = tiles_y.saturating_mul(insar_gis::BIGTIFF_TILE_SIZE as u64);
                if self.export_format == XyzExportFormat::Jpg
                    && (width_u64 > MAX_JPEG_AXIS_PX || height_u64 > MAX_JPEG_AXIS_PX)
                {
                    return Err(format!(
                        "XYZ_IMAGE_CANVAS_TOO_LARGE: JPEG export dimensions {width_u64}x{height_u64} exceed JPEG single-axis limit ({MAX_JPEG_AXIS_PX} px); use GeoTIFF (gtiff BigTIFF) for large areas"
                    ));
                }
                let total_px = width_u64.saturating_mul(height_u64);
                if total_px == 0 || total_px > MAX_SINGLE_PNG_JPG_PIXELS {
                    return Err(format!(
                        "XYZ_IMAGE_CANVAS_TOO_LARGE: stitched {width_u64}x{height_u64} ({total_px} px) exceeds safe single PNG/JPG canvas budget ({MAX_SINGLE_PNG_JPG_PIXELS} px); use GeoTIFF (gtiff BigTIFF) for large areas"
                    ));
                }
            }
        }

        let resume_fingerprint = compute_resume_fingerprint_extended(
            &effective_source_key,
            &custom_url_template,
            resolved_bbox,
            polygon_rings.as_deref(),
            &zoom_levels,
            self.export_format,
            self.compression,
            build_pyramids,
            &output_crs,
            overlay_source.as_deref(),
            rectify_gcj02,
            coord_sys_override.as_deref(),
            self.grid_split_max_px,
            &resolved_date,
        );

        let default_stem = format!(
            "{}_z{}-z{}_{}",
            sanitize_output_stem(&effective_source_key),
            zoom_levels.first().copied().unwrap_or(0),
            zoom_levels.last().copied().unwrap_or(0),
            &resume_fingerprint[..10]
        );
        let stem = self
            .output_name
            .as_deref()
            .map(sanitize_output_stem)
            .filter(|s| !s.is_empty())
            .unwrap_or(default_stem);

        let effective_ext =
            if self.export_format == XyzExportFormat::Gtiff && self.grid_split_max_px.is_some() {
                Some("vrt")
            } else {
                self.export_format.default_extension()
            };
        let output_path = match effective_ext {
            Some(ext) => {
                let suffix = format!(".{ext}");
                if stem.to_ascii_lowercase().ends_with(&suffix) {
                    output_dir.join(&stem)
                } else {
                    output_dir.join(format!("{stem}{suffix}"))
                }
            }
            None => output_dir.join(&stem),
        };

        // Validate optional explicit tile_cache_dir or default inside output_dir.
        // Namespace the default cache directory by BOTH resume fingerprint and
        // normalized output filename so distinct output targets in the same
        // output_dir never share or wipe each other's live `tiles.sqlite`.
        let tile_cache_dir = if let Some(raw_cache) = self
            .tile_cache_dir
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            validate_optional_absolute_output_path(Some(raw_cache), "XYZ_TILE_CACHE_DIR")?;
            let path = PathBuf::from(raw_cache);
            if path.components().any(|c| matches!(c, Component::ParentDir)) {
                return Err(
                    "XYZ_INVALID_CACHE_DIR: tile_cache_dir must not contain '..'".to_owned(),
                );
            }
            check_no_symlink_ancestors_io(&path.join("probe.tmp"), "XYZ_TILE_CACHE_DIR")?;
            path
        } else {
            let cache_key = compute_tile_cache_dir_key(&resume_fingerprint, &output_path);
            output_dir.join(".eostage_tile_cache").join(cache_key)
        };

        let display_name = self
            .display_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| {
                let z_min = zoom_levels.first().copied().unwrap_or(0);
                let z_max = zoom_levels.last().copied().unwrap_or(0);
                format!(
                    "XYZ {} (Z{}-Z{}, {})",
                    effective_source_key,
                    z_min,
                    z_max,
                    self.export_format.as_str()
                )
            });

        Ok(ResolvedXyzTileSpec {
            raw_spec: self.clone(),
            effective_source_key,
            custom_url_template,
            bbox: resolved_bbox,
            wgs84_bbox: bbox,
            polygon_rings,
            wgs84_polygon_rings: raw_rings,
            aoi_polygons,
            wgs84_aoi_polygons,
            aoi_geojson: self.aoi_geojson.clone(),
            zoom_levels,
            export_format: self.export_format,
            output_dir,
            output_path,
            tile_cache_dir,
            max_qps,
            concurrency,
            resume: self.resume,
            validated_headers,
            display_name,
            resume_fingerprint,
            is_gcj02,
            rectify_gcj02,
            coord_sys_override,
            compression: self.compression,
            build_pyramids,
            output_crs,
            overlay_source,
            grid_split_max_px: self.grid_split_max_px,
            allow_missing_tiles: self.allow_missing_tiles,
            date: resolved_date,
            repair_missing_only: self.repair_missing_only,
            requires_native_gis,
            allow_loopback_for_test: allow_loopback,
        })
    }
}

fn is_additional_gcj02_custom_host(source_key: &str, sample_url: &str) -> bool {
    if !is_custom_xyz_source_key(source_key) || sample_url.is_empty() {
        return false;
    }
    if let Ok(parsed) = reqwest::Url::parse(sample_url.trim()) {
        if let Some(host) = parsed.host_str() {
            let norm = host.trim_end_matches('.').to_ascii_lowercase();
            return norm == "qq.com"
                || norm.ends_with(".qq.com")
                || norm == "gtimg.com"
                || norm.ends_with(".gtimg.com");
        }
    }
    false
}

pub type PolygonRingsWithHoles = (Vec<[f64; 2]>, Vec<Vec<[f64; 2]>>);

/// Extract polygon rings preserving `(exterior_ring, Vec<interior_hole_ring>)`
/// from GeoJSON `Polygon`, `MultiPolygon`, `Feature`, or `FeatureCollection`.
fn extract_geojson_polygons_with_holes(val: &serde_json::Value) -> Vec<PolygonRingsWithHoles> {
    let mut out = Vec::new();
    collect_geojson_polygons_with_holes(val, &mut out);
    out
}

fn collect_geojson_polygons_with_holes(
    val: &serde_json::Value,
    out: &mut Vec<PolygonRingsWithHoles>,
) {
    let Some(obj) = val.as_object() else {
        return;
    };
    let kind = obj.get("type").and_then(|v| v.as_str()).unwrap_or("");
    match kind {
        "FeatureCollection" => {
            if let Some(features) = obj.get("features").and_then(|v| v.as_array()) {
                for feat in features {
                    collect_geojson_polygons_with_holes(feat, out);
                }
            }
        }
        "Feature" => {
            if let Some(geom) = obj.get("geometry") {
                collect_geojson_polygons_with_holes(geom, out);
            }
        }
        "GeometryCollection" => {
            if let Some(geoms) = obj.get("geometries").and_then(|v| v.as_array()) {
                for geom in geoms {
                    collect_geojson_polygons_with_holes(geom, out);
                }
            }
        }
        "Polygon" => {
            if let Some(rings_arr) = obj.get("coordinates").and_then(|v| v.as_array()) {
                push_polygon_rings_array(rings_arr, out);
            }
        }
        "MultiPolygon" => {
            if let Some(polys_arr) = obj.get("coordinates").and_then(|v| v.as_array()) {
                for poly_val in polys_arr {
                    if let Some(rings_arr) = poly_val.as_array() {
                        push_polygon_rings_array(rings_arr, out);
                    }
                }
            }
        }
        _ => {}
    }
}

fn push_polygon_rings_array(rings_arr: &[serde_json::Value], out: &mut Vec<PolygonRingsWithHoles>) {
    let mut parsed_rings: Vec<Vec<[f64; 2]>> = Vec::with_capacity(rings_arr.len());
    for ring_val in rings_arr {
        let Some(pts_arr) = ring_val.as_array() else {
            continue;
        };
        let mut ring = Vec::with_capacity(pts_arr.len());
        for pt in pts_arr {
            if let Some(arr) = pt.as_array() {
                if let (Some(lon), Some(lat)) = (
                    arr.first().and_then(|v| v.as_f64()),
                    arr.get(1).and_then(|v| v.as_f64()),
                ) {
                    if lon.is_finite() && lat.is_finite() {
                        ring.push([lon, lat]);
                    }
                }
            }
        }
        if ring.len() >= 3 {
            parsed_rings.push(ring);
        }
    }
    if let Some((ext, holes)) = parsed_rings.split_first() {
        out.push((ext.clone(), holes.to_vec()));
    }
}

pub fn validate_custom_url_template(raw: &str, allow_loopback: bool) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 2048 {
        return Err(
            "XYZ_INVALID_CUSTOM_TEMPLATE: URL template must be between 1 and 2048 characters"
                .to_owned(),
        );
    }
    let has_xyz = (trimmed.contains("{z}") || trimmed.contains("{Z}"))
        && (trimmed.contains("{x}") || trimmed.contains("{X}"))
        && (trimmed.contains("{y}")
            || trimmed.contains("{Y}")
            || trimmed.contains("{-y}")
            || trimmed.contains("{-Y}"));
    let has_quadkey = trimmed.contains("{q}") || trimmed.contains("{Q}");
    if !has_xyz && !has_quadkey {
        return Err(
            "XYZ_INVALID_CUSTOM_TEMPLATE: URL template must contain {z}/{x}/{y} (or {-y}) or {q} placeholders"
                .to_owned(),
        );
    }

    let sample = substitute_sample_template(trimmed);
    let parsed = reqwest::Url::parse(&sample)
        .map_err(|err| format!("XYZ_INVALID_CUSTOM_TEMPLATE: invalid URL template: {err}"))?;

    validate_url_ssrf(&parsed, allow_loopback)?;
    Ok(trimmed.to_owned())
}

pub fn validate_url_ssrf(url: &reqwest::Url, allow_loopback: bool) -> Result<(), String> {
    match url.scheme() {
        "https" | "http" => {}
        other => {
            return Err(format!(
                "XYZ_SSRF_BLOCKED_SCHEME: unsupported URL scheme '{other}'"
            ));
        }
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(
            "XYZ_SSRF_EMBEDDED_CREDENTIALS: URL must not contain embedded userinfo credentials"
                .to_owned(),
        );
    }
    let host = url
        .host_str()
        .ok_or_else(|| "XYZ_SSRF_MISSING_HOST: URL must include a host".to_owned())?;
    validate_host_ssrf(host, allow_loopback)
}

pub fn validate_host_ssrf(host: &str, allow_loopback: bool) -> Result<(), String> {
    let clean = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    if clean.is_empty() {
        return Err("XYZ_SSRF_MISSING_HOST: host must not be empty".to_owned());
    }
    if let Ok(ip) = clean.parse::<IpAddr>() {
        if is_blocked_ip(ip, allow_loopback) {
            return Err(format!(
                "XYZ_SSRF_BLOCKED_IP: host IP '{clean}' is not permitted"
            ));
        }
        return Ok(());
    }
    if clean == "localhost" || clean.ends_with(".localhost") {
        if allow_loopback {
            return Ok(());
        }
        return Err(format!(
            "XYZ_SSRF_BLOCKED_HOST: loopback host '{clean}' is not permitted"
        ));
    }
    if clean.ends_with(".local")
        || clean.ends_with(".internal")
        || clean.ends_with(".arpa")
        || clean == "metadata.google.internal"
    {
        return Err(format!(
            "XYZ_SSRF_BLOCKED_HOST: internal host '{clean}' is not permitted"
        ));
    }
    Ok(())
}

/// Single source of truth for custom XYZ/TMS source keys (case-insensitive).
pub fn is_custom_xyz_source_key(source_key: &str) -> bool {
    matches!(
        source_key.trim().to_ascii_lowercase().as_str(),
        "custom" | "custom_xyz" | "custom_tms"
    )
}

pub fn is_tun_fake_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            a == 198 && (b == 18 || b == 19)
        }
        IpAddr::V6(v6) => v6.to_ipv4_mapped().is_some_and(|v4| {
            let [a, b, ..] = v4.octets();
            a == 198 && (b == 18 || b == 19)
        }),
    }
}

pub fn is_blocked_ip(ip: IpAddr, allow_loopback: bool) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            if v4.is_loopback() {
                return !allow_loopback;
            }
            let octets = v4.octets();
            v4.is_private()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_unspecified()
                || v4.is_multicast()
                || (octets[0] == 100 && (octets[1] & 0b1100_0000) == 64)
                || (octets[0] == 198 && (octets[1] == 18 || octets[1] == 19))
                || octets[0] >= 240
                || octets[0] == 0
        }
        IpAddr::V6(v6) => {
            if v6.is_loopback() {
                return !allow_loopback;
            }
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_blocked_ip(IpAddr::V4(mapped), allow_loopback);
            }
            let segs = v6.segments();
            let seg0 = segs[0];
            let is_unique_local = (seg0 & 0xfe00) == 0xfc00;
            let is_link_local = (seg0 & 0xffc0) == 0xfe80;
            let is_nat64 = segs[0] == 0x0064
                && segs[1] == 0xff9b
                && (segs[2] == 1 || (segs[2] == 0 && segs[3] == 0 && segs[4] == 0 && segs[5] == 0));
            let is_6to4 = seg0 == 0x2002;
            let is_ipv4_compat = segs[0] == 0
                && segs[1] == 0
                && segs[2] == 0
                && segs[3] == 0
                && segs[4] == 0
                && segs[5] == 0;
            v6.is_unspecified()
                || v6.is_multicast()
                || is_unique_local
                || is_link_local
                || is_nat64
                || is_6to4
                || is_ipv4_compat
        }
    }
}

pub fn sanitize_output_stem(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(96));
    let mut prev_underscore = false;
    for ch in raw.trim().chars() {
        let ok = ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.');
        if ok {
            out.push(ch);
            prev_underscore = false;
        } else if !prev_underscore {
            out.push('_');
            prev_underscore = true;
        }
        if out.len() >= 96 {
            break;
        }
    }
    let trimmed = out.trim_matches(|c| c == '_' || c == '.');
    if trimmed.is_empty() {
        return String::new();
    }
    let base_before_dot = trimmed.split('.').next().unwrap_or(trimmed);
    if is_windows_reserved_device_name(base_before_dot) {
        return format!("xyz_{trimmed}");
    }
    trimmed.to_owned()
}

fn is_windows_reserved_device_name(stem: &str) -> bool {
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

pub fn substitute_sample_template(trimmed: &str) -> String {
    trimmed
        .replace("{s}", "a")
        .replace("{S}", "a")
        .replace("{z}", "1")
        .replace("{Z}", "1")
        .replace("{x}", "1")
        .replace("{X}", "1")
        .replace("{-y}", "1")
        .replace("{-Y}", "1")
        .replace("{y}", "1")
        .replace("{Y}", "1")
        .replace("{q}", "0")
        .replace("{Q}", "0")
        .replace("{tk}", "sample")
        .replace("{token}", "sample")
}

pub fn bbox_wgs84_to_gcj02(bbox: [f64; 4]) -> [f64; 4] {
    let [west, south, east, north] = bbox;
    let mid_lon = (west + east) * 0.5;
    let mid_lat = (south + north) * 0.5;
    let samples = [
        (west, south),
        (east, south),
        (east, north),
        (west, north),
        (mid_lon, south),
        (mid_lon, north),
        (west, mid_lat),
        (east, mid_lat),
    ];
    let mut out_w = f64::INFINITY;
    let mut out_s = f64::INFINITY;
    let mut out_e = f64::NEG_INFINITY;
    let mut out_n = f64::NEG_INFINITY;
    for (lon, lat) in samples {
        let (glon, glat) = insar_gis::transform_coord_pair(
            lon,
            lat,
            insar_gis::LbsCoordSys::Wgs84,
            insar_gis::LbsCoordSys::Gcj02,
        );
        if glon.is_finite() && glat.is_finite() {
            out_w = out_w.min(glon);
            out_e = out_e.max(glon);
            out_s = out_s.min(glat);
            out_n = out_n.max(glat);
        }
    }
    if out_w.is_finite() && out_s.is_finite() && out_e.is_finite() && out_n.is_finite() {
        [
            out_w.clamp(-180.0, 180.0),
            out_s.clamp(-85.051_128_779_806_6, 85.051_128_779_806_6),
            out_e.clamp(-180.0, 180.0),
            out_n.clamp(-85.051_128_779_806_6, 85.051_128_779_806_6),
        ]
    } else {
        bbox
    }
}

pub fn is_known_source_key(source_key: &str) -> bool {
    if wayback::parse_wayback_version_id(source_key).is_some() {
        return true;
    }
    if is_nasa_gibs_source(source_key) {
        return true;
    }
    matches!(
        source_key.trim().to_ascii_lowercase().as_str(),
        "custom"
            | "custom_xyz"
            | "custom_tms"
            | "arcgis_satellite"
            | "arcgissatellite"
            | "esri_satellite"
            | "esri"
            | "arcgis_topo"
            | "arcgistopo"
            | "esri_topo"
            | "arcgis_hillshade"
            | "arcgishillshade"
            | "arcgis_hillshade_dark"
            | "arcgishillshadedark"
            | "arcgis_light_gray"
            | "arcgislightgray"
            | "arcgis_dark_gray"
            | "arcgisdarkgray"
            | "arcgis_ocean"
            | "arcgisocean"
            | "arcgis_street"
            | "arcgisstreet"
            | "esri_street"
            | "eox_sentinel2_2024"
            | "eoxsentinel22024"
            | "eox_sentinel2"
            | "eoxsentinel2"
            | "s2cloudless"
            | "eox_black_marble"
            | "eoxblackmarble"
            | "nasa_blue_marble"
            | "nasabluemarble"
            | "blue_marble"
            | "opentopomap"
            | "opentopo"
            | "carto_light"
            | "cartolight"
            | "carto_dark"
            | "cartodark"
            | "google_satellite"
            | "googlesatellite"
            | "google_sat"
            | "google"
            | "google_hybrid"
            | "googlehybrid"
            | "google_map"
            | "googlemap"
            | "google_roadmap"
            | "gaode_satellite"
            | "gaodesatellite"
            | "gaode_sat"
            | "gaode"
            | "autonavi_satellite"
            | "amap_satellite"
            | "amap"
            | "gaode_map"
            | "gaodemap"
            | "gaode_vector"
            | "gaode_vec"
            | "autonavi_vector"
            | "amap_vector"
            | "tianditu_satellite"
            | "tianditusatellite"
            | "tianditu_img"
            | "tianditu_vector"
            | "tiandituvector"
            | "tianditu_vec"
            | "tianditu_terrain"
            | "tiandituterrain"
            | "tianditu_ter"
            | "tianditu_satellite_label"
            | "tianditu_satellite_labels"
            | "tianditusatellitelabel"
            | "tianditu_image_label"
            | "tianditu_cia"
            | "tianditu_vector_label"
            | "tianditu_vector_labels"
            | "tiandituvectorlabel"
            | "tianditu_cva"
            | "tianditu_terrain_label"
            | "tianditu_terrain_labels"
            | "tiandituterrainlabel"
            | "tianditu_cta"
            | "osm"
            | "openstreetmap"
    )
}

pub(crate) fn scientific_basemap_url_template(source_key: &str) -> Option<&'static str> {
    match source_key.trim().to_ascii_lowercase().as_str() {
        "arcgis_hillshade" | "arcgishillshade" => Some(
            "https://server.arcgisonline.com/ArcGIS/rest/services/Elevation/World_Hillshade/MapServer/tile/{z}/{y}/{x}",
        ),
        "arcgis_hillshade_dark" | "arcgishillshadedark" => Some(
            "https://server.arcgisonline.com/ArcGIS/rest/services/Elevation/World_Hillshade_Dark/MapServer/tile/{z}/{y}/{x}",
        ),
        "arcgis_light_gray" | "arcgislightgray" => Some(
            "https://server.arcgisonline.com/ArcGIS/rest/services/Canvas/World_Light_Gray_Base/MapServer/tile/{z}/{y}/{x}",
        ),
        "arcgis_dark_gray" | "arcgisdarkgray" => Some(
            "https://server.arcgisonline.com/ArcGIS/rest/services/Canvas/World_Dark_Gray_Base/MapServer/tile/{z}/{y}/{x}",
        ),
        "arcgis_ocean" | "arcgisocean" => Some(
            "https://server.arcgisonline.com/ArcGIS/rest/services/Ocean/World_Ocean_Base/MapServer/tile/{z}/{y}/{x}",
        ),
        "eox_black_marble" | "eoxblackmarble" => Some(
            "https://tiles.maps.eox.at/wmts/1.0.0/blackmarble_3857/default/g/{z}/{y}/{x}.jpg",
        ),
        _ => None,
    }
}

pub(crate) fn effective_xyz_source_max_zoom(source_key: &str) -> u32 {
    if let Some(gibs_max) = nasa_gibs_max_zoom(source_key) {
        return gibs_max;
    }
    match source_key.trim().to_ascii_lowercase().as_str() {
        "eox_black_marble" | "eoxblackmarble" => 8,
        "arcgis_ocean" | "arcgisocean" => 13,
        "arcgis_hillshade"
        | "arcgishillshade"
        | "arcgis_hillshade_dark"
        | "arcgishillshadedark"
        | "arcgis_light_gray"
        | "arcgislightgray"
        | "arcgis_dark_gray"
        | "arcgisdarkgray" => 16,
        _ => xyz_source_max_zoom(source_key),
    }
}

pub fn is_tianditu_source_spec(source_key: &str, custom_url_template: &str) -> bool {
    let lower = source_key.trim().to_ascii_lowercase();
    if lower.starts_with("tianditu") {
        return true;
    }
    if !custom_url_template.is_empty() {
        let sample = substitute_sample_template(custom_url_template);
        return crate::geodata_tools::is_tianditu_host(&sample);
    }
    false
}

pub fn xyz_to_quadkey(z: u32, x: u32, y: u32) -> String {
    let z = z.min(26);
    if z == 0 {
        return "0".to_owned();
    }
    let mut out = String::with_capacity(z as usize);
    for i in (1..=z).rev() {
        let mut digit = 0u8;
        let mask = 1u32 << (i - 1);
        if (x & mask) != 0 {
            digit += 1;
        }
        if (y & mask) != 0 {
            digit += 2;
        }
        out.push((b'0' + digit) as char);
    }
    out
}

fn percent_encode_query_value(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        let unreserved = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~');
        if unreserved {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Self-contained URL builder for the async XYZ / Wayback / NASA GIBS engine.
/// Resolves built-in NASA GIBS sources before falling back to
/// `geodata_tools::build_xyz_tile_url`.
pub fn build_async_xyz_tile_url_with_date(
    source_key: &str,
    custom_url_template: &str,
    date: &str,
    z: u32,
    x: u32,
    y: u32,
    tianditu_token: &str,
) -> String {
    if let Some(gibs_url) = build_nasa_gibs_tile_url(source_key, date, z, x, y) {
        return gibs_url;
    }
    if let Some(version_id) = wayback::parse_wayback_version_id(source_key) {
        return wayback::wayback_tile_url(version_id, z, x, y);
    }
    let normalized_key = source_key.trim().to_ascii_lowercase();
    if is_custom_xyz_source_key(&normalized_key) && !custom_url_template.is_empty() {
        let tms_y = (1u64 << z.min(26))
            .saturating_sub(1)
            .saturating_sub(u64::from(y));
        let y_for_placeholder = if normalized_key == "custom_tms" {
            tms_y.to_string()
        } else {
            y.to_string()
        };
        let sub = if custom_url_template.contains("t{s}.") || custom_url_template.contains("t{S}.")
        {
            ((x + y) % 8).to_string()
        } else if custom_url_template.contains("mt{s}") || custom_url_template.contains("mt{S}") {
            ((x + y) % 4).to_string()
        } else if custom_url_template.contains("webst0{s}")
            || custom_url_template.contains("webrd0{s}")
            || custom_url_template.contains("webst0{S}")
            || custom_url_template.contains("webrd0{S}")
        {
            (((x + y) % 4) + 1).to_string()
        } else {
            match (x + y) % 3 {
                0 => "a".to_owned(),
                1 => "b".to_owned(),
                _ => "c".to_owned(),
            }
        };
        let quadkey = xyz_to_quadkey(z, x, y);
        let encoded_tk = percent_encode_query_value(tianditu_token);
        return custom_url_template
            .replace("{z}", &z.to_string())
            .replace("{Z}", &z.to_string())
            .replace("{x}", &x.to_string())
            .replace("{X}", &x.to_string())
            .replace("{-y}", &tms_y.to_string())
            .replace("{-Y}", &tms_y.to_string())
            .replace("{y}", &y_for_placeholder)
            .replace("{Y}", &y_for_placeholder)
            .replace("{q}", &quadkey)
            .replace("{Q}", &quadkey)
            .replace("{s}", &sub)
            .replace("{S}", &sub)
            .replace("{tk}", &encoded_tk)
            .replace("{token}", &encoded_tk);
    }
    if let Some(scientific_template) = scientific_basemap_url_template(&normalized_key) {
        return scientific_template
            .replace("{z}", &z.to_string())
            .replace("{y}", &y.to_string())
            .replace("{x}", &x.to_string());
    }
    crate::geodata_tools::build_xyz_tile_url(
        source_key,
        custom_url_template,
        z,
        x,
        y,
        tianditu_token,
    )
}

/// Convenience wrapper using `"default"` date token.
pub fn build_async_xyz_tile_url(
    source_key: &str,
    custom_url_template: &str,
    z: u32,
    x: u32,
    y: u32,
    tianditu_token: &str,
) -> String {
    build_async_xyz_tile_url_with_date(
        source_key,
        custom_url_template,
        "default",
        z,
        x,
        y,
        tianditu_token,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn compute_resume_fingerprint_extended(
    source_key: &str,
    custom_url_template: &str,
    bbox: [f64; 4],
    polygon_rings: Option<&[Vec<[f64; 2]>]>,
    zoom_levels: &[u32],
    export_format: XyzExportFormat,
    compression: BigTiffCompression,
    build_pyramids: bool,
    output_crs: &str,
    overlay_source: Option<&str>,
    rectify_gcj02: bool,
    coord_sys_override: Option<&str>,
    grid_split_max_px: Option<u32>,
    date: &str,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"xyz_tile_task_v1|");
    hasher.update(source_key.trim().to_ascii_lowercase().as_bytes());
    hasher.update(b"|");
    hasher.update(custom_url_template.trim().as_bytes());
    hasher.update(b"|");
    hasher.update(export_format.as_str().as_bytes());
    hasher.update(b"|");
    for coord in bbox {
        hasher.update(format!("{coord:.6},").as_bytes());
    }
    hasher.update(b"|z:");
    for &z in zoom_levels {
        hasher.update(format!("{z},").as_bytes());
    }
    if let Some(rings) = polygon_rings {
        hasher.update(b"|rings:");
        for ring in rings {
            hasher.update(b"[");
            for &[lon, lat] in ring {
                hasher.update(format!("{lon:.6}:{lat:.6};").as_bytes());
            }
            hasher.update(b"]");
        }
    }
    hasher.update(format!("|c:{}", compression.as_str()).as_bytes());
    hasher.update(format!("|p:{}", u8::from(build_pyramids)).as_bytes());
    hasher.update(format!("|crs:{}", output_crs.to_ascii_uppercase()).as_bytes());
    if let Some(ov) = overlay_source {
        hasher.update(format!("|ov:{ov}").as_bytes());
    }
    if rectify_gcj02 {
        hasher.update(b"|rectify:1");
    }
    if let Some(cs) = coord_sys_override {
        hasher.update(format!("|cs:{cs}").as_bytes());
    }
    if let Some(split) = grid_split_max_px {
        hasher.update(format!("|split:{split}").as_bytes());
    }
    if !date.is_empty() && !date.eq_ignore_ascii_case("default") {
        hasher.update(format!("|d:{date}").as_bytes());
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for b in digest {
        hex.push_str(&format!("{b:02x}"));
    }
    hex
}

/// Derive a short, deterministic cache directory name bound to both the tile
/// request fingerprint and the target output filename (case-folded for
/// macOS/Windows filesystems) so concurrent tasks writing different output
/// names into the same directory never collide on `tiles.sqlite`.
fn compute_tile_cache_dir_key(resume_fingerprint: &str, output_path: &Path) -> String {
    let output_ident = output_path
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let mut hasher = Sha256::new();
    hasher.update(b"xyz_tile_cache_dir_v2|");
    hasher.update(resume_fingerprint.as_bytes());
    hasher.update(b"|");
    hasher.update(output_ident.as_bytes());
    let digest = hasher.finalize();
    let mut out_hex = String::with_capacity(8);
    for b in &digest[..4] {
        out_hex.push_str(&format!("{b:02x}"));
    }
    let fp_prefix = &resume_fingerprint[..resume_fingerprint.len().min(10)];
    format!("{fp_prefix}_{out_hex}")
}

pub fn is_safe_existing_file(path: &Path) -> Result<bool, String> {
    if !path.exists() {
        return Ok(false);
    }
    let meta = std::fs::symlink_metadata(path)
        .map_err(|err| format!("XYZ_FILE_METADATA_FAILED: {err}"))?;
    if meta.file_type().is_symlink() {
        return Err(format!(
            "XYZ_SYMLINK_REJECTED: refusing to touch symlink '{}'",
            path.display()
        ));
    }
    Ok(meta.is_file())
}

/// Map an internal XYZ / Wayback / NASA GIBS source key to a clean human-readable
/// provider label for Download Center persistence.
pub fn human_xyz_provider_label(source_key: &str) -> String {
    let trimmed = source_key.trim();
    if let Some(gibs_label) = nasa_gibs_provider_label(trimmed) {
        return gibs_label.to_owned();
    }
    if wayback::parse_wayback_version_id(trimmed).is_some()
        || trimmed.eq_ignore_ascii_case("esri_wayback")
    {
        return "Esri Wayback".to_owned();
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "arcgis_satellite" | "arcgissatellite" | "esri_satellite" | "esri" => {
            "Esri World Imagery".to_owned()
        }
        "arcgis_topo" | "arcgistopo" | "esri_topo" => "Esri World Topo".to_owned(),
        "arcgis_hillshade" | "arcgishillshade" => "Esri World Hillshade".to_owned(),
        "arcgis_hillshade_dark" | "arcgishillshadedark" => "Esri World Hillshade Dark".to_owned(),
        "arcgis_light_gray" | "arcgislightgray" => "Esri Light Gray Canvas".to_owned(),
        "arcgis_dark_gray" | "arcgisdarkgray" => "Esri Dark Gray Canvas".to_owned(),
        "arcgis_ocean" | "arcgisocean" => "Esri World Ocean".to_owned(),
        "arcgis_street" | "arcgisstreet" | "esri_street" => "Esri World Street".to_owned(),
        "eox_sentinel2_2024" | "eoxsentinel22024" | "eox_sentinel2" | "eoxsentinel2"
        | "s2cloudless" => "EOX Sentinel-2 Cloudless".to_owned(),
        "eox_black_marble" | "eoxblackmarble" => "EOX Black Marble".to_owned(),
        "nasa_blue_marble" | "nasabluemarble" | "blue_marble" => "NASA Blue Marble".to_owned(),
        "opentopomap" | "opentopo" => "OpenTopoMap".to_owned(),
        "carto_light" | "cartolight" => "CARTO Positron".to_owned(),
        "carto_dark" | "cartodark" => "CARTO Dark Matter".to_owned(),
        "google_satellite" | "googlesatellite" | "google_sat" => "Google Satellite".to_owned(),
        "google_hybrid" | "googlehybrid" => "Google Hybrid".to_owned(),
        "google_map" | "googlemap" => "Google Map".to_owned(),
        "gaode_satellite" | "gaodesatellite" => "Gaode Satellite".to_owned(),
        "gaode_map" | "gaodemap" => "Gaode Map".to_owned(),
        "tianditu_satellite" | "tianditusatellite" | "tianditu_img" => {
            "Tianditu Imagery".to_owned()
        }
        "tianditu_vector" | "tiandituvector" | "tianditu_vec" => "Tianditu Vector".to_owned(),
        "osm" | "osm_standard" | "openstreetmap" => "OpenStreetMap".to_owned(),
        "custom" | "custom_xyz" | "custom_tms" => "Custom XYZ".to_owned(),
        _ => "XYZ Tiles".to_owned(),
    }
}

/// Convert an Agent `open_geodata_query` request for `xyz_satellite_tiles` into
/// a unified async `XyzTileTaskSpec` across all 10 supported export formats.
pub fn try_build_agent_xyz_tile_spec(
    req: &crate::geodata_tools::OpenGeodataQueryRequest,
) -> Option<Result<XyzTileTaskSpec, String>> {
    // Read-only search / preview queries must stay on the synchronous estimator path.
    if req
        .tool_name
        .as_deref()
        .map(str::trim)
        .is_some_and(|t| t.eq_ignore_ascii_case("search") || t.eq_ignore_ascii_case("preview"))
    {
        return None;
    }

    let raw_spec = req
        .keyword
        .as_deref()
        .or(req.dem_product.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("arcgis_satellite:13");
    let parts: Vec<&str> = raw_spec.split(':').map(str::trim).collect();
    let first_token = parts.first().copied().unwrap_or("arcgis_satellite");
    let source_key = first_token
        .split('|')
        .next()
        .unwrap_or(first_token)
        .trim()
        .to_ascii_lowercase();

    let mut explicit_format: Option<XyzExportFormat> = None;
    let mut parsed_zooms: Vec<u32> = Vec::new();

    for (idx, token) in parts.iter().enumerate().skip(1) {
        let lower = token.to_ascii_lowercase();
        if lower.is_empty() || lower == "nomosaic" || lower == "mosaic" {
            continue;
        }
        if let Ok(fmt) = XyzExportFormat::parse_alias(&lower) {
            explicit_format = Some(fmt);
            continue;
        }
        if idx == 1 || parsed_zooms.is_empty() {
            let mut token_zooms = Vec::new();
            let mut all_zoom_parts_valid = true;
            for piece in lower.split(',') {
                let piece = piece.trim().trim_start_matches('z');
                if let Some((a, b)) = piece.split_once('-') {
                    if let (Ok(start), Ok(end)) = (a.trim().parse::<u32>(), b.trim().parse::<u32>())
                    {
                        if start <= end && end <= XYZ_TILE_MAX_ZOOM_LIMIT && end - start <= 10 {
                            for z in start..=end {
                                token_zooms.push(z);
                            }
                            continue;
                        }
                    }
                    all_zoom_parts_valid = false;
                    break;
                } else if let Ok(z) = piece.parse::<u32>() {
                    if z <= XYZ_TILE_MAX_ZOOM_LIMIT {
                        token_zooms.push(z);
                        continue;
                    }
                    all_zoom_parts_valid = false;
                    break;
                } else {
                    all_zoom_parts_valid = false;
                    break;
                }
            }
            if all_zoom_parts_valid && !token_zooms.is_empty() {
                parsed_zooms.extend(token_zooms);
            }
        }
    }

    let export_format = explicit_format?;

    if let Some(ref zooms_field) = req.zooms {
        let explicit_zooms: Vec<u32> = zooms_field
            .iter()
            .map(|&z| u32::from(z))
            .filter(|&z| (1..=XYZ_TILE_MAX_ZOOM_LIMIT).contains(&z))
            .collect();
        if !explicit_zooms.is_empty() {
            parsed_zooms = explicit_zooms;
        }
    } else if let Some(zs) = req
        .gee_params
        .as_ref()
        .and_then(|g| g.get("xyz_zooms").or_else(|| g.get("zooms")))
        .and_then(serde_json::Value::as_array)
        .filter(|arr| !arr.is_empty())
    {
        let gee_zooms: Vec<u32> = zs
            .iter()
            .filter_map(|item| item.as_i64())
            .filter(|&z| (1..=XYZ_TILE_MAX_ZOOM_LIMIT as i64).contains(&z))
            .map(|z| z as u32)
            .collect();
        if !gee_zooms.is_empty() {
            parsed_zooms = gee_zooms;
        }
    }
    if parsed_zooms.is_empty() {
        if let Some(y) = req.year {
            if (1..=XYZ_TILE_MAX_ZOOM_LIMIT).contains(&y) {
                parsed_zooms.push(y);
            }
        }
    }
    if parsed_zooms.is_empty() {
        parsed_zooms.push(13);
    }
    parsed_zooms.sort_unstable();
    parsed_zooms.dedup();

    let bbox = match req.bbox {
        Some(b) => b,
        None => {
            return Some(Err(
                "XYZ_MISSING_BBOX: xyz_satellite_tiles download requires a valid WGS84 bbox"
                    .to_owned(),
            ));
        }
    };

    let output_dir = match req
        .output_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(dir) => dir.to_owned(),
        None => {
            return Some(Err(
                "XYZ_MISSING_OUTPUT_DIR: output_path is required for xyz_satellite_tiles download"
                    .to_owned(),
            ));
        }
    };

    let wayback_release = wayback::parse_wayback_version_id(&source_key).map(|id| id.to_string());
    let zoom_tag = parsed_zooms
        .iter()
        .map(|z| format!("Z{z}"))
        .collect::<Vec<_>>()
        .join(",");
    let provider_name = human_xyz_provider_label(&source_key);
    let display_name = if let Some(ref rel) = wayback_release {
        format!("{provider_name} #{rel} · {zoom_tag}")
    } else {
        format!("{provider_name} · {zoom_tag}")
    };

    let max_qps = req.max_qps.filter(|&q| q > 0).map(f64::from);
    let resume = req.resume.unwrap_or(true);
    let aoi_geojson = if req.clip_to_aoi == Some(true) {
        req.aoi_geojson.clone()
    } else {
        None
    };
    let overlay_source = req
        .overlay_source
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("none"))
        .map(ToOwned::to_owned);
    let output_crs = req
        .output_crs
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    Some(Ok(XyzTileTaskSpec {
        source_key,
        wayback_release,
        custom_url_template: None,
        bbox,
        aoi_polygon_rings: None,
        aoi_geojson,
        zoom_levels: parsed_zooms,
        export_format,
        output_dir,
        output_name: None,
        max_qps,
        concurrency: None,
        resume,
        custom_headers: None,
        display_name: Some(display_name),
        output_crs,
        overlay_source,
        ..XyzTileTaskSpec::default()
    }))
}
