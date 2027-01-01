//! Bounded, product-owned GIS execution boundary.
//!
//! This crate deliberately does not own Store, Scheduler, credentials,
//! providers, or task policy.  It owns only the format/runtime contracts used
//! by `ApplicationService`.  The initial implementation is introduced behind
//! failing semantic tests so the native cutover cannot silently fall back to
//! the Python compatibility Worker.

use serde_json::Value;
use std::fmt;
use std::path::Path;
use std::sync::{Arc, OnceLock};
use thiserror::Error;

pub mod bigtiff_clip;
pub mod bigtiff_codec;
pub mod bigtiff_overview;
pub mod bigtiff_writer;
mod coordinate;
pub mod geo_vector;
pub mod lbs;
pub mod mapgis;
pub mod optical_clip;
pub mod process_tree;
mod raster;
mod runtime;
pub mod runtime_roots;
pub mod safe_preflight;
pub mod stream_ops;
mod vector;
pub mod vector_ops;
mod vector_projection;
mod vertical;

pub use bigtiff_clip::{
    apply_mask_to_rgba, epsg3857_resolution, epsg3857_tile_bounds, lonlat_to_epsg3857, AoiClipMask,
    ProjectedPolygon, TileClipClassification, EPSG3857_MAX_LAT, EPSG3857_ORIGIN_SHIFT,
    EPSG3857_WORLD_SPAN,
};
pub use bigtiff_codec::{
    bleed_rgb_into_masked_pixels, composite_overlay_rgba, crop_and_upsample_rgba_bilinear,
    decode_and_composite_tile_256, decode_tile_image_to_rgba, encode_jpeg_ycbcr420_rgb,
    resize_rgba_bilinear, BigTiffCompression, BigTiffError, BIGTIFF_TILE_PIXELS, BIGTIFF_TILE_SIZE,
};
pub use bigtiff_overview::{
    compute_overview_plan, OverviewLevelPlan, OverviewProgress, PyramidLevelData,
    MAX_OVERVIEW_LEVELS,
};
pub use bigtiff_writer::{
    available_disk_bytes, bytes_per_tile_estimate, estimate_bigtiff_bytes,
    inspect_bigtiff_structure, plan_grid_split, preflight_bigtiff_disk_space,
    write_vrt_mosaic_index, BigTiffDiskEstimate, BigTiffFinalizeReport, BigTiffIfdInfo,
    BigTiffInspection, BigTiffSpec, BigTiffWriter, GridSplitPart, TileWriteOutcome,
    VrtMosaicSource, BIGTIFF_DEFAULT_MAX_TILES, BIGTIFF_DISK_HEADROOM_BYTES,
};

pub use geo_vector::{
    load_geo_vector_job_meta, resolve_target_profile, validate_geo_vector_annotations_input,
    validate_png_bytes_strict, GeoVectorAnnotationInput, GeoVectorDroppedCounts,
    GeoVectorFeatureCounts, GeoVectorJobMeta, GeoVectorPrepareOutput, GeoVectorPrepareRequest,
    GeoVectorTileMeta, GeoVectorVectorizeOutput, GeoVectorVectorizeRequest, TargetProfileSpec,
    AUTO_TILE_CAP, MAX_PREPARE_PREVIEW_DIM, MAX_TILE_PNG_BYTES, MAX_TOTAL_TILES,
};

pub use lbs::{transform_coord_pair, transform_lbs_coordinates, LbsCoordSys};
pub use mapgis::{
    build_synthetic_mapgis_binary_wl, convert_mapgis_file, inspect_mapgis_file, MapGisShapeKind,
};
pub use optical_clip::{
    precheck_aoi_scene_coverage, redact_source_locator, validate_raw_optical_cog_source,
    OpticalBandAssetInput, OpticalCloudMaskPolicy, OpticalDerivedMode, OpticalDerivedProgress,
    OpticalDerivedRequest, OpticalDerivedResult, OpticalMosaicStrategy, OpticalPrecheckReport,
    OpticalPrecheckRequest, OpticalResampling, OpticalSceneCoverageReport,
    OpticalSceneFailureRecord, OpticalSceneInput, OpticalSourceKind, TestGeoTiffReadU16,
    OPTICAL_MOSAIC_MAX_SCENES,
};
pub use process_tree::{
    run_command_in_process_tree, run_command_in_process_tree_with_stall_timeout,
    ProcessTreeController, ProcessTreeOutcome,
};
#[cfg(not(unix))]
pub use stream_ops::NonUnixDirPublishLockGuard;
pub use stream_ops::{
    authorize_loopback_bridge_prefix, encode_rgba_png_bytes, infer_single_band_scientific_style,
    normalize_gdal_source_string, warp_gcj02_tiles_to_wgs84_tile_rgba,
    AuthorizedLoopbackBridgeGuard, GlobalMemoryBudgetReservation, RasterPixelProbeRequest,
    RasterPreviewRenderOutput, RasterProcessRequest, ReservedByteBuffer, SingleBandScientificStyle,
    GLOBAL_PEAK_MEMORY_BUDGET_BYTES, SINGLE_OP_PEAK_MEMORY_BUDGET_BYTES,
};
pub use vector_ops::VectorProcessRequest;

pub use runtime::{
    apply_no_window, measure_directory_usage, probe_runtime_capabilities, NativeGisRuntimeIdentity,
    NativeGisRuntimeManifest, RuntimeFileManifest, SubprocessScratchBudget,
    SubprocessScratchOutcome, REQUIRED_EXTENDED_GIS_DRIVERS, SUPPORTED_GIS_DRIVERS,
};
pub use runtime_roots::{
    has_any_runtime_component, is_benign_os_metadata_file, is_empty_or_benign_grid_shell,
    probe_gis_runtime_libraries, probe_gis_runtime_loadable, probe_gis_runtime_proj_library,
    resolve_lossless, runtime_id_matches_host, validate_and_select_grid_root,
    validate_gis_runtime_dir, validate_legacy_runtime_root, validate_vertical_grid_dir,
    validate_vertical_grid_model, RuntimeRootInputs, LEGACY_APPDATA_RUNTIME_BRANDS,
    LEGACY_HOME_RUNTIME_BRANDS,
};
pub use vector::{
    import_map_vector_layer, import_vector, normalize_geojson_polygon_rings,
    MAX_MAP_VECTOR_FEATURES,
};
pub use vertical::{VerticalGridManifest, VerticalGridReadiness, VerticalGridRegistry};

pub fn transform_geojson_with_wkt_standalone(value: &mut Value, wkt: &str) -> Result<bool, String> {
    vector_projection::try_transform_geojson_with_wkt(value, wkt)
}

/// Projects a single point `(x, y)` in `wkt_or_epsg` to WGS84 `(lon_deg, lat_deg)`
/// using built-in pure-Rust formulas (no external PROJ runtime required).
pub fn project_point_to_wgs84_standalone(
    x: f64,
    y: f64,
    wkt_or_epsg: &str,
) -> Result<Option<(f64, f64)>, String> {
    vector_projection::try_project_point_to_wgs84(x, y, wkt_or_epsg)
}

/// Projects a single WGS84 point `(lon_deg, lat_deg)` into native `wkt_or_epsg`
/// coordinates `(x, y)` using built-in pure-Rust formulas.
pub fn project_wgs84_to_crs_standalone(
    lon_deg: f64,
    lat_deg: f64,
    wkt_or_epsg: &str,
) -> Result<Option<(f64, f64)>, String> {
    vector_projection::try_project_wgs84_to_crs(lon_deg, lat_deg, wkt_or_epsg)
}

pub use vector_projection::{CrsCompatibility, ParsedCrs};

/// Returns `Ok(true)` if `spec` parses as ANY geographic CRS (regardless of datum).
pub fn is_geographic_crs_spec(spec: &str) -> Result<bool, String> {
    vector_projection::is_geographic_crs_spec(spec)
}

/// Returns the axis linear unit scale factor (meters per native unit) for a
/// parsed projected CRS, or `None` for geographic CRSs / unsupported shorthands.
pub fn crs_linear_unit_to_meters(spec: &str) -> Result<Option<f64>, String> {
    vector_projection::crs_linear_unit_to_meters(spec)
}

/// Returns `Ok(true)` if `spec` resolves to a built-in supported geographic or
/// projected CRS, `Ok(false)` for valid unsupported EPSG shorthands or methods,
/// and `Err(...)` for malformed WKT or mixed horizontal axis units.
pub fn is_supported_crs_spec(spec: &str) -> Result<bool, String> {
    vector_projection::is_supported_crs_spec(spec)
}

/// Checks whether a CRS specification (EPSG code or WKT1/WKT2) represents the
/// exact WGS84 geographic identity (explicit WGS84 datum, ellipsoid, Greenwich
/// prime meridian, degree units, and zero/absent Helmert shift).
pub fn is_wgs84_geographic_identity(spec: &str) -> Result<bool, String> {
    vector_projection::is_wgs84_geographic_identity(spec)
}

/// Tri-state semantic comparison of two CRS specs without conflating
/// unsupported EPSG shorthands (e.g. `EPSG:5070`) with semantic conflicts.
pub fn compare_crs_compatibility(spec_a: &str, spec_b: &str) -> CrsCompatibility {
    vector_projection::compare_crs_compatibility(spec_a, spec_b)
}

/// Checks whether two CRS specifications (EPSG codes or WKT1/WKT2) agree on
/// datum, ellipsoid, units, prime meridian, Helmert shift, projection method,
/// and normalized parameters.
pub fn are_crs_semantically_compatible(spec_a: &str, spec_b: &str) -> Result<bool, String> {
    vector_projection::are_crs_semantically_compatible(spec_a, spec_b)
}

/// Open a regular local file read-only without following a final-component
/// symlink or Windows reparse point.
pub fn open_regular_file_readonly_nofollow(path: &Path) -> std::io::Result<std::fs::File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
            .open(path)?;
        let meta = file.metadata()?;
        if !meta.file_type().is_file() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "not a regular file",
            ));
        }
        Ok(file)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        let sym_meta = std::fs::symlink_metadata(path)?;
        if sym_meta.file_type().is_symlink()
            || (sym_meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "refusing to follow symlink or reparse point",
            ));
        }
        if !sym_meta.file_type().is_file() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "not a regular file",
            ));
        }
        let file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        let meta = file.metadata()?;
        if meta.file_type().is_symlink()
            || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "refusing to follow symlink or reparse point",
            ));
        }
        if !meta.file_type().is_file() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "not a regular file",
            ));
        }
        Ok(file)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let sym_meta = std::fs::symlink_metadata(path)?;
        if sym_meta.file_type().is_symlink() || !sym_meta.file_type().is_file() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "refusing to follow symlink or non-regular file",
            ));
        }
        let file = std::fs::File::open(path)?;
        if !file.metadata()?.file_type().is_file() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "not a regular file",
            ));
        }
        Ok(file)
    }
}

pub const NATIVE_GIS_CONTRACT_VERSION: &str = "native_gis_v1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeGisErrorCode {
    GisEngineUnavailable,
    GisDriverUnavailable,
    AoiFormatUnsupported,
    AoiGeometryInvalid,
    DemInvalidRaster,
    DemCrsMissing,
    DemReprojectionFailed,
    CoordinateInputInvalid,
    CoordinatePrecisionInvalid,
    CoordinateCrsUnsupported,
    CoordinateCrsUnavailable,
    CoordinateTransformationRequired,
    CoordinateAccuracyUnknown,
    CoordinateEpochRequired,
    CoordinateTransformFailed,
    VerticalGridMissing,
    VerticalGridIdentityMismatch,
    VerticalGridNotProductionAdmitted,
    VerticalTransformFailed,
}

impl NativeGisErrorCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::GisEngineUnavailable => "GIS_ENGINE_UNAVAILABLE",
            Self::GisDriverUnavailable => "GIS_DRIVER_UNAVAILABLE",
            Self::AoiFormatUnsupported => "AOI_FORMAT_UNSUPPORTED",
            Self::AoiGeometryInvalid => "AOI_GEOMETRY_INVALID",
            Self::DemInvalidRaster => "DEM_INVALID_RASTER",
            Self::DemCrsMissing => "DEM_CRS_MISSING",
            Self::DemReprojectionFailed => "DEM_REPROJECTION_FAILED",
            Self::CoordinateInputInvalid => "COORDINATE_INPUT_INVALID",
            Self::CoordinatePrecisionInvalid => "COORDINATE_PRECISION_INVALID",
            Self::CoordinateCrsUnsupported => "COORDINATE_CRS_UNSUPPORTED",
            Self::CoordinateCrsUnavailable => "COORDINATE_CRS_UNAVAILABLE",
            Self::CoordinateTransformationRequired => "TRANSFORMATION_PARAMETERS_REQUIRED",
            Self::CoordinateAccuracyUnknown => "COORDINATE_ACCURACY_UNKNOWN",
            Self::CoordinateEpochRequired => "COORDINATE_EPOCH_REQUIRED",
            Self::CoordinateTransformFailed => "COORDINATE_TRANSFORM_FAILED",
            Self::VerticalGridMissing => "VERTICAL_GRID_MISSING",
            Self::VerticalGridIdentityMismatch => "VERTICAL_GRID_IDENTITY_MISMATCH",
            Self::VerticalGridNotProductionAdmitted => "VERTICAL_GRID_NOT_PRODUCTION_ADMITTED",
            Self::VerticalTransformFailed => "VERTICAL_TRANSFORM_FAILED",
        }
    }
}

impl fmt::Display for NativeGisErrorCode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[derive(Clone, Debug, Error)]
pub enum NativeGisError {
    #[error("{code}: {reason}")]
    Contract {
        code: NativeGisErrorCode,
        reason: String,
    },
}

impl NativeGisError {
    pub fn code(&self) -> NativeGisErrorCode {
        match self {
            Self::Contract { code, .. } => *code,
        }
    }

    pub(crate) fn unavailable(reason: impl Into<String>) -> Self {
        Self::Contract {
            code: NativeGisErrorCode::GisEngineUnavailable,
            reason: reason.into(),
        }
    }

    pub(crate) fn contract(code: NativeGisErrorCode, reason: impl Into<String>) -> Self {
        Self::Contract {
            code,
            reason: reason.into(),
        }
    }
}

/// Vertical policy of one native DEM conversion.
///
/// The two DEM exports are independent product decisions: converting to WGS84
/// ellipsoid height needs the reviewed vertical grid of the source datum,
/// while a SARscape export only needs the source raster's own pixels.  Keeping
/// them apart lets a task produce the raw GeoTIFF plus exactly the outputs the
/// user asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DemVerticalPolicy {
    /// Apply the reviewed vertical grid of the source model (EGM96/EGM2008)
    /// to derive WGS84 ellipsoid heights.
    GridTransform,
    /// No vertical transformation: every output is derived from the source
    /// pixels as-is (SARscape export of a raw EGM2008 GeoTIFF).
    Identity,
}

/// Runtime-neutral native GIS facade.  The production constructor will bind
/// only to the product-owned `runtime/gis` directory; it never searches PATH
/// and never starts Python.
#[derive(Clone, Default)]
pub struct NativeGisEngine {
    runtime_root: Option<std::path::PathBuf>,
    runtime: Option<std::sync::Arc<runtime::NativeGisRuntime>>,
    vertical_grids: VerticalGridRegistry,
}

impl NativeGisEngine {
    pub fn unavailable() -> Self {
        Self::default()
    }

    pub fn from_product_root(root: impl AsRef<Path>) -> Result<Self, NativeGisError> {
        let root = root.as_ref().to_path_buf();
        let vertical_grid_root = vertical_grid_root_for_runtime(&root);
        Self::from_product_roots(root, vertical_grid_root)
    }

    pub fn from_product_roots(
        runtime_root: impl AsRef<Path>,
        vertical_grid_root: impl AsRef<Path>,
    ) -> Result<Self, NativeGisError> {
        let identity = NativeGisRuntimeIdentity::from_product_root(runtime_root)?;
        Self::from_product_identity_and_grid_root(&identity, vertical_grid_root)
    }

    pub fn from_product_identity(
        identity: &NativeGisRuntimeIdentity,
    ) -> Result<Self, NativeGisError> {
        Self::from_product_identity_and_grid_root(identity, identity.root().join("vertical-grids"))
    }

    pub fn from_product_identity_and_grid_root(
        identity: &NativeGisRuntimeIdentity,
        vertical_grid_root: impl AsRef<Path>,
    ) -> Result<Self, NativeGisError> {
        let root = identity.root().to_path_buf();
        let native_runtime = runtime::NativeGisRuntime::load_identity(identity)?;
        raster::verify_runtime_capabilities(&native_runtime)?;
        let primary_grid_root = vertical_grid_root.as_ref().to_path_buf();
        let bundled_grid_root = root.join("vertical-grids");
        let mut grid_roots = vec![primary_grid_root.clone()];
        if bundled_grid_root != primary_grid_root
            && bundled_grid_root.join("manifest.json").is_file()
        {
            grid_roots.push(bundled_grid_root);
        }
        let vertical_grids = vertical::VerticalGridRegistry::load_overlaid(&grid_roots)?;
        Ok(Self {
            runtime_root: Some(root),
            runtime: Some(std::sync::Arc::new(native_runtime)),
            vertical_grids,
        })
    }

    pub(crate) fn from_product_identity_for_coordinate(
        identity: &NativeGisRuntimeIdentity,
    ) -> Result<Self, NativeGisError> {
        let native_runtime = runtime::NativeGisRuntime::load_identity_for_proj(identity)?;
        Ok(Self {
            runtime_root: Some(identity.root().to_path_buf()),
            runtime: Some(std::sync::Arc::new(native_runtime)),
            vertical_grids: VerticalGridRegistry::default(),
        })
    }

    /// Discover only the package-owned runtime next to the executable.  No
    /// PATH/system Python/GDAL probing is permitted here; absence is represented
    /// by an unavailable engine so callers can return a stable typed error.
    pub fn discover_product() -> Self {
        Self::discover_product_with(&RuntimeRootInputs::from_process())
    }

    pub fn discover_product_with(inputs: &RuntimeRootInputs) -> Self {
        Self::discover_product_result_with(inputs).unwrap_or_else(|_| Self::unavailable())
    }

    pub(crate) fn discover_product_result_with(
        inputs: &RuntimeRootInputs,
    ) -> Result<Self, NativeGisError> {
        let Some((runtime_root, vertical_grid_root)) = inputs.discover_gis_product_roots() else {
            return Err(NativeGisError::unavailable(
                "product-owned native GIS runtime is unavailable",
            ));
        };
        Self::from_product_roots(runtime_root, vertical_grid_root)
    }

    pub fn runtime_root(&self) -> Option<&Path> {
        self.runtime_root.as_deref()
    }

    pub fn is_available(&self) -> bool {
        self.runtime.is_some()
    }

    pub fn runtime_manifest(&self) -> Option<&NativeGisRuntimeManifest> {
        self.runtime
            .as_deref()
            .map(runtime::NativeGisRuntime::manifest)
    }

    pub fn vertical_grids(&self) -> &VerticalGridRegistry {
        &self.vertical_grids
    }

    pub fn inspect_dem(&self, path: impl AsRef<Path>) -> Result<Value, NativeGisError> {
        let runtime = self.runtime.as_deref().ok_or_else(|| {
            NativeGisError::unavailable("product-owned native GIS runtime is unavailable")
        })?;
        raster::inspect_dem(runtime, path.as_ref())
    }

    /// Read every source pixel in bounded native-type windows without writing
    /// or resampling. Metadata readability alone cannot detect a truncated body.
    pub fn verify_dem_pixels(&self, path: impl AsRef<Path>) -> Result<(), NativeGisError> {
        self.inspect_dem(path.as_ref())?;
        let runtime = self.runtime.as_deref().ok_or_else(|| {
            NativeGisError::unavailable("product-owned native GIS runtime is unavailable")
        })?;
        raster::verify_dem_pixels(runtime, path.as_ref())
    }

    /// Convert one DEM into its deliverables.
    ///
    /// `ellipsoid_output` is `None` when the caller only wants the SARscape
    /// export derived from the source raster (raw EGM2008 GeoTIFF), and
    /// `sarscape_output` is `None` when only the WGS84 ellipsoid GeoTIFF is
    /// wanted.  `vertical_policy` states whether the reviewed vertical grid of
    /// `source_model` is applied; `Identity` derives every output from the
    /// source pixels as-is.
    pub fn convert_dem(
        &self,
        input: impl AsRef<Path>,
        ellipsoid_output: Option<&Path>,
        sarscape_output: Option<&Path>,
        source_model: &str,
        vertical_policy: DemVerticalPolicy,
    ) -> Result<Value, NativeGisError> {
        let runtime = self.runtime.as_deref().ok_or_else(|| {
            NativeGisError::unavailable("product-owned native GIS runtime is unavailable")
        })?;
        let source_model = source_model.trim().to_ascii_uppercase();
        let grid_path = if vertical_policy == DemVerticalPolicy::Identity
            || source_model == "WGS84_ELLIPSOID"
        {
            None
        } else {
            Some(self.vertical_grids.required_path(&source_model)?)
        };
        raster::convert_dem(
            runtime,
            grid_path.as_deref(),
            input.as_ref(),
            ellipsoid_output,
            sarscape_output,
            &source_model,
            vertical_policy,
        )
    }

    /// Crop a bounded target window and resample it through the product-owned
    /// GDAL/PROJ runtime.  This is deliberately an explicit native operation:
    /// the caller supplies the target CRS, target bounds, output dimensions,
    /// and resampling policy; no CRS or pixel grid is guessed from ambient
    /// process state.
    #[allow(clippy::too_many_arguments)]
    pub fn crop_reproject_resample_dem(
        &self,
        input: impl AsRef<Path>,
        output: impl AsRef<Path>,
        target_crs: &str,
        crop_bbox: [f64; 4],
        width: u32,
        height: u32,
        resampling: &str,
    ) -> Result<Value, NativeGisError> {
        let runtime = self.runtime.as_deref().ok_or_else(|| {
            NativeGisError::unavailable("product-owned native GIS runtime is unavailable")
        })?;
        raster::crop_reproject_resample_dem(
            runtime,
            input.as_ref(),
            output.as_ref(),
            target_crs,
            crop_bbox,
            width,
            height,
            resampling,
        )
    }

    pub fn mosaic_crop_dem_tiles(
        &self,
        inputs: &[std::path::PathBuf],
        output: impl AsRef<Path>,
        crop_bbox: [f64; 4],
    ) -> Result<Value, NativeGisError> {
        let runtime = self.runtime.as_deref().ok_or_else(|| {
            NativeGisError::unavailable("product-owned native GIS runtime is unavailable")
        })?;
        raster::mosaic_crop_dem_tiles(runtime, inputs, output.as_ref(), crop_bbox)
    }

    pub fn warp_mosaic_crop_utm_dem_tiles(
        &self,
        inputs: &[std::path::PathBuf],
        output: impl AsRef<Path>,
        crop_bbox: [f64; 4],
    ) -> Result<Value, NativeGisError> {
        let runtime = self.runtime.as_deref().ok_or_else(|| {
            NativeGisError::unavailable("product-owned native GIS runtime is unavailable")
        })?;
        raster::warp_mosaic_crop_utm_dem_tiles(runtime, inputs, output.as_ref(), crop_bbox)
    }

    pub fn merge_antimeridian_dem(
        &self,
        west_input: impl AsRef<Path>,
        east_input: impl AsRef<Path>,
        output: impl AsRef<Path>,
    ) -> Result<Value, NativeGisError> {
        let runtime = self.runtime.as_deref().ok_or_else(|| {
            NativeGisError::unavailable("product-owned native GIS runtime is unavailable")
        })?;
        raster::merge_antimeridian_dem(
            runtime,
            west_input.as_ref(),
            east_input.as_ref(),
            output.as_ref(),
        )
    }

    pub fn import_vector(
        &self,
        file_name: &str,
        bytes: &[u8],
        bundle: &[(String, Vec<u8>)],
    ) -> Result<Value, NativeGisError> {
        vector::import_vector_with_runtime(self.runtime.as_deref(), file_name, bytes, bundle)
    }

    pub fn import_map_vector_layer(
        &self,
        file_name: &str,
        bytes: &[u8],
        bundle: &[(String, Vec<u8>)],
    ) -> Result<Value, NativeGisError> {
        vector::import_map_vector_layer_with_runtime(
            self.runtime.as_deref(),
            file_name,
            bytes,
            bundle,
        )
    }

    pub fn inspect_raster_source(&self, source: &str) -> Result<Value, NativeGisError> {
        let runtime = self.runtime.as_deref().ok_or_else(|| {
            NativeGisError::unavailable("product-owned native GIS runtime is unavailable")
        })?;
        stream_ops::inspect_raster_source(runtime, source)
    }

    pub fn inspect_raster_file_handle(
        &self,
        file: &mut std::fs::File,
        path: &Path,
        max_mem_bytes: u64,
    ) -> Result<Value, NativeGisError> {
        let runtime = self.runtime.as_deref().ok_or_else(|| {
            NativeGisError::unavailable("product-owned native GIS runtime is unavailable")
        })?;
        stream_ops::inspect_raster_file_handle(runtime, file, path, max_mem_bytes)
    }

    pub fn convert_coordinate(
        &self,
        request: &insar_core::ValidatedCoordinateInput,
    ) -> Result<Value, NativeGisError> {
        let runtime = self.runtime.as_deref().ok_or_else(|| {
            NativeGisError::unavailable("product-owned native GIS runtime is unavailable")
        })?;
        coordinate::transform_coordinate(runtime, request)
    }

    pub fn probe_raster_pixel(
        &self,
        request: &RasterPixelProbeRequest,
    ) -> Result<Value, NativeGisError> {
        let runtime = self.runtime.as_deref().ok_or_else(|| {
            NativeGisError::unavailable("product-owned native GIS runtime is unavailable")
        })?;
        stream_ops::probe_raster_pixel(runtime, request)
    }

    pub fn process_raster_window(
        &self,
        request: &RasterProcessRequest,
    ) -> Result<Value, NativeGisError> {
        let runtime = self.runtime.as_deref().ok_or_else(|| {
            NativeGisError::unavailable("product-owned native GIS runtime is unavailable")
        })?;
        stream_ops::process_raster_window(runtime, request)
    }

    pub fn process_vector(&self, request: &VectorProcessRequest) -> Result<Value, NativeGisError> {
        vector_ops::preflight_vector_request(request)?;
        let runtime = self.runtime.as_deref().ok_or_else(|| {
            NativeGisError::unavailable("product-owned native GIS runtime is unavailable")
        })?;
        vector_ops::process_vector(runtime, request)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn stitch_xyz_tiles_to_geotiff(
        &self,
        tiles: &[(u32, u32, std::path::PathBuf)],
        x_min: u32,
        x_max: u32,
        y_min: u32,
        y_max: u32,
        geotransform: [f64; 6],
        projection_wkt: &str,
        output_path: &Path,
        compression: &str,
        build_pyramids: bool,
        export_format: &str,
    ) -> Result<Value, NativeGisError> {
        self.stitch_xyz_tiles_to_geotiff_anchored(
            tiles,
            x_min,
            x_max,
            y_min,
            y_max,
            geotransform,
            projection_wkt,
            output_path,
            compression,
            build_pyramids,
            export_format,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn stitch_xyz_tiles_to_geotiff_anchored(
        &self,
        tiles: &[(u32, u32, std::path::PathBuf)],
        x_min: u32,
        x_max: u32,
        y_min: u32,
        y_max: u32,
        geotransform: [f64; 6],
        projection_wkt: &str,
        output_path: &Path,
        compression: &str,
        build_pyramids: bool,
        export_format: &str,
        expected_parent_dev_ino: Option<(u64, u64)>,
    ) -> Result<Value, NativeGisError> {
        self.stitch_xyz_tiles_to_geotiff_anchored_with_quota(
            tiles,
            x_min,
            x_max,
            y_min,
            y_max,
            geotransform,
            projection_wkt,
            output_path,
            compression,
            build_pyramids,
            export_format,
            expected_parent_dev_ino,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn stitch_xyz_tiles_to_geotiff_anchored_with_quota(
        &self,
        tiles: &[(u32, u32, std::path::PathBuf)],
        x_min: u32,
        x_max: u32,
        y_min: u32,
        y_max: u32,
        geotransform: [f64; 6],
        projection_wkt: &str,
        output_path: &Path,
        compression: &str,
        build_pyramids: bool,
        export_format: &str,
        expected_parent_dev_ino: Option<(u64, u64)>,
        reserve_disk_bytes: Option<&dyn Fn(u64) -> Result<(), NativeGisError>>,
    ) -> Result<Value, NativeGisError> {
        let runtime = self.runtime.as_deref().ok_or_else(|| {
            NativeGisError::unavailable("product-owned native GIS runtime is unavailable")
        })?;
        stream_ops::stitch_xyz_tiles_to_geotiff_anchored_with_quota(
            runtime,
            tiles,
            x_min,
            x_max,
            y_min,
            y_max,
            geotransform,
            projection_wkt,
            output_path,
            compression,
            build_pyramids,
            export_format,
            expected_parent_dev_ino,
            reserve_disk_bytes,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn stitch_xyz_tiles_to_geotiff_with_clip(
        &self,
        tiles: &[(u32, u32, std::path::PathBuf)],
        x_min: u32,
        x_max: u32,
        y_min: u32,
        y_max: u32,
        geotransform: [f64; 6],
        projection_wkt: &str,
        output_path: &Path,
        compression: &str,
        build_pyramids: bool,
        export_format: &str,
        clip_rings_lonlat: Option<&[Vec<[f64; 2]>]>,
        clip_bbox_mercator: Option<[f64; 4]>,
    ) -> Result<Value, NativeGisError> {
        self.stitch_xyz_tiles_to_geotiff_with_clip_and_crs(
            tiles,
            x_min,
            x_max,
            y_min,
            y_max,
            geotransform,
            projection_wkt,
            output_path,
            compression,
            build_pyramids,
            export_format,
            clip_rings_lonlat,
            clip_bbox_mercator,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn stitch_xyz_tiles_to_geotiff_with_clip_and_crs(
        &self,
        tiles: &[(u32, u32, std::path::PathBuf)],
        x_min: u32,
        x_max: u32,
        y_min: u32,
        y_max: u32,
        geotransform: [f64; 6],
        projection_wkt: &str,
        output_path: &Path,
        compression: &str,
        build_pyramids: bool,
        export_format: &str,
        clip_rings_lonlat: Option<&[Vec<[f64; 2]>]>,
        clip_bbox_mercator: Option<[f64; 4]>,
        target_crs: Option<&str>,
    ) -> Result<Value, NativeGisError> {
        let runtime = self.runtime.as_deref().ok_or_else(|| {
            NativeGisError::unavailable("product-owned native GIS runtime is unavailable")
        })?;
        stream_ops::stitch_xyz_tiles_to_geotiff_with_clip_and_crs(
            runtime,
            tiles,
            x_min,
            x_max,
            y_min,
            y_max,
            geotransform,
            projection_wkt,
            output_path,
            compression,
            build_pyramids,
            export_format,
            clip_rings_lonlat,
            clip_bbox_mercator,
            target_crs,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn stitch_xyz_tiles_to_geotiff_anchored_with_quota_and_clip_crs(
        &self,
        tiles: &[(u32, u32, std::path::PathBuf)],
        x_min: u32,
        x_max: u32,
        y_min: u32,
        y_max: u32,
        geotransform: [f64; 6],
        projection_wkt: &str,
        output_path: &Path,
        compression: &str,
        build_pyramids: bool,
        export_format: &str,
        expected_parent_dev_ino: Option<(u64, u64)>,
        reserve_disk_bytes: Option<&dyn Fn(u64) -> Result<(), NativeGisError>>,
        clip_rings_lonlat: Option<&[Vec<[f64; 2]>]>,
        clip_bbox_mercator: Option<[f64; 4]>,
        target_crs: Option<&str>,
    ) -> Result<Value, NativeGisError> {
        let runtime = self.runtime.as_deref().ok_or_else(|| {
            NativeGisError::unavailable("product-owned native GIS runtime is unavailable")
        })?;
        stream_ops::stitch_xyz_tiles_to_geotiff_anchored_with_quota_and_clip_crs(
            runtime,
            tiles,
            x_min,
            x_max,
            y_min,
            y_max,
            geotransform,
            projection_wkt,
            output_path,
            compression,
            build_pyramids,
            export_format,
            expected_parent_dev_ino,
            reserve_disk_bytes,
            clip_rings_lonlat,
            clip_bbox_mercator,
            target_crs,
        )
    }

    /// Composites a semi-transparent annotation overlay tile onto a 256x256 base tile in memory.
    pub fn composite_xyz_tile_overlay_bytes(
        &self,
        base_bytes: &[u8],
        overlay_bytes: &[u8],
        output_is_png: bool,
    ) -> Result<Vec<u8>, NativeGisError> {
        let runtime = self.runtime.as_deref().ok_or_else(|| {
            NativeGisError::unavailable("product-owned native GIS runtime is unavailable")
        })?;
        stream_ops::composite_xyz_tile_overlay_bytes(
            runtime,
            base_bytes,
            overlay_bytes,
            output_is_png,
        )
    }

    pub fn crop_and_upsample_subtile(
        &self,
        tile_path: &Path,
        sub_ix: u32,
        sub_iy: u32,
        shift: u32,
    ) -> Result<bool, NativeGisError> {
        let runtime = self.runtime.as_deref().ok_or_else(|| {
            NativeGisError::unavailable("product-owned native GIS runtime is unavailable")
        })?;
        stream_ops::crop_and_upsample_subtile(runtime, tile_path, sub_ix, sub_iy, shift)
    }

    pub fn crop_and_upsample_subtile_bytes(
        &self,
        bytes: &[u8],
        sub_ix: u32,
        sub_iy: u32,
        shift: u32,
        ext_hint: &str,
    ) -> Result<Option<ReservedByteBuffer>, NativeGisError> {
        let runtime = self.runtime.as_deref().ok_or_else(|| {
            NativeGisError::unavailable("product-owned native GIS runtime is unavailable")
        })?;
        stream_ops::crop_and_upsample_subtile_bytes(runtime, bytes, sub_ix, sub_iy, shift, ext_hint)
    }

    pub fn verify_xyz_tile_decodable(&self, tile_path: &Path) -> Result<bool, NativeGisError> {
        let runtime = self.runtime.as_deref().ok_or_else(|| {
            NativeGisError::unavailable("product-owned native GIS runtime is unavailable")
        })?;
        stream_ops::verify_xyz_tile_decodable(runtime, tile_path)
    }

    pub fn verify_xyz_tile_decodable_bytes(&self, bytes: &[u8]) -> Result<bool, NativeGisError> {
        let runtime = self.runtime.as_deref().ok_or_else(|| {
            NativeGisError::unavailable("product-owned native GIS runtime is unavailable")
        })?;
        stream_ops::verify_xyz_tile_decodable_bytes(runtime, bytes)
    }

    pub fn transcode_xyz_tile_to_png_bytes(
        &self,
        bytes: &[u8],
    ) -> Result<ReservedByteBuffer, NativeGisError> {
        let runtime = self.runtime.as_deref().ok_or_else(|| {
            NativeGisError::unavailable("product-owned native GIS runtime is unavailable")
        })?;
        stream_ops::transcode_xyz_tile_to_png_bytes(runtime, bytes)
    }

    pub fn decode_xyz_tile_rgba_bytes_reserved(
        &self,
        bytes: &[u8],
    ) -> Result<(u32, u32, ReservedByteBuffer), NativeGisError> {
        let runtime = self.runtime.as_deref().ok_or_else(|| {
            NativeGisError::unavailable("product-owned native GIS runtime is unavailable")
        })?;
        stream_ops::decode_xyz_tile_rgba_bytes_reserved(runtime, bytes)
    }

    #[doc(hidden)]
    pub fn write_test_geotiff_u16(
        &self,
        path: &Path,
        epsg: u32,
        geotransform: [f64; 6],
        size: [i32; 2],
        nodata: Option<f64>,
        data: &[u16],
    ) -> Result<(), NativeGisError> {
        let runtime = self.runtime.as_deref().ok_or_else(|| {
            NativeGisError::unavailable("product-owned native GIS runtime is unavailable")
        })?;
        let raw_bytes: Vec<u8> = data.iter().flat_map(|v| v.to_ne_bytes()).collect();
        optical_clip::write_test_geotiff_bytes_with_runtime(
            runtime,
            path,
            epsg,
            geotransform,
            size,
            (2, nodata),
            &raw_bytes,
        )
    }

    #[doc(hidden)]
    pub fn write_test_geotiff_u8(
        &self,
        path: &Path,
        epsg: u32,
        geotransform: [f64; 6],
        size: [i32; 2],
        nodata: Option<f64>,
        data: &[u8],
    ) -> Result<(), NativeGisError> {
        let runtime = self.runtime.as_deref().ok_or_else(|| {
            NativeGisError::unavailable("product-owned native GIS runtime is unavailable")
        })?;
        optical_clip::write_test_geotiff_u8_with_runtime(
            runtime,
            path,
            epsg,
            geotransform,
            size,
            nodata,
            data,
        )
    }

    #[doc(hidden)]
    pub fn read_test_geotiff_u16(
        &self,
        path: &Path,
        band_index: i32,
    ) -> Result<TestGeoTiffReadU16, NativeGisError> {
        let runtime = self.runtime.as_deref().ok_or_else(|| {
            NativeGisError::unavailable("product-owned native GIS runtime is unavailable")
        })?;
        optical_clip::read_test_geotiff_u16_with_runtime(runtime, path, band_index)
    }

    pub fn render_raster_preview_png(
        &self,
        raster_path: &Path,
        max_dim: u32,
    ) -> Result<(Vec<u8>, [f64; 4]), NativeGisError> {
        let runtime = self.runtime.as_deref().ok_or_else(|| {
            NativeGisError::unavailable("product-owned native GIS runtime is unavailable")
        })?;
        stream_ops::render_raster_preview_png(runtime, raster_path, max_dim)
    }

    pub fn render_raster_preview_png_with_meta(
        &self,
        raster_path: &Path,
        max_dim: u32,
    ) -> Result<RasterPreviewRenderOutput, NativeGisError> {
        let runtime = self.runtime.as_deref().ok_or_else(|| {
            NativeGisError::unavailable("product-owned native GIS runtime is unavailable")
        })?;
        stream_ops::render_raster_preview_png_with_meta(runtime, raster_path, max_dim)
    }

    pub fn precheck_optical_aoi_coverage(
        &self,
        request: &OpticalPrecheckRequest,
    ) -> Result<OpticalPrecheckReport, NativeGisError> {
        optical_clip::precheck_aoi_scene_coverage(request)
    }

    pub fn execute_optical_derived(
        &self,
        request: &OpticalDerivedRequest,
        interrupted: &(dyn Fn() -> bool + Sync),
        progress: &mut dyn FnMut(OpticalDerivedProgress),
    ) -> Result<OpticalDerivedResult, NativeGisError> {
        let runtime = self.runtime.as_deref().ok_or_else(|| {
            NativeGisError::unavailable("product-owned native GIS runtime is unavailable")
        })?;
        optical_clip::execute_optical_derived(runtime, request, interrupted, progress)
    }

    pub fn preflight_geo_vector_prepare(
        &self,
        request: &GeoVectorPrepareRequest,
    ) -> Result<(), NativeGisError> {
        let runtime = self.runtime.as_deref().ok_or_else(|| {
            NativeGisError::unavailable("product-owned native GIS runtime is unavailable")
        })?;
        geo_vector::preflight_geo_vector_prepare(runtime, request)
    }

    pub fn preflight_geo_vector_prepare_with_sha256(
        &self,
        request: &GeoVectorPrepareRequest,
    ) -> Result<String, NativeGisError> {
        let runtime = self.runtime.as_deref().ok_or_else(|| {
            NativeGisError::unavailable("product-owned native GIS runtime is unavailable")
        })?;
        geo_vector::preflight_geo_vector_prepare_with_sha256(runtime, request)
    }

    pub fn prepare_geo_vector_job(
        &self,
        request: &GeoVectorPrepareRequest,
    ) -> Result<GeoVectorPrepareOutput, NativeGisError> {
        let runtime = self.runtime.as_deref().ok_or_else(|| {
            NativeGisError::unavailable("product-owned native GIS runtime is unavailable")
        })?;
        geo_vector::prepare_geo_vector_job(runtime, request)
    }

    pub fn read_geo_vector_tile_png(
        &self,
        job_dir: &Path,
        tile_id: &str,
    ) -> Result<(GeoVectorTileMeta, Vec<u8>), NativeGisError> {
        geo_vector::read_geo_vector_tile_png(job_dir, tile_id)
    }

    pub fn read_geo_vector_tile_png_with_revision(
        &self,
        job_dir: &Path,
        tile_id: &str,
    ) -> Result<(GeoVectorTileMeta, Vec<u8>, String), NativeGisError> {
        geo_vector::read_geo_vector_tile_png_with_revision(job_dir, tile_id)
    }

    pub fn vectorize_geo_vector_annotations(
        &self,
        request: &GeoVectorVectorizeRequest,
    ) -> Result<GeoVectorVectorizeOutput, NativeGisError> {
        geo_vector::preflight_vectorize_public_without_runtime(request)?;
        let runtime = self.runtime.as_deref().ok_or_else(|| {
            NativeGisError::unavailable("product-owned native GIS runtime is unavailable")
        })?;
        geo_vector::vectorize_geo_vector_annotations(runtime, request)
    }

    #[allow(dead_code)]
    fn _import_vector_marker(&self) {}
}

/// Thread-safe lazy owner for the product GIS engine. Discovery reads only the
/// small immutable manifest. The exact native closure and requested vertical
/// grid are verified only when a GIS/DEM operation first needs them.
#[derive(Clone)]
pub struct LazyNativeGisEngine {
    identity: Option<NativeGisRuntimeIdentity>,
    vertical_grid_root: Option<std::path::PathBuf>,
    initialized: Arc<OnceLock<Result<NativeGisEngine, NativeGisError>>>,
    proj_initialized: Arc<OnceLock<Result<NativeGisEngine, NativeGisError>>>,
}

impl LazyNativeGisEngine {
    pub fn unavailable() -> Self {
        Self {
            identity: None,
            vertical_grid_root: None,
            initialized: Arc::new(OnceLock::new()),
            proj_initialized: Arc::new(OnceLock::new()),
        }
    }

    pub fn from_product_root(root: impl AsRef<Path>) -> Result<Self, NativeGisError> {
        let root = root.as_ref().to_path_buf();
        let vertical_grid_root = vertical_grid_root_for_runtime(&root);
        Self::from_product_roots(root, vertical_grid_root)
    }

    pub fn from_product_roots(
        runtime_root: impl AsRef<Path>,
        vertical_grid_root: impl AsRef<Path>,
    ) -> Result<Self, NativeGisError> {
        Ok(Self {
            identity: Some(NativeGisRuntimeIdentity::from_product_root(runtime_root)?),
            vertical_grid_root: Some(vertical_grid_root.as_ref().to_path_buf()),
            initialized: Arc::new(OnceLock::new()),
            proj_initialized: Arc::new(OnceLock::new()),
        })
    }

    pub fn from_product_root_for_coordinate(
        root: impl AsRef<Path>,
    ) -> Result<Self, NativeGisError> {
        Ok(Self {
            identity: Some(NativeGisRuntimeIdentity::from_product_root_for_proj(root)?),
            vertical_grid_root: None,
            initialized: Arc::new(OnceLock::new()),
            proj_initialized: Arc::new(OnceLock::new()),
        })
    }

    pub fn discover_product_for_coordinate() -> Self {
        Self::discover_product_for_coordinate_with(&RuntimeRootInputs::from_process())
    }

    pub fn discover_product_for_coordinate_with(inputs: &RuntimeRootInputs) -> Self {
        Self::discover_product_for_coordinate_with_probe(inputs, probe_gis_runtime_proj_library)
    }

    pub fn discover_product_for_coordinate_with_probe<F>(
        inputs: &RuntimeRootInputs,
        load_probe: F,
    ) -> Self
    where
        F: FnMut(&Path, &NativeGisRuntimeIdentity) -> Result<(), String>,
    {
        let Some((runtime_root, _)) = inputs.discover_gis_product_roots_with_probe(load_probe)
        else {
            return Self::unavailable();
        };
        Self::from_product_root_for_coordinate(runtime_root).unwrap_or_else(|_| Self::unavailable())
    }

    pub fn discover_product() -> Self {
        Self::discover_product_with(&RuntimeRootInputs::from_process())
    }

    pub fn discover_product_with(inputs: &RuntimeRootInputs) -> Self {
        Self::discover_product_with_probe(inputs, probe_gis_runtime_libraries)
    }

    pub fn discover_product_with_probe<F>(inputs: &RuntimeRootInputs, load_probe: F) -> Self
    where
        F: FnMut(&Path, &NativeGisRuntimeIdentity) -> Result<(), String>,
    {
        let Some((runtime_root, vertical_grid_root)) =
            inputs.discover_gis_product_roots_with_probe(load_probe)
        else {
            return Self::unavailable();
        };
        Self::from_product_roots(runtime_root, vertical_grid_root)
            .unwrap_or_else(|_| Self::unavailable())
    }

    pub fn is_discovered(&self) -> bool {
        self.identity.is_some()
    }

    pub fn is_initialized(&self) -> bool {
        self.initialized.get().is_some()
    }

    pub fn runtime_identity(&self) -> Option<&NativeGisRuntimeIdentity> {
        self.identity.as_ref()
    }

    pub fn vertical_grid_root(&self) -> Option<&Path> {
        self.vertical_grid_root.as_deref()
    }

    fn engine(&self) -> Result<&NativeGisEngine, NativeGisError> {
        let initialized = self.initialized.get_or_init(|| {
            let identity = self.identity.as_ref().ok_or_else(|| {
                NativeGisError::unavailable("product-owned native GIS runtime is unavailable")
            })?;
            let vertical_grid_root = self.vertical_grid_root.as_ref().ok_or_else(|| {
                NativeGisError::unavailable("product-owned vertical-grid root is unavailable")
            })?;
            NativeGisEngine::from_product_identity_and_grid_root(identity, vertical_grid_root)
        });
        initialized.as_ref().map_err(Clone::clone)
    }

    fn proj_engine(&self) -> Result<&NativeGisEngine, NativeGisError> {
        let initialized = self.proj_initialized.get_or_init(|| {
            let identity = self.identity.as_ref().ok_or_else(|| {
                NativeGisError::unavailable("product-owned native GIS runtime is unavailable")
            })?;
            NativeGisEngine::from_product_identity_for_coordinate(identity)
        });
        initialized.as_ref().map_err(Clone::clone)
    }

    pub fn inspect_dem(&self, path: impl AsRef<Path>) -> Result<Value, NativeGisError> {
        self.engine()?.inspect_dem(path)
    }

    pub fn verify_dem_pixels(&self, path: impl AsRef<Path>) -> Result<(), NativeGisError> {
        self.engine()?.verify_dem_pixels(path)
    }

    pub fn convert_dem(
        &self,
        input: impl AsRef<Path>,
        ellipsoid_output: Option<&Path>,
        sarscape_output: Option<&Path>,
        source_model: &str,
        vertical_policy: DemVerticalPolicy,
    ) -> Result<Value, NativeGisError> {
        self.engine()?.convert_dem(
            input,
            ellipsoid_output,
            sarscape_output,
            source_model,
            vertical_policy,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn crop_reproject_resample_dem(
        &self,
        input: impl AsRef<Path>,
        output: impl AsRef<Path>,
        target_crs: &str,
        crop_bbox: [f64; 4],
        width: u32,
        height: u32,
        resampling: &str,
    ) -> Result<Value, NativeGisError> {
        self.engine()?.crop_reproject_resample_dem(
            input, output, target_crs, crop_bbox, width, height, resampling,
        )
    }

    pub fn mosaic_crop_dem_tiles(
        &self,
        inputs: &[std::path::PathBuf],
        output: impl AsRef<Path>,
        crop_bbox: [f64; 4],
    ) -> Result<Value, NativeGisError> {
        self.engine()?
            .mosaic_crop_dem_tiles(inputs, output, crop_bbox)
    }

    pub fn warp_mosaic_crop_utm_dem_tiles(
        &self,
        inputs: &[std::path::PathBuf],
        output: impl AsRef<Path>,
        crop_bbox: [f64; 4],
    ) -> Result<Value, NativeGisError> {
        self.engine()?
            .warp_mosaic_crop_utm_dem_tiles(inputs, output, crop_bbox)
    }

    pub fn merge_antimeridian_dem(
        &self,
        west_input: impl AsRef<Path>,
        east_input: impl AsRef<Path>,
        output: impl AsRef<Path>,
    ) -> Result<Value, NativeGisError> {
        self.engine()?
            .merge_antimeridian_dem(west_input, east_input, output)
    }

    pub fn inspect_raster_source(&self, source: &str) -> Result<Value, NativeGisError> {
        self.engine()?.inspect_raster_source(source)
    }

    pub fn inspect_raster_file_handle(
        &self,
        file: &mut std::fs::File,
        path: &Path,
        max_mem_bytes: u64,
    ) -> Result<Value, NativeGisError> {
        self.engine()?
            .inspect_raster_file_handle(file, path, max_mem_bytes)
    }

    pub fn convert_coordinate(
        &self,
        request: &insar_core::ValidatedCoordinateInput,
    ) -> Result<Value, NativeGisError> {
        self.proj_engine()?.convert_coordinate(request)
    }

    pub fn probe_raster_pixel(
        &self,
        request: &RasterPixelProbeRequest,
    ) -> Result<Value, NativeGisError> {
        self.engine()?.probe_raster_pixel(request)
    }

    pub fn process_raster_window(
        &self,
        request: &RasterProcessRequest,
    ) -> Result<Value, NativeGisError> {
        self.engine()?.process_raster_window(request)
    }

    pub fn process_vector(&self, request: &VectorProcessRequest) -> Result<Value, NativeGisError> {
        self.engine()?.process_vector(request)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn stitch_xyz_tiles_to_geotiff(
        &self,
        tiles: &[(u32, u32, std::path::PathBuf)],
        x_min: u32,
        x_max: u32,
        y_min: u32,
        y_max: u32,
        geotransform: [f64; 6],
        projection_wkt: &str,
        output_path: &Path,
        compression: &str,
        build_pyramids: bool,
        export_format: &str,
    ) -> Result<Value, NativeGisError> {
        self.engine()?.stitch_xyz_tiles_to_geotiff(
            tiles,
            x_min,
            x_max,
            y_min,
            y_max,
            geotransform,
            projection_wkt,
            output_path,
            compression,
            build_pyramids,
            export_format,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn stitch_xyz_tiles_to_geotiff_anchored(
        &self,
        tiles: &[(u32, u32, std::path::PathBuf)],
        x_min: u32,
        x_max: u32,
        y_min: u32,
        y_max: u32,
        geotransform: [f64; 6],
        projection_wkt: &str,
        output_path: &Path,
        compression: &str,
        build_pyramids: bool,
        export_format: &str,
        expected_parent_dev_ino: Option<(u64, u64)>,
    ) -> Result<Value, NativeGisError> {
        self.engine()?.stitch_xyz_tiles_to_geotiff_anchored(
            tiles,
            x_min,
            x_max,
            y_min,
            y_max,
            geotransform,
            projection_wkt,
            output_path,
            compression,
            build_pyramids,
            export_format,
            expected_parent_dev_ino,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn stitch_xyz_tiles_to_geotiff_anchored_with_quota(
        &self,
        tiles: &[(u32, u32, std::path::PathBuf)],
        x_min: u32,
        x_max: u32,
        y_min: u32,
        y_max: u32,
        geotransform: [f64; 6],
        projection_wkt: &str,
        output_path: &Path,
        compression: &str,
        build_pyramids: bool,
        export_format: &str,
        expected_parent_dev_ino: Option<(u64, u64)>,
        reserve_disk_bytes: Option<&dyn Fn(u64) -> Result<(), NativeGisError>>,
    ) -> Result<Value, NativeGisError> {
        self.engine()?
            .stitch_xyz_tiles_to_geotiff_anchored_with_quota(
                tiles,
                x_min,
                x_max,
                y_min,
                y_max,
                geotransform,
                projection_wkt,
                output_path,
                compression,
                build_pyramids,
                export_format,
                expected_parent_dev_ino,
                reserve_disk_bytes,
            )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn stitch_xyz_tiles_to_geotiff_with_clip(
        &self,
        tiles: &[(u32, u32, std::path::PathBuf)],
        x_min: u32,
        x_max: u32,
        y_min: u32,
        y_max: u32,
        geotransform: [f64; 6],
        projection_wkt: &str,
        output_path: &Path,
        compression: &str,
        build_pyramids: bool,
        export_format: &str,
        clip_rings_lonlat: Option<&[Vec<[f64; 2]>]>,
        clip_bbox_mercator: Option<[f64; 4]>,
    ) -> Result<Value, NativeGisError> {
        self.engine()?.stitch_xyz_tiles_to_geotiff_with_clip(
            tiles,
            x_min,
            x_max,
            y_min,
            y_max,
            geotransform,
            projection_wkt,
            output_path,
            compression,
            build_pyramids,
            export_format,
            clip_rings_lonlat,
            clip_bbox_mercator,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn stitch_xyz_tiles_to_geotiff_with_clip_and_crs(
        &self,
        tiles: &[(u32, u32, std::path::PathBuf)],
        x_min: u32,
        x_max: u32,
        y_min: u32,
        y_max: u32,
        geotransform: [f64; 6],
        projection_wkt: &str,
        output_path: &Path,
        compression: &str,
        build_pyramids: bool,
        export_format: &str,
        clip_rings_lonlat: Option<&[Vec<[f64; 2]>]>,
        clip_bbox_mercator: Option<[f64; 4]>,
        target_crs: Option<&str>,
    ) -> Result<Value, NativeGisError> {
        self.engine()?
            .stitch_xyz_tiles_to_geotiff_with_clip_and_crs(
                tiles,
                x_min,
                x_max,
                y_min,
                y_max,
                geotransform,
                projection_wkt,
                output_path,
                compression,
                build_pyramids,
                export_format,
                clip_rings_lonlat,
                clip_bbox_mercator,
                target_crs,
            )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn stitch_xyz_tiles_to_geotiff_anchored_with_quota_and_clip_crs(
        &self,
        tiles: &[(u32, u32, std::path::PathBuf)],
        x_min: u32,
        x_max: u32,
        y_min: u32,
        y_max: u32,
        geotransform: [f64; 6],
        projection_wkt: &str,
        output_path: &Path,
        compression: &str,
        build_pyramids: bool,
        export_format: &str,
        expected_parent_dev_ino: Option<(u64, u64)>,
        reserve_disk_bytes: Option<&dyn Fn(u64) -> Result<(), NativeGisError>>,
        clip_rings_lonlat: Option<&[Vec<[f64; 2]>]>,
        clip_bbox_mercator: Option<[f64; 4]>,
        target_crs: Option<&str>,
    ) -> Result<Value, NativeGisError> {
        self.engine()?
            .stitch_xyz_tiles_to_geotiff_anchored_with_quota_and_clip_crs(
                tiles,
                x_min,
                x_max,
                y_min,
                y_max,
                geotransform,
                projection_wkt,
                output_path,
                compression,
                build_pyramids,
                export_format,
                expected_parent_dev_ino,
                reserve_disk_bytes,
                clip_rings_lonlat,
                clip_bbox_mercator,
                target_crs,
            )
    }

    /// Composites a semi-transparent annotation overlay tile onto a 256x256 base tile in memory.
    pub fn composite_xyz_tile_overlay_bytes(
        &self,
        base_bytes: &[u8],
        overlay_bytes: &[u8],
        output_is_png: bool,
    ) -> Result<Vec<u8>, NativeGisError> {
        self.engine()?
            .composite_xyz_tile_overlay_bytes(base_bytes, overlay_bytes, output_is_png)
    }

    pub fn crop_and_upsample_subtile(
        &self,
        tile_path: &Path,
        sub_ix: u32,
        sub_iy: u32,
        shift: u32,
    ) -> Result<bool, NativeGisError> {
        self.engine()?
            .crop_and_upsample_subtile(tile_path, sub_ix, sub_iy, shift)
    }

    pub fn crop_and_upsample_subtile_bytes(
        &self,
        bytes: &[u8],
        sub_ix: u32,
        sub_iy: u32,
        shift: u32,
        ext_hint: &str,
    ) -> Result<Option<ReservedByteBuffer>, NativeGisError> {
        self.engine()?
            .crop_and_upsample_subtile_bytes(bytes, sub_ix, sub_iy, shift, ext_hint)
    }

    pub fn verify_xyz_tile_decodable(&self, tile_path: &Path) -> Result<bool, NativeGisError> {
        self.engine()?.verify_xyz_tile_decodable(tile_path)
    }

    pub fn verify_xyz_tile_decodable_bytes(&self, bytes: &[u8]) -> Result<bool, NativeGisError> {
        self.engine()?.verify_xyz_tile_decodable_bytes(bytes)
    }

    pub fn transcode_xyz_tile_to_png_bytes(
        &self,
        bytes: &[u8],
    ) -> Result<ReservedByteBuffer, NativeGisError> {
        self.engine()?.transcode_xyz_tile_to_png_bytes(bytes)
    }

    pub fn decode_xyz_tile_rgba_bytes_reserved(
        &self,
        bytes: &[u8],
    ) -> Result<(u32, u32, ReservedByteBuffer), NativeGisError> {
        self.engine()?.decode_xyz_tile_rgba_bytes_reserved(bytes)
    }

    pub fn render_raster_preview_png(
        &self,
        raster_path: &Path,
        max_dim: u32,
    ) -> Result<(Vec<u8>, [f64; 4]), NativeGisError> {
        self.engine()?
            .render_raster_preview_png(raster_path, max_dim)
    }

    pub fn render_raster_preview_png_with_meta(
        &self,
        raster_path: &Path,
        max_dim: u32,
    ) -> Result<RasterPreviewRenderOutput, NativeGisError> {
        self.engine()?
            .render_raster_preview_png_with_meta(raster_path, max_dim)
    }

    pub fn precheck_optical_aoi_coverage(
        &self,
        request: &OpticalPrecheckRequest,
    ) -> Result<OpticalPrecheckReport, NativeGisError> {
        optical_clip::precheck_aoi_scene_coverage(request)
    }

    pub fn execute_optical_derived(
        &self,
        request: &OpticalDerivedRequest,
        interrupted: &(dyn Fn() -> bool + Sync),
        progress: &mut dyn FnMut(OpticalDerivedProgress),
    ) -> Result<OpticalDerivedResult, NativeGisError> {
        self.engine()?
            .execute_optical_derived(request, interrupted, progress)
    }

    pub fn import_vector(
        &self,
        file_name: &str,
        bytes: &[u8],
        bundle: &[(String, Vec<u8>)],
    ) -> Result<Value, NativeGisError> {
        self.engine()?.import_vector(file_name, bytes, bundle)
    }

    pub fn import_map_vector_layer(
        &self,
        file_name: &str,
        bytes: &[u8],
        bundle: &[(String, Vec<u8>)],
    ) -> Result<Value, NativeGisError> {
        if let Ok(eng) = self.engine() {
            eng.import_map_vector_layer(file_name, bytes, bundle)
        } else {
            vector::import_map_vector_layer(file_name, bytes, bundle)
        }
    }

    pub fn preflight_geo_vector_prepare(
        &self,
        request: &GeoVectorPrepareRequest,
    ) -> Result<(), NativeGisError> {
        self.engine()?.preflight_geo_vector_prepare(request)
    }

    pub fn preflight_geo_vector_prepare_with_sha256(
        &self,
        request: &GeoVectorPrepareRequest,
    ) -> Result<String, NativeGisError> {
        self.engine()?
            .preflight_geo_vector_prepare_with_sha256(request)
    }

    pub fn prepare_geo_vector_job(
        &self,
        request: &GeoVectorPrepareRequest,
    ) -> Result<GeoVectorPrepareOutput, NativeGisError> {
        self.engine()?.prepare_geo_vector_job(request)
    }

    pub fn read_geo_vector_tile_png(
        &self,
        job_dir: &Path,
        tile_id: &str,
    ) -> Result<(GeoVectorTileMeta, Vec<u8>), NativeGisError> {
        geo_vector::read_geo_vector_tile_png(job_dir, tile_id)
    }

    pub fn read_geo_vector_tile_png_with_revision(
        &self,
        job_dir: &Path,
        tile_id: &str,
    ) -> Result<(GeoVectorTileMeta, Vec<u8>, String), NativeGisError> {
        geo_vector::read_geo_vector_tile_png_with_revision(job_dir, tile_id)
    }

    pub fn vectorize_geo_vector_annotations(
        &self,
        request: &GeoVectorVectorizeRequest,
    ) -> Result<GeoVectorVectorizeOutput, NativeGisError> {
        self.engine()?.vectorize_geo_vector_annotations(request)
    }

    #[doc(hidden)]
    pub fn write_test_geotiff_u16(
        &self,
        path: &Path,
        epsg: u32,
        geotransform: [f64; 6],
        size: [i32; 2],
        nodata: Option<f64>,
        data: &[u16],
    ) -> Result<(), NativeGisError> {
        self.engine()?
            .write_test_geotiff_u16(path, epsg, geotransform, size, nodata, data)
    }

    #[doc(hidden)]
    pub fn write_test_geotiff_u8(
        &self,
        path: &Path,
        epsg: u32,
        geotransform: [f64; 6],
        size: [i32; 2],
        nodata: Option<f64>,
        data: &[u8],
    ) -> Result<(), NativeGisError> {
        self.engine()?
            .write_test_geotiff_u8(path, epsg, geotransform, size, nodata, data)
    }

    #[doc(hidden)]
    pub fn read_test_geotiff_u16(
        &self,
        path: &Path,
        band_index: i32,
    ) -> Result<TestGeoTiffReadU16, NativeGisError> {
        self.engine()?.read_test_geotiff_u16(path, band_index)
    }

    #[allow(dead_code)]
    fn _merge_marker(&self) {}
}

impl Default for LazyNativeGisEngine {
    fn default() -> Self {
        Self::unavailable()
    }
}

/// Default per-user writable runtime root, aligned with `insar_application_service::default_store_path`
/// parent directory (`<local_app_data>/EOStage`), used when optional runtime components cannot live beside
/// a read-only application executable.
pub fn default_user_runtime_root() -> std::path::PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("APPDATA")
                .filter(|v| !v.is_empty())
                .map(std::path::PathBuf::from)
        });
    #[cfg(unix)]
    let base = base.or_else(|| {
        #[cfg(target_os = "macos")]
        {
            std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(std::path::PathBuf::from)
                .map(|home| home.join("Library").join("Application Support"))
        }
        #[cfg(not(target_os = "macos"))]
        {
            std::env::var_os("XDG_DATA_HOME")
                .filter(|v| !v.is_empty())
                .map(std::path::PathBuf::from)
                .or_else(|| {
                    std::env::var_os("HOME")
                        .filter(|v| !v.is_empty())
                        .map(std::path::PathBuf::from)
                        .map(|home| home.join(".local").join("share"))
                })
        }
    });
    let base = base.unwrap_or_else(std::env::temp_dir);
    base.join("EOStage")
}

#[cfg(test)]
fn discovered_product_roots_with_candidates(
    env_override: Option<&Path>,
    executable_path: Option<&Path>,
    user_data_root: Option<&Path>,
) -> Option<(std::path::PathBuf, std::path::PathBuf)> {
    RuntimeRootInputs {
        env_override: env_override.map(Path::to_path_buf),
        executable: executable_path.map(Path::to_path_buf),
        current_dir: None,
        user_root: user_data_root.map(Path::to_path_buf).unwrap_or_default(),
        legacy_roots: Vec::new(),
    }
    .discover_gis_product_roots_with_probe(|_, _| Ok(()))
}

fn discovered_product_roots_for_executable(
    executable_path: &Path,
) -> Option<(std::path::PathBuf, std::path::PathBuf)> {
    let product_root = executable_path.parent()?;
    let direct = product_root.join("runtime/gis");
    let runtime_root = if direct.join("manifest.json").is_file() {
        direct
    } else if product_root.file_name() == Some(std::ffi::OsStr::new("MacOS")) {
        if let Some(contents) = product_root.parent() {
            let bundled = contents.join("Resources/runtime/gis");
            if bundled.join("manifest.json").is_file() {
                bundled
            } else {
                direct
            }
        } else {
            direct
        }
    } else {
        direct
    };
    let vertical_grid_root = vertical_grid_root_for_runtime(&runtime_root);
    Some((runtime_root, vertical_grid_root))
}

fn vertical_grid_root_for_runtime(runtime_root: &Path) -> std::path::PathBuf {
    let separated_grid_root = runtime_root
        .parent()
        .map(|runtime_parent| runtime_parent.join("vertical-grids"));
    match separated_grid_root {
        Some(root) if root.join("manifest.json").is_file() => root,
        _ => runtime_root.join("vertical-grids"),
    }
}

#[cfg(test)]
mod tests {
    use super::raster;
    use super::{
        import_vector, DemVerticalPolicy, LazyNativeGisEngine, NativeGisEngine, NativeGisErrorCode,
    };
    use serde_json::json;
    use std::fs;

    fn sample_shp() -> Vec<u8> {
        let points: [(f64, f64); 4] = [(100.0, 30.0), (101.0, 30.0), (101.0, 31.0), (100.0, 30.0)];
        let mut content = Vec::new();
        content.extend_from_slice(&5i32.to_le_bytes());
        for value in [100.0f64, 30.0, 101.0, 31.0] {
            content.extend_from_slice(&value.to_le_bytes());
        }
        content.extend_from_slice(&1i32.to_le_bytes());
        content.extend_from_slice(&(points.len() as i32).to_le_bytes());
        content.extend_from_slice(&0i32.to_le_bytes());
        for (x, y) in points {
            content.extend_from_slice(&x.to_le_bytes());
            content.extend_from_slice(&y.to_le_bytes());
        }
        let total_bytes = 100 + 8 + content.len();
        let mut shp = vec![0u8; 100];
        shp[0..4].copy_from_slice(&9994i32.to_be_bytes());
        shp[24..28].copy_from_slice(&((total_bytes / 2) as i32).to_be_bytes());
        shp[32..36].copy_from_slice(&5i32.to_le_bytes());
        shp[36..44].copy_from_slice(&100.0f64.to_le_bytes());
        shp[44..52].copy_from_slice(&30.0f64.to_le_bytes());
        shp[52..60].copy_from_slice(&101.0f64.to_le_bytes());
        shp[60..68].copy_from_slice(&31.0f64.to_le_bytes());
        shp.extend_from_slice(&1i32.to_be_bytes());
        shp.extend_from_slice(&((content.len() / 2) as i32).to_be_bytes());
        shp.extend_from_slice(&content);
        shp
    }

    fn sample_dbf() -> Vec<u8> {
        let mut dbf = vec![0u8; 65 + 11 + 1];
        dbf[0] = 3;
        dbf[4..8].copy_from_slice(&1u32.to_le_bytes());
        dbf[8..10].copy_from_slice(&65u16.to_le_bytes());
        dbf[10..12].copy_from_slice(&11u16.to_le_bytes());
        dbf[32..36].copy_from_slice(b"name");
        dbf[43] = b'C';
        dbf[48] = 10;
        dbf[64] = 0x0d;
        dbf[65] = b' ';
        dbf[66..70].copy_from_slice(b"Area");
        dbf[76] = 0x1a;
        dbf
    }

    fn stored_zip(name: &[u8], payload: &[u8]) -> Vec<u8> {
        stored_zip_entries(&[(name, payload)])
    }

    fn stored_zip_entries(entries: &[(&[u8], &[u8])]) -> Vec<u8> {
        let mut zip = Vec::new();
        let mut central_records: Vec<(u32, &[u8], &[u8])> = Vec::with_capacity(entries.len());
        for (name, payload) in entries {
            let local_offset = zip.len() as u32;
            zip.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            zip.extend_from_slice(&20u16.to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(&0u32.to_le_bytes());
            zip.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            zip.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            zip.extend_from_slice(&(name.len() as u16).to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(name);
            zip.extend_from_slice(payload);
            central_records.push((local_offset, name, payload));
        }
        let central_offset = zip.len() as u32;
        for (local_offset, name, payload) in central_records {
            zip.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            zip.extend_from_slice(&20u16.to_le_bytes());
            zip.extend_from_slice(&20u16.to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(&0u32.to_le_bytes());
            zip.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            zip.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            zip.extend_from_slice(&(name.len() as u16).to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(&0u32.to_le_bytes());
            zip.extend_from_slice(&local_offset.to_le_bytes());
            zip.extend_from_slice(name);
        }
        let count = entries.len() as u16;
        zip.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&count.to_le_bytes());
        zip.extend_from_slice(&count.to_le_bytes());
        zip.extend_from_slice(&((zip.len() as u32) - central_offset).to_le_bytes());
        zip.extend_from_slice(&central_offset.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip
    }

    #[test]
    fn native_vector_codec_handles_kml_without_python_or_worker() {
        let kml = br#"<?xml version="1.0"?><kml xmlns="http://www.opengis.net/kml/2.2"><Placemark><name>Test AOI</name><Polygon><outerBoundaryIs><LinearRing><coordinates>100,30 101,30 101,31 100,30</coordinates></LinearRing></outerBoundaryIs></Polygon></Placemark></kml>"#;
        let preview = NativeGisEngine::unavailable()
            .import_vector("boundary.kml", kml, &[])
            .expect("KML must be native and must not require the compatibility Worker");
        assert_eq!(preview["ok"], true);
        assert_eq!(preview["source_kind"], "content");
        assert_eq!(preview["total_features"], 1);
        assert_eq!(preview["display_field"], "name");
        assert_eq!(preview["features"][0]["name"], "Test AOI");
    }

    #[test]
    fn lazy_product_discovery_reads_only_the_small_manifest_until_gis_first_use() {
        let root = std::env::temp_dir().join(format!(
            "insar-studio-lazy-gis-discovery-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("runtime root");
        fs::write(
            root.join("manifest.json"),
            serde_json::to_vec(&json!({
                "schema_version": 1,
                "runtime_id": "lazy-test-runtime",
                "gdal_version": "3.10.0",
                "proj_version": "9.5.1",
                "gdal_library": "bin/gdal.dll",
                "proj_library": "bin/proj.dll",
                "proj_data_dir": "share/proj",
                "gdal_data_dir": "share/gdal",
                "proj_network": "disabled",
                "drivers": ["GTiff", "ENVI"],
                "files": [{
                    "relative_path": "vertical-grids/egm2008/missing-80mb-grid.tif",
                    "bytes": 80585622,
                    "sha256": "0000000000000000000000000000000000000000000000000000000000000000"
                }]
            }))
            .expect("manifest JSON"),
        )
        .expect("manifest file");

        let lazy = LazyNativeGisEngine::from_product_root(&root)
            .expect("cheap discovery must not require DLLs, data trees, or grids");
        assert!(lazy.is_discovered());
        assert!(!lazy.is_initialized());
        assert_eq!(
            lazy.runtime_identity()
                .map(|identity| identity.runtime_id()),
            Some("lazy-test-runtime")
        );

        let error = lazy
            .inspect_dem(root.join("missing-dem.tif"))
            .expect_err("first GIS use performs fail-closed runtime verification");
        assert_eq!(error.code(), NativeGisErrorCode::GisEngineUnavailable);
        assert!(lazy.is_initialized());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn lazy_product_runtime_accepts_a_separate_vertical_grid_root() {
        let root = std::env::temp_dir().join(format!(
            "insar-studio-split-gis-discovery-{}",
            std::process::id()
        ));
        let runtime_root = root.join("runtime/gis");
        let grid_root = root.join("runtime/vertical-grids");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&runtime_root).expect("runtime root");
        fs::create_dir_all(&grid_root).expect("grid root");
        fs::write(
            runtime_root.join("manifest.json"),
            serde_json::to_vec(&json!({
                "schema_version": 1,
                "runtime_id": "split-test-runtime",
                "gdal_version": "3.10.0",
                "proj_version": "9.5.1",
                "gdal_library": "bin/gdal.dll",
                "proj_library": "bin/proj.dll",
                "proj_data_dir": "share/proj",
                "gdal_data_dir": "share/gdal",
                "proj_network": "disabled",
                "drivers": ["GTiff", "ENVI"],
                "files": []
            }))
            .expect("manifest JSON"),
        )
        .expect("manifest file");
        fs::write(grid_root.join("manifest.json"), "[]").expect("grid manifest");

        let lazy = LazyNativeGisEngine::from_product_root(&runtime_root)
            .expect("product runtime must prefer the separated sibling vertical-grid root");
        assert!(lazy.is_discovered());
        assert_eq!(
            lazy.vertical_grid_root.as_deref(),
            Some(grid_root.as_path())
        );
        assert_eq!(
            lazy.runtime_identity()
                .map(|identity| identity.runtime_id()),
            Some("split-test-runtime")
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn native_vector_codec_handles_shapefile_bundle_and_dbf_display_name() {
        let preview = import_vector(
            "boundary.shp",
            &sample_shp(),
            &[("boundary.dbf".to_owned(), sample_dbf())],
        )
        .expect("Shapefile must be native");
        assert_eq!(preview["total_features"], 1);
        assert_eq!(preview["display_field"], "name");
        assert_eq!(preview["features"][0]["name"], "Area");
        assert_eq!(
            preview["geojson"]["features"][0]["geometry"]["type"],
            "Polygon"
        );
    }

    #[test]
    fn projected_shapefile_fails_closed_without_a_product_proj_runtime() {
        let error = import_vector(
            "boundary.shp",
            &sample_shp(),
            &[(
                "boundary.prj".to_owned(),
                b"PROJCS[\"reviewed projected fixture\"]".to_vec(),
            )],
        )
        .expect_err("projected Shapefile must not be interpreted as EPSG:4326");
        assert_eq!(error.code().as_str(), "GIS_ENGINE_UNAVAILABLE");
    }

    #[test]
    fn native_vector_codec_handles_kmz_without_a_python_zip_reader() {
        let kml = br#"<kml><Placemark><Polygon><outerBoundaryIs><LinearRing><coordinates>100,30 101,30 101,31 100,30</coordinates></LinearRing></outerBoundaryIs></Polygon></Placemark></kml>"#;
        let zip = stored_zip(b"doc.kml", kml);
        let preview = import_vector("boundary.kmz", &zip, &[]).expect("KMZ must be native");
        assert_eq!(preview["total_features"], 1);
        assert_eq!(
            preview["geojson"]["features"][0]["geometry"]["type"],
            "Polygon"
        );
    }

    #[test]
    fn native_vector_codec_handles_zip_shapefile_bundle() {
        let shp = sample_shp();
        let dbf = sample_dbf();
        let zip = stored_zip_entries(&[
            (b"nested/boundary.shp", shp.as_slice()),
            (b"nested/boundary.dbf", dbf.as_slice()),
        ]);
        let preview =
            import_vector("boundary.zip", &zip, &[]).expect("ZIP Shapefile bundle must be native");
        assert_eq!(preview["total_features"], 1);
        assert_eq!(preview["display_field"], "name");
        assert_eq!(preview["features"][0]["name"], "Area");
        assert_eq!(
            preview["geojson"]["features"][0]["geometry"]["type"],
            "Polygon"
        );
    }

    #[test]
    fn native_vector_codec_rejects_non_polygon_geometry_with_stable_code() {
        let error = import_vector(
            "boundary.geojson",
            json!({"type":"Point","coordinates":[100,30]})
                .to_string()
                .as_bytes(),
            &[],
        )
        .expect_err("Point is outside the AOI contract");
        assert_eq!(error.code().as_str(), "AOI_GEOMETRY_INVALID");
    }

    #[test]
    fn kml_multi_geometry_polygon_collapses_consecutive_duplicates_and_normalizes_zero() {
        let kml = br#"<?xml version="1.0" encoding="UTF-8"?>
<kml xmlns="http://www.opengis.net/kml/2.2">
  <Document>
    <Placemark>
      <name>QGIS Multi</name>
      <MultiGeometry>
        <Polygon>
          <outerBoundaryIs>
            <LinearRing>
              <coordinates>
                -0.0,30.0,0 0.0,30.0,0 1.0,30.0,0 1.0,30.0,0 1.0,31.0,0 0.0,30.0,0
              </coordinates>
            </LinearRing>
          </outerBoundaryIs>
        </Polygon>
      </MultiGeometry>
    </Placemark>
  </Document>
</kml>"#;
        let preview = import_vector("qgis_multi.kml", kml, &[])
            .expect("KML MultiGeometry Polygon with consecutive duplicates must import cleanly");
        assert_eq!(preview["total_features"], 1);
        assert_eq!(preview["features"][0]["name"], "QGIS Multi");
        let ring = preview["geojson"]["features"][0]["geometry"]["coordinates"][0]
            .as_array()
            .expect("outer ring");
        assert_eq!(ring.len(), 4);
        assert_eq!(ring[0], json!([0.0, 30.0]));
        assert_eq!(ring[1], json!([1.0, 30.0]));
        assert_eq!(ring[2], json!([1.0, 31.0]));
        assert_eq!(ring[3], json!([0.0, 30.0]));
        assert!(!ring[0][0].as_f64().unwrap().is_sign_negative());
        assert!(!ring[3][0].as_f64().unwrap().is_sign_negative());
    }

    #[test]
    fn kml_unclosed_triangle_auto_closes_and_kmz_wrapper_deduplicates_vertices() {
        let kml = br#"<kml><Placemark><name>Tri</name><Polygon><outerBoundaryIs><LinearRing><coordinates>100,30 101,30 101,31</coordinates></LinearRing></outerBoundaryIs></Polygon></Placemark></kml>"#;
        let preview = import_vector("unclosed_tri.kml", kml, &[])
            .expect("unclosed 3-point KML triangle should auto-close");
        let ring = preview["geojson"]["features"][0]["geometry"]["coordinates"][0]
            .as_array()
            .expect("outer ring");
        assert_eq!(ring.len(), 4);
        assert_eq!(ring.first(), ring.last());

        let dup_kml = br#"<kml><Placemark><name>DupKmz</name><Polygon><outerBoundaryIs><LinearRing><coordinates>100,30 100,30 101,30 101,31 100,30</coordinates></LinearRing></outerBoundaryIs></Polygon></Placemark></kml>"#;
        let kmz = stored_zip(b"doc.kml", dup_kml);
        let kmz_preview =
            import_vector("dup.kmz", &kmz, &[]).expect("KMZ wrapper must deduplicate vertices");
        let kmz_ring = kmz_preview["geojson"]["features"][0]["geometry"]["coordinates"][0]
            .as_array()
            .expect("kmz outer ring");
        assert_eq!(kmz_ring.len(), 4);
        assert_eq!(kmz_ring.first(), kmz_ring.last());
    }

    #[test]
    fn kml_degenerate_rings_fail_closed_with_aoi_geometry_invalid() {
        let cases = [
            ("all_identical", "100,30 100,30 100,30 100,30"),
            ("collapsed_two_unique", "100,30 101,30 101,30 100,30"),
            ("unclosed_two_unique", "100,30 101,30"),
            ("empty", ""),
            ("nan", "NaN,30 101,30 101,31 100,30"),
            ("inf", "inf,30 101,30 101,31 100,30"),
            ("neg_inf", "100,-inf 101,30 101,31 100,30"),
            ("malformed", "100,30 101,not_a_num 101,31 100,30"),
            ("missing_y", "100 101,30 101,31 100,30"),
        ];
        for (label, coords) in cases {
            let kml = format!(
                r#"<kml><Placemark><Polygon><outerBoundaryIs><LinearRing><coordinates>{coords}</coordinates></LinearRing></outerBoundaryIs></Polygon></Placemark></kml>"#
            );
            let error = import_vector(&format!("{label}.kml"), kml.as_bytes(), &[])
                .expect_err(&format!("KML case {label} must fail closed"));
            assert_eq!(
                error.code(),
                NativeGisErrorCode::AoiGeometryInvalid,
                "case {label} returned unexpected error: {error}"
            );
        }
    }

    #[test]
    fn geojson_and_shapefile_polygons_collapse_consecutive_duplicates_and_fail_closed() {
        let geojson = json!({
            "type": "FeatureCollection",
            "features": [{
                "type": "Feature",
                "properties": { "name": "DupGJ" },
                "geometry": {
                    "type": "Polygon",
                    "coordinates": [[
                        [-0.0, 30.0],
                        [0.0, 30.0],
                        [1.0, 30.0],
                        [1.0, 30.0],
                        [1.0, 31.0],
                        [-0.0, 30.0]
                    ]]
                }
            }]
        });
        let preview = import_vector("dup.geojson", geojson.to_string().as_bytes(), &[])
            .expect("GeoJSON with consecutive duplicates must import cleanly");
        let ring = preview["geojson"]["features"][0]["geometry"]["coordinates"][0]
            .as_array()
            .expect("GeoJSON ring");
        assert_eq!(ring.len(), 4);
        assert_eq!(ring[0], json!([0.0, 30.0]));
        assert_eq!(ring[3], json!([0.0, 30.0]));
        assert!(!ring[0][0].as_f64().unwrap().is_sign_negative());

        let degenerate_gj = json!({
            "type": "Polygon",
            "coordinates": [[[100.0, 30.0], [100.0, 30.0], [101.0, 30.0], [100.0, 30.0]]]
        });
        let err = import_vector("degen.geojson", degenerate_gj.to_string().as_bytes(), &[])
            .expect_err("GeoJSON collapsing below 4 vertices must fail closed");
        assert_eq!(err.code(), NativeGisErrorCode::AoiGeometryInvalid);

        // Build a Shapefile Polygon with consecutive duplicate vertex + -0.0.
        let build_shp = |points: &[(f64, f64)]| -> Vec<u8> {
            let mut content = Vec::new();
            content.extend_from_slice(&5i32.to_le_bytes());
            for value in [0.0f64, 30.0, 1.0, 31.0] {
                content.extend_from_slice(&value.to_le_bytes());
            }
            content.extend_from_slice(&1i32.to_le_bytes());
            content.extend_from_slice(&(points.len() as i32).to_le_bytes());
            content.extend_from_slice(&0i32.to_le_bytes());
            for (x, y) in points {
                content.extend_from_slice(&x.to_le_bytes());
                content.extend_from_slice(&y.to_le_bytes());
            }
            let total_bytes = 100 + 8 + content.len();
            let mut shp = vec![0u8; 100];
            shp[0..4].copy_from_slice(&9994i32.to_be_bytes());
            shp[24..28].copy_from_slice(&((total_bytes / 2) as i32).to_be_bytes());
            shp[32..36].copy_from_slice(&5i32.to_le_bytes());
            shp[36..44].copy_from_slice(&0.0f64.to_le_bytes());
            shp[44..52].copy_from_slice(&30.0f64.to_le_bytes());
            shp[52..60].copy_from_slice(&1.0f64.to_le_bytes());
            shp[60..68].copy_from_slice(&31.0f64.to_le_bytes());
            shp.extend_from_slice(&1i32.to_be_bytes());
            shp.extend_from_slice(&((content.len() / 2) as i32).to_be_bytes());
            shp.extend_from_slice(&content);
            shp
        };
        let dup_shp = build_shp(&[
            (-0.0, 30.0),
            (0.0, 30.0),
            (1.0, 30.0),
            (1.0, 30.0),
            (1.0, 31.0),
            (0.0, 30.0),
        ]);
        let shp_preview = import_vector("dup.shp", &dup_shp, &[])
            .expect("Shapefile with consecutive duplicates must import cleanly");
        let shp_ring = shp_preview["geojson"]["features"][0]["geometry"]["coordinates"][0]
            .as_array()
            .expect("Shapefile ring");
        assert_eq!(shp_ring.len(), 4);
        assert_eq!(shp_ring[0], json!([0.0, 30.0]));
        assert!(!shp_ring[0][0].as_f64().unwrap().is_sign_negative());

        let degen_shp = build_shp(&[(0.0, 30.0), (0.0, 30.0), (1.0, 30.0), (0.0, 30.0)]);
        let shp_err = import_vector("degen.shp", &degen_shp, &[])
            .expect_err("Shapefile collapsing below 4 vertices must fail closed");
        assert_eq!(shp_err.code(), NativeGisErrorCode::AoiGeometryInvalid);
    }

    #[test]
    fn kml_and_geojson_reject_malformed_extra_ordinates_and_empty_kml_boundaries() {
        let bad_kml_ordinates = [
            ("alpha_z", "100,30,abc 101,30,0 101,31,0 100,30,0"),
            ("nan_z", "100,30,NaN 101,30,0 101,31,0 100,30,0"),
            ("inf_z", "100,30,inf 101,30,0 101,31,0 100,30,0"),
            ("trailing_comma", "100,30, 101,30,0 101,31,0 100,30,0"),
        ];
        for (label, coords) in bad_kml_ordinates {
            let kml = format!(
                r#"<kml><Placemark><Polygon><outerBoundaryIs><LinearRing><coordinates>{coords}</coordinates></LinearRing></outerBoundaryIs></Polygon></Placemark></kml>"#
            );
            let err = import_vector(&format!("{label}.kml"), kml.as_bytes(), &[])
                .expect_err(&format!("KML {label} must reject invalid extra ordinate"));
            assert_eq!(err.code(), NativeGisErrorCode::AoiGeometryInvalid);
        }

        let empty_boundary_kmls = [
            (
                "self_closing_outer_coords",
                r#"<kml><Placemark><Polygon><outerBoundaryIs><LinearRing><coordinates/></LinearRing></outerBoundaryIs></Polygon></Placemark></kml>"#,
            ),
            (
                "self_closing_inner_coords",
                r#"<kml><Placemark><Polygon><outerBoundaryIs><LinearRing><coordinates>100,30 102,30 102,32 100,32 100,30</coordinates></LinearRing></outerBoundaryIs><innerBoundaryIs><LinearRing><coordinates/></LinearRing></innerBoundaryIs></Polygon></Placemark></kml>"#,
            ),
            (
                "empty_inner_ring",
                r#"<kml><Placemark><Polygon><outerBoundaryIs><LinearRing><coordinates>100,30 102,30 102,32 100,32 100,30</coordinates></LinearRing></outerBoundaryIs><innerBoundaryIs><LinearRing/></innerBoundaryIs></Polygon></Placemark></kml>"#,
            ),
            (
                "self_closing_inner_boundary",
                r#"<kml><Placemark><Polygon><outerBoundaryIs><LinearRing><coordinates>100,30 102,30 102,32 100,32 100,30</coordinates></LinearRing></outerBoundaryIs><innerBoundaryIs/></Polygon></Placemark></kml>"#,
            ),
            (
                "self_closing_outer_boundary",
                r#"<kml><Placemark><Polygon><outerBoundaryIs/></Polygon></Placemark></kml>"#,
            ),
        ];
        for (label, kml) in empty_boundary_kmls {
            let err = import_vector(&format!("{label}.kml"), kml.as_bytes(), &[])
                .expect_err(&format!("KML {label} must fail closed on empty boundary"));
            assert_eq!(err.code(), NativeGisErrorCode::AoiGeometryInvalid);
        }

        let bad_geojson_ordinates = [
            json!({"type":"Polygon","coordinates":[[[100.0,30.0,"bad"],[101.0,30.0,0.0],[101.0,31.0,0.0],[100.0,30.0,0.0]]]}),
            json!({"type":"Polygon","coordinates":[[[100.0,30.0,null],[101.0,30.0,0.0],[101.0,31.0,0.0],[100.0,30.0,0.0]]]}),
            json!({"type":"Polygon","coordinates":[[[100.0,30.0,true],[101.0,30.0,0.0],[101.0,31.0,0.0],[100.0,30.0,0.0]]]}),
        ];
        for (idx, gj) in bad_geojson_ordinates.iter().enumerate() {
            let err = import_vector(
                &format!("bad_z_{idx}.geojson"),
                gj.to_string().as_bytes(),
                &[],
            )
            .expect_err("GeoJSON with malformed extra ordinate must fail closed");
            assert_eq!(err.code(), NativeGisErrorCode::AoiGeometryInvalid);
        }

        let valid_3d_gj = json!({
            "type": "Polygon",
            "coordinates": [[[100.0, 30.0, -0.0], [101.0, 30.0, 12.5], [101.0, 31.0, 12.5], [100.0, 30.0, 0.0]]]
        });
        let preview = import_vector("valid_3d.geojson", valid_3d_gj.to_string().as_bytes(), &[])
            .expect("valid finite 3D GeoJSON ordinates must pass");
        let z0 = preview["geojson"]["features"][0]["geometry"]["coordinates"][0][0][2]
            .as_f64()
            .expect("z ordinate preserved");
        assert_eq!(z0, 0.0);
        assert!(!z0.is_sign_negative());
    }

    #[test]
    #[ignore = "requires optional native GIS runtime and INSAR_NATIVE_GIS_* fixture inputs"]
    fn configured_product_runtime_inspects_a_bounded_dem_without_system_search() {
        let root = std::env::var("INSAR_NATIVE_GIS_RUNTIME_ROOT")
            .expect("INSAR_NATIVE_GIS_RUNTIME_ROOT must be set");
        let dem = std::env::var("INSAR_NATIVE_GIS_DEM").expect("INSAR_NATIVE_GIS_DEM must be set");
        let engine = NativeGisEngine::from_product_root(root).expect("configured GIS runtime");
        assert!(engine.is_available());
        let preview = engine.inspect_dem(dem).expect("bounded DEM inspection");
        assert_eq!(preview["ok"], true);
        assert_eq!(preview["metadata"]["driver"], "GTiff");
        let transform = preview["metadata"]["geotransform"]
            .as_array()
            .expect("native affine georeference");
        assert_eq!(transform.len(), 6);
        assert!(transform
            .iter()
            .all(|value| value.as_f64().is_some_and(f64::is_finite)));
        assert_ne!(transform[1].as_f64().unwrap(), 0.0);
        assert_ne!(transform[5].as_f64().unwrap(), 0.0);
        println!(
            "native_geotransform={}",
            preview["metadata"]["geotransform"]
        );
    }

    #[test]
    #[ignore = "requires optional native GIS runtime and INSAR_NATIVE_GIS_* fixture inputs"]
    fn configured_product_runtime_executes_a_bounded_native_dem_without_worker_fallback() {
        let root = std::env::var("INSAR_NATIVE_GIS_RUNTIME_ROOT")
            .expect("INSAR_NATIVE_GIS_RUNTIME_ROOT must be set");
        let dem = std::env::var("INSAR_NATIVE_GIS_DEM").expect("INSAR_NATIVE_GIS_DEM must be set");
        let output_root = std::env::var("INSAR_NATIVE_GIS_OUTPUT_ROOT")
            .expect("INSAR_NATIVE_GIS_OUTPUT_ROOT must be set");
        let engine = NativeGisEngine::from_product_root(root).expect("configured GIS runtime");
        let output_root = std::path::PathBuf::from(output_root);
        std::fs::create_dir_all(&output_root).expect("native DEM output directory");
        let ellipsoid = output_root.join("native_ellipsoid.tif");
        let sarscape = output_root.join("native_dem");
        let result = engine
            .convert_dem(
                &dem,
                Some(&ellipsoid),
                Some(&sarscape),
                "EGM96",
                DemVerticalPolicy::GridTransform,
            )
            .expect("bounded native DEM conversion");
        assert_eq!(result["ok"], true);
        assert_eq!(result["executed"], true);
        assert!(ellipsoid.is_file());
        assert!(sarscape.is_file());
        assert!(sarscape.with_file_name("native_dem.hdr").is_file());
        assert!(sarscape.with_file_name("native_dem.sml").is_file());
        let header = std::fs::read_to_string(sarscape.with_file_name("native_dem.hdr"))
            .expect("native ENVI header");
        assert!(header.contains("data type = 4"));
        assert!(header.contains("interleave = bsq"));
    }

    #[test]
    #[ignore = "requires optional native GIS runtime and INSAR_NATIVE_GIS_* fixture inputs"]
    fn configured_product_runtime_executes_egm2008_without_egm96_fallback() {
        let root = std::env::var("INSAR_NATIVE_GIS_RUNTIME_ROOT")
            .expect("INSAR_NATIVE_GIS_RUNTIME_ROOT must be set");
        let dem = std::env::var("INSAR_NATIVE_GIS_DEM").expect("INSAR_NATIVE_GIS_DEM must be set");
        let output_root = std::env::var("INSAR_NATIVE_GIS_EGM2008_OUTPUT_ROOT")
            .expect("INSAR_NATIVE_GIS_EGM2008_OUTPUT_ROOT must be set");
        let engine = NativeGisEngine::from_product_root(root).expect("configured GIS runtime");
        let input_preview = engine
            .inspect_dem(&dem)
            .expect("native EGM2008 input inspection");
        let output_root = std::path::PathBuf::from(output_root);
        std::fs::create_dir_all(&output_root).expect("native EGM2008 output directory");
        let ellipsoid = output_root.join("native_egm2008_ellipsoid.tif");
        let result = engine
            .convert_dem(
                &dem,
                Some(&ellipsoid),
                None,
                "EGM2008",
                DemVerticalPolicy::GridTransform,
            )
            .expect("bounded native EGM2008 conversion");
        assert_eq!(result["ok"], true);
        assert_eq!(result["source_vertical_datum"], "EGM2008");
        assert!(ellipsoid.is_file());
        let output_preview = engine
            .inspect_dem(&ellipsoid)
            .expect("native EGM2008 output inspection");
        assert_eq!(output_preview["metadata"]["driver"], "GTiff");
        assert_eq!(output_preview["metadata"]["width"], 4);
        assert_eq!(output_preview["metadata"]["height"], 4);
        assert_eq!(
            output_preview["metadata"]["area_or_point"], input_preview["metadata"]["area_or_point"],
            "vertical conversion must preserve the source pixel registration convention"
        );
    }

    #[test]
    #[ignore = "requires optional native GIS runtime and INSAR_NATIVE_GIS_* fixture inputs"]
    fn configured_product_runtime_preserves_point_registration_through_egm2008() {
        let root = std::env::var("INSAR_NATIVE_GIS_RUNTIME_ROOT")
            .expect("INSAR_NATIVE_GIS_RUNTIME_ROOT must be set");
        let dem = std::env::var("INSAR_NATIVE_GIS_POINT_DEM")
            .expect("INSAR_NATIVE_GIS_POINT_DEM must be set");
        let engine = NativeGisEngine::from_product_root(root).expect("configured GIS runtime");
        let input_preview = engine
            .inspect_dem(&dem)
            .expect("Point DEM input inspection");
        assert_eq!(input_preview["metadata"]["area_or_point"], "Point");
        let output_root = std::env::temp_dir().join(format!(
            "sceneport-dem-point-registration-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&output_root);
        std::fs::create_dir_all(&output_root).expect("Point DEM output directory");
        let ellipsoid = output_root.join("point_ellipsoid.tif");
        let sarscape = output_root.join("point_dem");
        engine
            .convert_dem(
                &dem,
                Some(&ellipsoid),
                Some(&sarscape),
                "EGM2008",
                DemVerticalPolicy::GridTransform,
            )
            .expect("Point DEM EGM2008 conversion");
        let output_preview = engine
            .inspect_dem(&ellipsoid)
            .expect("Point DEM output inspection");
        assert_eq!(output_preview["metadata"]["area_or_point"], "Point");
        assert_eq!(
            output_preview["metadata"]["geotransform"],
            input_preview["metadata"]["geotransform"]
        );
        let sarscape_preview = engine
            .inspect_dem(&sarscape)
            .expect("Point SARscape DEM output inspection");
        assert_eq!(sarscape_preview["metadata"]["driver"], "ENVI");
        assert_eq!(
            sarscape_preview["metadata"]["geotransform"], input_preview["metadata"]["geotransform"],
            "SARscape map info must reopen on the same Point grid"
        );
        std::fs::remove_dir_all(output_root).expect("remove Point DEM test output");
    }

    #[test]
    #[ignore = "requires optional native GIS runtime and INSAR_NATIVE_GIS_* fixture inputs"]
    fn configured_product_runtime_preserves_nodata_through_vertical_conversion() {
        let root = std::env::var("INSAR_NATIVE_GIS_RUNTIME_ROOT")
            .expect("INSAR_NATIVE_GIS_RUNTIME_ROOT must be set");
        let nodata_dem = std::env::var("INSAR_NATIVE_GIS_NODATA_DEM")
            .expect("INSAR_NATIVE_GIS_NODATA_DEM must be set");
        let output_root = std::env::var("INSAR_NATIVE_GIS_NODATA_OUTPUT_ROOT")
            .expect("INSAR_NATIVE_GIS_NODATA_OUTPUT_ROOT must be set");
        let engine = NativeGisEngine::from_product_root(root).expect("configured GIS runtime");
        let input_preview = engine
            .inspect_dem(&nodata_dem)
            .expect("native nodata input inspection");
        assert_eq!(input_preview["metadata"]["nodata"], -9999.0);
        let output_root = std::path::PathBuf::from(output_root);
        std::fs::create_dir_all(&output_root).expect("native nodata output directory");
        let ellipsoid = output_root.join("native_nodata_ellipsoid.tif");
        engine
            .convert_dem(
                &nodata_dem,
                Some(&ellipsoid),
                None,
                "EGM96",
                DemVerticalPolicy::GridTransform,
            )
            .expect("native nodata conversion");
        let output_preview = engine
            .inspect_dem(&ellipsoid)
            .expect("native nodata output inspection");
        assert_eq!(output_preview["metadata"]["nodata"], -9999.0);
    }

    #[test]
    #[ignore = "requires optional native GIS runtime and INSAR_NATIVE_GIS_* fixture inputs"]
    fn configured_product_runtime_checks_forward_and_reverse_vertical_references() {
        let root = std::env::var("INSAR_NATIVE_GIS_RUNTIME_ROOT")
            .expect("INSAR_NATIVE_GIS_RUNTIME_ROOT must be set");
        let engine = NativeGisEngine::from_product_root(root).expect("configured GIS runtime");
        let runtime = engine.runtime.as_deref().expect("native runtime");
        for (model, expected_forward) in [
            ("EGM96", 68.077_068_328_857_42),
            ("EGM2008", 65.756_599_426_269_53),
        ] {
            let grid = engine
                .vertical_grids()
                .required_path(model)
                .expect("admitted vertical grid");
            let (forward, reverse) =
                raster::vertical_reference_round_trip(runtime, &grid, 100.125, 30.875, 100.0)
                    .expect("native forward/reverse vertical reference");
            println!("native_vertical_reference model={model} forward={forward} reverse={reverse}");
            assert!((forward - expected_forward).abs() < 0.0001);
            assert!((reverse - 100.0).abs() < 0.0001);
        }
    }

    #[test]
    #[ignore = "requires optional native GIS runtime and INSAR_NATIVE_GIS_* fixture inputs"]
    fn configured_product_runtime_crops_reprojects_and_resamples_without_worker() {
        let root = std::env::var("INSAR_NATIVE_GIS_RUNTIME_ROOT")
            .expect("INSAR_NATIVE_GIS_RUNTIME_ROOT must be set");
        let dem = std::env::var("INSAR_NATIVE_GIS_CROP_REPROJECT_INPUT")
            .expect("INSAR_NATIVE_GIS_CROP_REPROJECT_INPUT must be set");
        let output_root = std::env::var("INSAR_NATIVE_GIS_CROP_REPROJECT_OUTPUT_ROOT")
            .expect("INSAR_NATIVE_GIS_CROP_REPROJECT_OUTPUT_ROOT must be set");
        let engine = NativeGisEngine::from_product_root(root).expect("configured GIS runtime");
        let output_root = std::path::PathBuf::from(output_root);
        std::fs::create_dir_all(&output_root).expect("native crop/reproject output directory");
        let mercator = |degrees: f64| degrees.to_radians() * 6_378_137.0;
        let mercator_y = |degrees: f64| {
            let radians = degrees.to_radians();
            6_378_137.0 * (std::f64::consts::FRAC_PI_4 + radians / 2.0).tan().ln()
        };
        let output = output_root.join("native_crop_reprojected.tif");
        let result = engine
            .crop_reproject_resample_dem(
                &dem,
                &output,
                "EPSG:3857",
                [
                    mercator(100.0),
                    mercator_y(30.5),
                    mercator(100.5),
                    mercator_y(31.0),
                ],
                2,
                2,
                "bilinear",
            )
            .expect("native crop/reproject/resample");
        assert_eq!(result["operation"], "crop_reproject_resample");
        assert_eq!(result["resampling"], "bilinear");
        let preview = engine
            .inspect_dem(&output)
            .expect("native crop/reproject output inspection");
        assert_eq!(preview["metadata"]["driver"], "GTiff");
        assert_eq!(preview["metadata"]["width"], 2);
        assert_eq!(preview["metadata"]["height"], 2);
        assert!(preview["metadata"]["crs"]
            .as_str()
            .is_some_and(|value| value.contains("3857") || value.contains("Mercator")));
    }

    #[test]
    fn unavailable_native_engine_fails_closed_without_a_worker_fallback() {
        let error = NativeGisEngine::unavailable()
            .convert_dem(
                "missing.tif",
                Some(std::path::Path::new("out.tif")),
                None,
                "EGM2008",
                DemVerticalPolicy::GridTransform,
            )
            .expect_err("native DEM execution must not fall back to a Worker");
        assert_eq!(error.code(), NativeGisErrorCode::GisEngineUnavailable);
    }

    #[test]
    #[ignore = "requires optional native GIS runtime (run scripts/run_native_gis_tests.sh with INSAR_GIS_RUNTIME_ROOT)"]
    fn concurrent_from_product_root_initialization_is_race_free() {
        let root = std::env::var("INSAR_GIS_RUNTIME_ROOT")
            .expect("INSAR_GIS_RUNTIME_ROOT must point to runtime/gis");
        assert!(
            std::path::Path::new(&root).join("manifest.json").is_file(),
            "INSAR_GIS_RUNTIME_ROOT must contain manifest.json: {root}"
        );
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(16));
        let mut handles = Vec::with_capacity(16);
        for _ in 0..16 {
            let root = root.clone();
            let barrier = std::sync::Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                for _ in 0..4 {
                    let engine =
                        NativeGisEngine::from_product_root(&root).expect("concurrent GIS runtime");
                    assert!(engine.is_available());
                }
            }));
        }
        for handle in handles {
            handle.join().expect("concurrent GIS thread must not panic");
        }
    }

    #[test]
    fn macos_app_bundle_discovery_resolves_contents_resources_runtime_gis() {
        let root = std::env::temp_dir().join(format!(
            "insar-studio-macos-bundle-discovery-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);

        let app_exe = root.join("Fake.app/Contents/MacOS/EOStage");
        let bundled_gis = root.join("Fake.app/Contents/Resources/runtime/gis");
        let bundled_grids = root.join("Fake.app/Contents/Resources/runtime/vertical-grids");
        fs::create_dir_all(app_exe.parent().expect("MacOS dir")).expect("create MacOS dir");
        fs::create_dir_all(&bundled_gis).expect("create Resources/runtime/gis");
        fs::create_dir_all(&bundled_grids).expect("create Resources/runtime/vertical-grids");
        fs::write(&app_exe, b"").expect("exe placeholder");
        fs::write(bundled_gis.join("manifest.json"), b"{}").expect("gis manifest");
        fs::write(bundled_grids.join("manifest.json"), b"[]").expect("grid manifest");

        let (resolved_gis, resolved_grids) =
            super::discovered_product_roots_for_executable(&app_exe)
                .expect("macOS .app layout should resolve bundle roots");
        assert_eq!(resolved_gis, bundled_gis);
        assert_eq!(resolved_grids, bundled_grids);

        let unbundled_exe = root.join("target/debug/deps/test_bin");
        fs::create_dir_all(unbundled_exe.parent().expect("deps dir")).expect("create deps dir");
        fs::write(&unbundled_exe, b"").expect("unbundled exe placeholder");
        let (unbundled_gis, _) = super::discovered_product_roots_for_executable(&unbundled_exe)
            .expect("unbundled exe should compute direct fallback without walking parents");
        assert_eq!(unbundled_gis, root.join("target/debug/deps/runtime/gis"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn product_discovery_supports_user_root_fallback_and_cross_dir_vertical_grids() {
        use sha2::{Digest, Sha256};

        let root = std::env::temp_dir().join(format!(
            "insar-studio-cross-dir-discovery-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);

        let write_valid_gis = |product: &std::path::Path| {
            let gis = product.join("runtime/gis");
            fs::create_dir_all(gis.join("bin")).unwrap();
            fs::create_dir_all(gis.join("share/proj")).unwrap();
            fs::create_dir_all(gis.join("share/gdal")).unwrap();
            let gdal = b"TEST_GDAL_LIB";
            let proj = b"TEST_PROJ_LIB";
            let proj_db = b"SQLite format 3\0PROJ_DB";
            let pcs = b"PCS_CSV";
            fs::write(gis.join("bin/libgdal.bin"), gdal).unwrap();
            fs::write(gis.join("bin/libproj.bin"), proj).unwrap();
            fs::write(gis.join("share/proj/proj.db"), proj_db).unwrap();
            fs::write(gis.join("share/gdal/pcs.csv"), pcs).unwrap();
            let sha = |b: &[u8]| format!("{:x}", Sha256::digest(b));
            let runtime_id = format!(
                "insar-gis-runtime-1.0.0-{}-{}",
                std::env::consts::OS,
                std::env::consts::ARCH
            );
            fs::write(
                gis.join("manifest.json"),
                serde_json::to_vec(&json!({
                    "schema_version": 1,
                    "runtime_id": runtime_id,
                    "gdal_version": "3.10.0",
                    "proj_version": "9.5.0",
                    "gdal_library": "bin/libgdal.bin",
                    "proj_library": "bin/libproj.bin",
                    "gdal_data_dir": "share/gdal",
                    "proj_data_dir": "share/proj",
                    "drivers": ["GTiff", "ENVI"],
                    "proj_network": "disabled",
                    "files": [
                        { "relative_path": "bin/libgdal.bin", "bytes": gdal.len(), "sha256": sha(gdal) },
                        { "relative_path": "bin/libproj.bin", "bytes": proj.len(), "sha256": sha(proj) },
                        { "relative_path": "share/proj/proj.db", "bytes": proj_db.len(), "sha256": sha(proj_db) },
                        { "relative_path": "share/gdal/pcs.csv", "bytes": pcs.len(), "sha256": sha(pcs) }
                    ]
                }))
                .unwrap(),
            )
            .unwrap();
        };

        let write_valid_grids = |product: &std::path::Path| {
            let vg = product.join("runtime/vertical-grids");
            fs::create_dir_all(vg.join("egm96")).unwrap();
            let tif = b"II\x2a\x00\x08\x00\x00\x00EGM96_TEST_GRID";
            fs::write(vg.join("egm96/us_nga_egm96_15.tif"), tif).unwrap();
            let sha = format!("{:x}", Sha256::digest(tif));
            fs::write(
                vg.join("manifest.json"),
                serde_json::to_vec(&json!([{
                    "grid_id": "us_nga_egm96_15",
                    "model": "EGM96",
                    "vertical_crs": "EPSG:5773",
                    "target_vertical_crs": "EPSG:5773",
                    "source_horizontal_crs": "EPSG:4326",
                    "source_vertical_crs": "EPSG:4979",
                    "target_horizontal_crs": "EPSG:4326",
                    "direction": "bidirectional",
                    "filename": "egm96/us_nga_egm96_15.tif",
                    "version": "1.0.0",
                    "source": "test-fixture",
                    "sha256": sha,
                    "expected_bytes": tif.len() as u64,
                    "coverage": "global",
                    "resolution": "15m",
                    "license": "Public Domain",
                    "bundled": true,
                    "production_admitted": true,
                    "applicable_transformations": ["WGS84_ELLIPSOIDAL_TO_EGM96"]
                }]))
                .unwrap(),
            )
            .unwrap();
        };

        let exe_dir = root.join("readonly_app");
        let exe_path = exe_dir.join("EOStage.exe");
        let user_root = root.join("user_local_app_data/EOStage");
        let env_root = root.join("env_override");
        fs::create_dir_all(&exe_dir).unwrap();
        fs::write(&exe_path, b"").unwrap();
        write_valid_gis(&user_root);
        write_valid_grids(&user_root);

        // 1. Exe dir has no runtime/gis -> falls back cleanly to user_root/runtime/gis
        let (gis_1, grid_1) = super::discovered_product_roots_with_candidates(
            None,
            Some(&exe_path),
            Some(&user_root),
        )
        .expect("discovery should fall back to user runtime root");
        assert_eq!(gis_1, user_root.join("runtime/gis"));
        assert_eq!(grid_1, user_root.join("runtime/vertical-grids"));

        // 2. Exe dir has runtime/gis ONLY, user_root has vertical-grids ONLY -> resolves cross-directory!
        write_valid_gis(&exe_dir);
        let (gis_2, grid_2) = super::discovered_product_roots_with_candidates(
            None,
            Some(&exe_path),
            Some(&user_root),
        )
        .expect("cross-dir discovery");
        assert_eq!(gis_2, exe_dir.join("runtime/gis"));
        assert_eq!(grid_2, user_root.join("runtime/vertical-grids"));

        // 3. INSAR_GIS_RUNTIME_ROOT override preserves highest priority when present
        write_valid_gis(&env_root);
        write_valid_grids(&env_root);
        let (gis_3, grid_3) = super::discovered_product_roots_with_candidates(
            Some(&env_root),
            Some(&exe_path),
            Some(&user_root),
        )
        .expect("env override discovery");
        assert_eq!(gis_3, env_root.join("runtime/gis"));
        assert_eq!(grid_3, env_root.join("runtime/vertical-grids"));

        let _ = fs::remove_dir_all(&root);
    }
}
