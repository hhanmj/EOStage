//! Pure-Rust, fail-closed reader for self-contained `insarcube-cf18-1.0`
//! (CF-1.8 NetCDF-4 / HDF5) regular-grid InSAR time-series cubes.
//!
//! Security guarantees:
//! - Requires live HDF5 dynamic plugin isolation (`hdf5_plugin_loading_disabled`).
//! - Confines workspace-relative opens via ancestor symlink checks (with the
//!   macOS 2-segment `/var|/tmp|/etc` root-alias exemption), canonical directory
//!   identity verification (`dev`/`ino`), and component-by-component Unix
//!   `openat(..., O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC)` traversal with `fstat`
//!   regular-file validation before clearing `O_NONBLOCK`.
//! - Verifies the 8-byte HDF5 magic on the pinned handle and opens HDF5
//!   exclusively through that file descriptor on Linux (`/proc/self/fd`) and
//!   macOS (`/dev/fd`) with zero unbound path fallback; on Windows uses
//!   `FILE_SHARE_READ | FILE_FLAG_OPEN_REPARSE_POINT` + `long_path::native_path`
//!   + pre/post `file_identity::file_status` identity verification.
//! - Rejects all non-hard HDF5 links (`H5L_TYPE_SOFT`, `H5L_TYPE_EXTERNAL`,
//!   user-defined links), virtual datasets (`Layout::Virtual`), external raw
//!   storage (`H5Pget_external_count != 0`), unknown object types, and any
//!   filter outside the shared SHUFFLE / DEFLATE / FLETCHER32 allowlist.
//! - Enforces shared whole-request `Deadline`, `QueryBudget` (cumulative
//!   estimated uncompressed chunk bytes and read-op cap), checked memory, chunk,
//!   attribute, epoch, and slice budgets. Summary statistics read only bounded
//!   2D row-strips and a single scalar at the reference pixel — never the full
//!   3D `cum_disp` cube.

use std::collections::{BTreeMap, HashSet};
use std::ffi::CString;
use std::fmt;
use std::fs::File as StdFile;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::ptr;
use std::time::{Duration, Instant};

use hdf5::plist::dataset_create::Layout;
use hdf5::types::{FloatSize, IntSize, TypeDescriptor};
use hdf5::{Attribute, Dataset, File, Group, LocationToken, LocationType};
use hdf5_sys::h5::{H5_index_t::H5_INDEX_NAME, H5_iter_order_t::H5_ITER_INC};
use hdf5_sys::h5g::{H5G_info_t, H5Gget_info};
use hdf5_sys::h5l::{H5L_info_t, H5Lget_info_by_idx2, H5Lget_name_by_idx, H5L_TYPE_HARD};
use hdf5_sys::h5p::{H5Pget_external_count, H5P_DEFAULT};
use ndarray::s;

use crate::file_identity::file_status;
#[cfg(windows)]
use crate::file_identity::FileStatus;
use crate::hdf5_plugin_isolation::hdf5_plugin_loading_disabled;
use crate::nisar_hdf5_validation::validate_hdf5_filter_pipeline;

const HDF5_SIGNATURE: [u8; 8] = [0x89, b'H', b'D', b'F', 0x0d, 0x0a, 0x1a, 0x0a];

pub const CF_GRID_CONVENTIONS_TOKEN: &str = "CF-1.8";
pub const CF_GRID_SCHEMA_VERSION: &str = "insarcube-cf18-1.0";
pub const CF_GRID_TIME_UNITS: &str = "days since 1970-01-01 00:00:00";

const MAX_DEPTH: usize = 4;
const MAX_DIRECT_MEMBERS: usize = 128;
const MAX_VISITED_LINKS: usize = 256;
const MAX_GROUPS: usize = 64;
const MAX_DATASETS: usize = 128;
const MAX_ATTRIBUTES: usize = 64;
const MAX_NAME_BYTES: usize = 512;
const MAX_LINK_NAME_BYTES: usize = 64 * 1024;
const MAX_ATTR_STRING_BYTES: usize = 64 * 1024;
const MAX_DIM: usize = 100_000;
const MAX_GRID_PIXELS: usize = 64_000_000;
const MAX_TIME_EPOCHS: usize = 4_096;
const MAX_META_ARRAY_ELEMS: usize = 100_000;
const MAX_CHUNK_BYTES: usize = 64 * 1024 * 1024;
const MAX_CUMULATIVE_CHUNK_READ_BYTES: usize = 256 * 1024 * 1024;
const MAX_QUERY_READ_OPS: usize = 4_096;
const MAX_WINDOW_CELLS: usize = 1_048_576;
const SUMMARY_STRIP_ROWS: usize = 256;
const RESERVOIR_CAP: usize = 100_000;
const METADATA_DEADLINE: Duration = Duration::from_secs(5);
const QUERY_DEADLINE: Duration = Duration::from_secs(30);
const AXIS_SPACING_RTOL: f64 = 1e-5;
const AXIS_SPACING_ATOL: f64 = 1e-9;

const VELOCITY_PRIORITY: &[&str] = &["vel_sbas", "vel_ols", "vel_stack48d", "vel_stack24d"];
const COMPANION_2D_CANDIDATES: &[&str] = &[
    "vel_sbas",
    "vel_ols",
    "vel_stack48d",
    "vel_stack24d",
    "vel_std",
    "cum_disp_total",
    "dem_height",
    "dem_err",
    "temp_coh",
    "spatial_coh",
    "coherence",
    "valid_obs_count",
    "valid_mask",
    "los_e",
    "los_n",
    "los_u",
];

/// Structured fail-closed error returned by `cf_grid_reader`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CfGridError {
    pub code: String,
    pub message: String,
}

impl CfGridError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

impl fmt::Display for CfGridError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for CfGridError {}

/// Diagnostic report describing how the underlying HDF5 handle was opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CfGridOpenReport {
    pub opened_via_fd: bool,
    pub fallback_used: bool,
}

/// Spatial CRS and GDAL outer upper-left corner `GeoTransform`.
#[derive(Debug, Clone, PartialEq)]
pub struct CfGridCrs {
    pub is_geographic: bool,
    pub epsg_code: Option<i64>,
    pub crs_wkt: Option<String>,
    pub spatial_ref: Option<String>,
    pub geotransform: [f64; 6],
}

/// Validated 1D coordinate axes and grid dimensions.
#[derive(Debug, Clone, PartialEq)]
pub struct CfGridAxisMeta {
    pub n_time: usize,
    pub n_rows: usize,
    pub n_cols: usize,
    pub x_centers: Vec<f64>,
    pub y_centers: Vec<f64>,
    pub dx: f64,
    pub dy: f64,
    pub time_days: Vec<f64>,
    pub dates_yyyymmdd: Vec<String>,
    pub crs: CfGridCrs,
}

impl CfGridAxisMeta {
    /// Outer pixel extent `(xmin, ymin, xmax, ymax)` derived from `GeoTransform`.
    pub fn outer_bounds(&self) -> (f64, f64, f64, f64) {
        let gt0 = self.crs.geotransform[0];
        let gt3 = self.crs.geotransform[3];
        let x_end = gt0 + (self.n_cols as f64) * self.dx;
        let y_end = gt3 + (self.n_rows as f64) * self.dy;
        (
            gt0.min(x_end),
            gt3.min(y_end),
            gt0.max(x_end),
            gt3.max(y_end),
        )
    }

    /// Maps native-CRS `(x, y)` to `(row, col)` strictly without clamping out-of-bounds points.
    ///
    /// Computes coordinates directly in pixel-index space symmetrically for both
    /// positive and negative `dx`/`dy`, accepting exact outer edges within `1e-9` px.
    pub fn native_xy_to_row_col(&self, x: f64, y: f64) -> Option<(usize, usize)> {
        if !x.is_finite()
            || !y.is_finite()
            || self.n_rows == 0
            || self.n_cols == 0
            || !self.dx.is_finite()
            || self.dx == 0.0
            || !self.dy.is_finite()
            || self.dy == 0.0
        {
            return None;
        }
        const PX_EPS: f64 = 1e-9;
        let gt0 = self.crs.geotransform[0];
        let gt3 = self.crs.geotransform[3];
        let col_px = (x - gt0) / self.dx;
        let row_px = (y - gt3) / self.dy;
        let n_cols_f = self.n_cols as f64;
        let n_rows_f = self.n_rows as f64;
        if col_px < -PX_EPS || col_px > n_cols_f + PX_EPS {
            return None;
        }
        if row_px < -PX_EPS || row_px > n_rows_f + PX_EPS {
            return None;
        }
        let col = if col_px <= 0.0 {
            0
        } else if col_px >= n_cols_f {
            self.n_cols - 1
        } else {
            col_px.floor() as usize
        };
        let row = if row_px <= 0.0 {
            0
        } else if row_px >= n_rows_f {
            self.n_rows - 1
        } else {
            row_px.floor() as usize
        };
        Some((row, col))
    }
}

/// Validated root attributes conforming to `insarcube-cf18-1.0`.
#[derive(Debug, Clone, PartialEq)]
pub struct CfGridRootAttrs {
    pub conventions: String,
    pub schema_version: String,
    pub los_sign: String,
    pub wavelength_m: f64,
    pub orbit_direction: String,
    pub look_direction: String,
    pub reference_date_yyyymmdd: String,
    pub reference_method: String,
    pub reference_lat: Option<f64>,
    pub reference_lon: Option<f64>,
    pub reference_y_m: Option<f64>,
    pub reference_x_m: Option<f64>,
    pub reference_row: Option<i64>,
    pub reference_col: Option<i64>,
    pub platform: Option<String>,
    pub sensor: Option<String>,
    pub track_number: Option<String>,
}

/// Metadata summary for a 2D companion layer in the cube.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CfGridCompanionInfo {
    pub name: String,
    pub n_rows: i64,
    pub n_cols: i64,
    pub grid_mapping: Option<String>,
    pub units: Option<String>,
}

/// Layer inventory flags reflecting which optional variables actually exist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CfGridLayersPresent {
    pub velocity: bool,
    pub velocity_var: Option<String>,
    pub velocity_std: bool,
    pub temp_coh: bool,
    pub valid_mask: bool,
    pub dem_height: bool,
    pub bperp: bool,
}

/// Full cube metadata parsed and validated on open.
#[derive(Debug, Clone, PartialEq)]
pub struct CfGridMetadata {
    pub axes: CfGridAxisMeta,
    pub root: CfGridRootAttrs,
    pub layers: CfGridLayersPresent,
    pub companions: Vec<CfGridCompanionInfo>,
    pub bperp_m: Option<Vec<f64>>,
    pub open_report: CfGridOpenReport,
}

/// Decoded single-pixel time series in canonical SI meters (`m`, `m/yr`).
#[derive(Debug, Clone, PartialEq)]
pub struct CfGridPixelSeries {
    pub dates_yyyymmdd: Vec<String>,
    pub values_m: Vec<f64>,
    pub valid: bool,
    pub masked: bool,
    pub velocity_m_yr: Option<f64>,
    pub velocity_std_m_yr: Option<f64>,
    pub temporal_coherence: Option<f64>,
    pub dem_height_m: Option<f64>,
    pub ref_ts_value_m: Option<f64>,
    pub ref_temporal_coherence: Option<f64>,
    pub ref_dem_height_m: Option<f64>,
    pub ref_row: Option<i64>,
    pub ref_col: Option<i64>,
    pub ref_date_found: bool,
    pub ref_ts_nonfinite: bool,
    pub ref_tcoh_nonfinite: bool,
    pub ref_dem_nonfinite: bool,
    pub ref_masked: bool,
    pub ref_missing_or_oob: bool,
}

/// Decoded 2D sample values at a pixel (canonical meters for displacement/velocity/DEM).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CfGridPixelSample2d {
    pub valid: bool,
    pub velocity_m_yr: Option<f64>,
    pub velocity_std_m_yr: Option<f64>,
    pub cumulative_disp_m: Option<f64>,
    pub temporal_coherence: Option<f64>,
    pub dem_height_m: Option<f64>,
}

/// Target 2D data layer selector for bounded chunk-batched overlay reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CfGridOverlayLayerKind {
    Velocity,
    CumDisp { epoch_idx: usize },
    TempCoh,
    DemHeight,
}

/// Decoded single-layer 2D batch result preserving valid zeros and separating
/// optional mask/coherence arrays for caller-side filtering policies.
#[derive(Debug, Clone, PartialEq)]
pub struct CfGrid2dBatchResult {
    /// Physical values in canonical SI units (`m/yr` for velocity, `m` for
    /// displacement/DEM, `[0, 1]` for temporal coherence). Only native
    /// `_FillValue` or non-finite entries are `None`; valid `0.0` is `Some(0.0)`.
    pub values: Vec<Option<f64>>,
    /// Parallel temporal coherence values when requested and present.
    pub temp_coh: Option<Vec<Option<f64>>>,
    /// Parallel `valid_mask` booleans when requested and present.
    pub valid_mask: Option<Vec<bool>>,
}

/// Bounded streaming velocity statistics in `mm/yr`.
#[derive(Debug, Clone, PartialEq)]
pub struct CfGridStatsSummary {
    pub valid_pixels: usize,
    pub total_pixels: usize,
    pub valid_ratio: f64,
    pub min: Option<f64>,
    pub p2: Option<f64>,
    pub p50: Option<f64>,
    pub p98: Option<f64>,
    pub max: Option<f64>,
    pub std: Option<f64>,
    pub percentile_method: String,
    pub reservoir_sample_size: usize,
}

/// Bounded streaming temporal coherence quantiles.
#[derive(Debug, Clone, PartialEq)]
pub struct CfGridCoherenceSummary {
    pub p10: Option<f64>,
    pub p50: Option<f64>,
    pub p90: Option<f64>,
    pub percentile_method: String,
    pub reservoir_sample_size: usize,
}

/// Full cube summary without reading the full 3D `cum_disp` cube.
#[derive(Debug, Clone, PartialEq)]
pub struct CfGridSummaryData {
    pub metadata: CfGridMetadata,
    pub ref_row: Option<i64>,
    pub ref_col: Option<i64>,
    pub ref_x_center: Option<f64>,
    pub ref_y_center: Option<f64>,
    pub ref_valid: bool,
    pub ref_ts_value_m: Option<f64>,
    pub ref_date_found: bool,
    pub ref_temporal_coherence: Option<f64>,
    pub ref_dem_height_m: Option<f64>,
    pub velocity_stats_mm_yr: CfGridStatsSummary,
    pub temporal_coherence_stats: CfGridCoherenceSummary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NumericKind {
    I16,
    I32,
    F32,
    F64,
    U8,
}

#[derive(Debug, Clone, Copy)]
enum FillValue {
    None,
    I16(i16),
    I32(i32),
    F32(f32),
    F64(f64),
    U8(u8),
}

#[derive(Debug, Clone)]
struct VarDecodeSpec {
    name: String,
    kind: NumericKind,
    fill: FillValue,
    scale_factor: f64,
    add_offset: f64,
    unit_to_canonical: f64,
    chunk_dims: Option<Vec<usize>>,
    dtype_size: usize,
}

/// Validated, read-only handle to an opened `insarcube-cf18-1.0` NetCDF-4 file.
pub struct CfGridCube {
    file: File,
    // Kept alive on Windows so the pinned shared-read handle stays locked
    // against concurrent writes/replacements for the reader's lifetime.
    _pinned_file: StdFile,
    metadata: CfGridMetadata,
    cum_disp_spec: VarDecodeSpec,
    cum_chunk_dims: Option<Vec<usize>>,
    cum_dtype_size: usize,
    velocity_spec: Option<VarDecodeSpec>,
    vel_std_spec: Option<VarDecodeSpec>,
    temp_coh_spec: Option<VarDecodeSpec>,
    valid_mask_spec: Option<VarDecodeSpec>,
    dem_height_spec: Option<VarDecodeSpec>,
}

/// Shared wall-clock deadline carried across an entire query operation.
#[derive(Debug, Clone, Copy)]
pub struct Deadline {
    expires_at: Instant,
}

impl Deadline {
    pub fn new_query() -> Result<Self, CfGridError> {
        Self::new(QUERY_DEADLINE)
    }

    pub fn from_duration(duration: Duration) -> Result<Self, CfGridError> {
        Self::new(duration)
    }

    pub fn remaining(&self) -> Duration {
        self.expires_at.saturating_duration_since(Instant::now())
    }

    fn new(duration: Duration) -> Result<Self, CfGridError> {
        Instant::now()
            .checked_add(duration)
            .map(|expires_at| Self { expires_at })
            .ok_or_else(|| CfGridError::new("CF_GRID_TIMEOUT", "deadline calculation overflowed"))
    }

    pub fn check(&self) -> Result<(), CfGridError> {
        if Instant::now() >= self.expires_at {
            Err(CfGridError::new(
                "CF_GRID_TIMEOUT",
                "CF-grid HDF5 inspection exceeded deadline",
            ))
        } else {
            Ok(())
        }
    }
}

/// Shared cumulative uncompressed chunk-byte and read-op budget carried across
/// an entire `query_point`, `query_profile`, or `workspace_summary` operation.
#[derive(Debug, Clone)]
pub struct QueryBudget {
    bytes_used: usize,
    max_bytes: usize,
    ops_used: usize,
    max_ops: usize,
}

impl Default for QueryBudget {
    fn default() -> Self {
        Self::new()
    }
}

impl QueryBudget {
    pub fn new() -> Self {
        Self {
            bytes_used: 0,
            max_bytes: MAX_CUMULATIVE_CHUNK_READ_BYTES,
            ops_used: 0,
            max_ops: MAX_QUERY_READ_OPS,
        }
    }

    pub fn charge_bytes(&mut self, bytes: usize, context: &str) -> Result<(), CfGridError> {
        let next = self.bytes_used.checked_add(bytes).ok_or_else(|| {
            CfGridError::new(
                "CF_GRID_BUDGET_EXCEEDED",
                format!("{context} cumulative chunk byte budget overflow"),
            )
        })?;
        if next > self.max_bytes {
            return Err(CfGridError::new(
                "CF_GRID_BUDGET_EXCEEDED",
                format!(
                    "{context} cumulative chunk decompression ({next} B) exceeds budget ({} B)",
                    self.max_bytes
                ),
            ));
        }
        self.bytes_used = next;
        Ok(())
    }

    pub fn charge_ops(&mut self, ops: usize, context: &str) -> Result<(), CfGridError> {
        let next = self.ops_used.checked_add(ops).ok_or_else(|| {
            CfGridError::new(
                "CF_GRID_BUDGET_EXCEEDED",
                format!("{context} read-op budget overflow"),
            )
        })?;
        if next > self.max_ops {
            return Err(CfGridError::new(
                "CF_GRID_BUDGET_EXCEEDED",
                format!(
                    "{context} read operations ({next}) exceed budget ({})",
                    self.max_ops
                ),
            ));
        }
        self.ops_used = next;
        Ok(())
    }

    pub fn bytes_used(&self) -> usize {
        self.bytes_used
    }
}

/// Opens and strictly validates an `insarcube-cf18-1.0` NetCDF-4 cube strictly
/// confined under `workspace_root` using component-by-component `openat` dirfd
/// traversal on Unix (`O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC`) to eliminate symlink
/// ancestor races and FIFO blocking.
pub fn open_cf_grid_from_workspace(
    workspace_root: &Path,
    rel_path: &str,
) -> Result<CfGridCube, CfGridError> {
    open_cf_grid_from_workspace_bound(workspace_root, rel_path, None)
}

/// Same as [`open_cf_grid_from_workspace`], additionally verifying on Unix that
/// the opened workspace root dirfd `fstat` matches the authorization-time
/// `(dev, ino)` identity before walking relative components with `openat`.
pub fn open_cf_grid_from_workspace_bound(
    workspace_root: &Path,
    rel_path: &str,
    expected_root_dev_ino: Option<(u64, u64)>,
) -> Result<CfGridCube, CfGridError> {
    if !hdf5_plugin_loading_disabled() {
        return Err(CfGridError::new(
            "CF_GRID_PLUGIN_ISOLATION_UNAVAILABLE",
            "HDF5 dynamic plugin isolation must be established before reading CF-1.8 cubes",
        ));
    }
    let deadline = Deadline::new(METADATA_DEADLINE)?;
    let (pinned_file, file, open_report) =
        open_pinned_hdf5_from_workspace(workspace_root, rel_path, expected_root_dev_ino)?;
    finish_open_cf_grid(pinned_file, file, open_report, &deadline)
}

/// Same as [`open_cf_grid_from_workspace_bound`], honoring a caller-owned
/// remaining `Deadline` (capped at `METADATA_DEADLINE`).
pub fn open_cf_grid_from_workspace_bound_with_deadline(
    workspace_root: &Path,
    rel_path: &str,
    expected_root_dev_ino: Option<(u64, u64)>,
    deadline: &Deadline,
) -> Result<CfGridCube, CfGridError> {
    if !hdf5_plugin_loading_disabled() {
        return Err(CfGridError::new(
            "CF_GRID_PLUGIN_ISOLATION_UNAVAILABLE",
            "HDF5 dynamic plugin isolation must be established before reading CF-1.8 cubes",
        ));
    }
    deadline.check()?;
    let remaining = deadline.remaining().min(METADATA_DEADLINE);
    let effective = Deadline::new(remaining)?;
    let (pinned_file, file, open_report) =
        open_pinned_hdf5_from_workspace(workspace_root, rel_path, expected_root_dev_ino)?;
    finish_open_cf_grid(pinned_file, file, open_report, &effective)
}

/// Opens and strictly validates an `insarcube-cf18-1.0` NetCDF-4 cube from disk.
pub fn open_cf_grid(path: &Path) -> Result<CfGridCube, CfGridError> {
    if !hdf5_plugin_loading_disabled() {
        return Err(CfGridError::new(
            "CF_GRID_PLUGIN_ISOLATION_UNAVAILABLE",
            "HDF5 dynamic plugin isolation must be established before reading CF-1.8 cubes",
        ));
    }
    let deadline = Deadline::new(METADATA_DEADLINE)?;
    let (pinned_file, file, open_report) = open_pinned_hdf5_readonly(path)?;
    finish_open_cf_grid(pinned_file, file, open_report, &deadline)
}

fn finish_open_cf_grid(
    pinned_file: StdFile,
    file: File,
    open_report: CfGridOpenReport,
    deadline: &Deadline,
) -> Result<CfGridCube, CfGridError> {
    if !file.is_read_only() {
        return Err(CfGridError::new(
            "CF_GRID_OPEN_FAILED",
            "CF-1.8 cube handle must be strictly read-only",
        ));
    }
    deadline.check()?;
    traverse_and_validate_security(&file, deadline)?;

    let root = file.group("/").map_err(|e| {
        CfGridError::new(
            "CF_GRID_OPEN_FAILED",
            format!("failed to open HDF5 root group: {e}"),
        )
    })?;
    let root_attrs = parse_root_attrs(&root)?;
    let crs_ds = open_required_dataset(&root, "crs")?;
    let (axes, companions, layers, bperp_m) = parse_axes_crs_and_inventory(&root, &crs_ds)?;

    let cum_disp_ds = open_required_dataset(&root, "cum_disp")?;
    let cum_disp_shape = cum_disp_ds.shape();
    if cum_disp_shape != [axes.n_time, axes.n_rows, axes.n_cols] {
        return Err(CfGridError::new(
            "CF_GRID_INVALID_SHAPE",
            format!(
                "cum_disp shape {cum_disp_shape:?} does not match (time, y, x) = [{}, {}, {}]",
                axes.n_time, axes.n_rows, axes.n_cols
            ),
        ));
    }
    let cum_gm = read_attr_string(&cum_disp_ds, "grid_mapping")?;
    if cum_gm.as_deref() != Some("crs") {
        return Err(CfGridError::new(
            "CF_GRID_INVALID_METADATA",
            "required dataset 'cum_disp' must declare grid_mapping = 'crs'",
        ));
    }
    let cum_chunk_dims = cum_disp_ds.chunk();
    let cum_dtype_size = cum_disp_ds
        .dtype()
        .map_err(|_| CfGridError::new("CF_GRID_UNSUPPORTED_DTYPE", "bad dtype on 'cum_disp'"))?
        .size();
    let cum_disp_spec = parse_decode_spec(&cum_disp_ds, "cum_disp", UnitCategory::Displacement)?;

    let velocity_spec = match layers.velocity_var.as_deref() {
        Some(name) => {
            let ds = open_required_dataset(&root, name)?;
            Some(parse_decode_spec(&ds, name, UnitCategory::Velocity)?)
        }
        None => None,
    };
    let vel_std_spec = if layers.velocity_std {
        let ds = open_required_dataset(&root, "vel_std")?;
        Some(parse_decode_spec(&ds, "vel_std", UnitCategory::Velocity)?)
    } else {
        None
    };
    let temp_coh_spec = if layers.temp_coh {
        let ds = open_required_dataset(&root, "temp_coh")?;
        Some(parse_decode_spec(
            &ds,
            "temp_coh",
            UnitCategory::Dimensionless,
        )?)
    } else {
        None
    };
    let valid_mask_spec = if layers.valid_mask {
        let ds = open_required_dataset(&root, "valid_mask")?;
        Some(parse_decode_spec(
            &ds,
            "valid_mask",
            UnitCategory::Dimensionless,
        )?)
    } else {
        None
    };
    let dem_height_spec = if layers.dem_height {
        let ds = open_required_dataset(&root, "dem_height")?;
        Some(parse_decode_spec(&ds, "dem_height", UnitCategory::Meters)?)
    } else {
        None
    };

    // Enforce consistency when both (reference_row, reference_col) and coordinate ref exist.
    if let (Some(rr), Some(rc)) = (root_attrs.reference_row, root_attrs.reference_col) {
        let coord_pair = if axes.crs.is_geographic {
            root_attrs.reference_lon.zip(root_attrs.reference_lat)
        } else {
            root_attrs.reference_x_m.zip(root_attrs.reference_y_m)
        };
        if let Some((rx, ry)) = coord_pair {
            let Some((cr, cc)) = axes.native_xy_to_row_col(rx, ry) else {
                return Err(CfGridError::new(
                    "CF_GRID_INVALID_METADATA",
                    "reference coordinate falls outside cube bounds",
                ));
            };
            if (cr as i64) != rr || (cc as i64) != rc {
                return Err(CfGridError::new(
                    "CF_GRID_INVALID_METADATA",
                    format!(
                        "reference_row/col ({rr}, {rc}) contradicts reference coordinates ({cr}, {cc})"
                    ),
                ));
            }
        }
    }

    let metadata = CfGridMetadata {
        axes,
        root: root_attrs,
        layers,
        companions,
        bperp_m,
        open_report,
    };
    Ok(CfGridCube {
        file,
        _pinned_file: pinned_file,
        metadata,
        cum_disp_spec,
        cum_chunk_dims,
        cum_dtype_size,
        velocity_spec,
        vel_std_spec,
        temp_coh_spec,
        valid_mask_spec,
        dem_height_spec,
    })
}

impl CfGridCube {
    pub fn metadata(&self) -> &CfGridMetadata {
        &self.metadata
    }

    pub fn open_report(&self) -> CfGridOpenReport {
        self.metadata.open_report
    }

    /// Resolves the cube's integer `(row, col)` reference pixel if specified by
    /// `reference_row`/`reference_col` or derivable from `reference_lat`/`reference_lon`
    /// (geographic) or `reference_y`/`reference_x` (projected).
    pub fn resolve_ref_row_col(&self) -> Option<(i64, i64)> {
        if let (Some(r), Some(c)) = (
            self.metadata.root.reference_row,
            self.metadata.root.reference_col,
        ) {
            return Some((r, c));
        }
        let (x_opt, y_opt) = if self.metadata.axes.crs.is_geographic {
            (
                self.metadata.root.reference_lon,
                self.metadata.root.reference_lat,
            )
        } else {
            (
                self.metadata.root.reference_x_m,
                self.metadata.root.reference_y_m,
            )
        };
        if let (Some(x), Some(y)) = (x_opt, y_opt) {
            return self
                .metadata
                .axes
                .native_xy_to_row_col(x, y)
                .map(|(r, c)| (r as i64, c as i64));
        }
        None
    }

    fn resolve_ref_epoch_index(&self) -> Option<usize> {
        let target = &self.metadata.root.reference_date_yyyymmdd;
        self.metadata
            .axes
            .dates_yyyymmdd
            .iter()
            .position(|d| d == target)
    }

    fn read_mask_cell(&self, row: usize, col: usize) -> Result<bool, CfGridError> {
        let Some(spec) = &self.valid_mask_spec else {
            return Ok(true);
        };
        let ds = self.open_dataset(&spec.name)?;
        let val = read_scalar_at_2d_raw_mask(&ds, spec, row, col)?;
        Ok(val)
    }

    fn read_opt_2d_cell(
        &self,
        spec: Option<&VarDecodeSpec>,
        row: usize,
        col: usize,
    ) -> Result<(Option<f64>, bool), CfGridError> {
        let Some(s) = spec else {
            return Ok((None, false));
        };
        let ds = self.open_dataset(&s.name)?;
        let v = read_scalar_at_2d(&ds, s, row, col)?;
        if v.is_finite() {
            Ok((Some(v), false))
        } else {
            Ok((None, true))
        }
    }

    fn open_dataset(&self, name: &str) -> Result<Dataset, CfGridError> {
        self.file.dataset(name).map_err(|e| {
            CfGridError::new(
                "CF_GRID_READ_FAILED",
                format!("failed to open dataset '{name}': {e}"),
            )
        })
    }

    fn charge_cum_disp_column_chunk_budget(
        &self,
        n_time: usize,
        budget: &mut QueryBudget,
    ) -> Result<(), CfGridError> {
        let Some(ref dims) = self.cum_chunk_dims else {
            return Ok(());
        };
        if dims.len() != 3 || dims[0] == 0 {
            return Err(CfGridError::new(
                "CF_GRID_BUDGET_EXCEEDED",
                "cum_disp chunk dimensions are invalid",
            ));
        }
        let mut chunk_bytes = self.cum_dtype_size.max(1);
        for &d in dims {
            chunk_bytes = chunk_bytes.checked_mul(d).ok_or_else(|| {
                CfGridError::new("CF_GRID_BUDGET_EXCEEDED", "cum_disp chunk byte overflow")
            })?;
        }
        let chunks_along_t = n_time.div_ceil(dims[0]);
        let est_bytes = chunks_along_t.checked_mul(chunk_bytes).ok_or_else(|| {
            CfGridError::new(
                "CF_GRID_BUDGET_EXCEEDED",
                "estimated cumulative chunk decompression bytes overflow",
            )
        })?;
        budget.charge_bytes(est_bytes, "point query cum_disp")
    }

    /// Reads the full displacement time series for a single pixel `(row, col)`
    /// along with companion values and reference-pixel invariant observations.
    pub fn read_point_series(
        &self,
        row: usize,
        col: usize,
    ) -> Result<CfGridPixelSeries, CfGridError> {
        let deadline = Deadline::new(QUERY_DEADLINE)?;
        let mut budget = QueryBudget::new();
        self.read_point_series_with_budget(row, col, &deadline, &mut budget)
    }

    /// Same as [`read_point_series`], sharing a caller-owned `Deadline` and `QueryBudget`
    /// across target and compare-reference queries.
    pub fn read_point_series_with_budget(
        &self,
        row: usize,
        col: usize,
        deadline: &Deadline,
        budget: &mut QueryBudget,
    ) -> Result<CfGridPixelSeries, CfGridError> {
        let axes = &self.metadata.axes;
        if row >= axes.n_rows || col >= axes.n_cols {
            return Err(CfGridError::new(
                "INV-BOUNDS-007",
                format!(
                    "pixel ({row}, {col}) is outside grid bounds ({}, {})",
                    axes.n_rows, axes.n_cols
                ),
            ));
        }
        deadline.check()?;
        self.charge_cum_disp_column_chunk_budget(axes.n_time, budget)?;
        budget.charge_ops(1, "point query cum_disp")?;

        let mask_ok = match &self.valid_mask_spec {
            Some(spec) => {
                charge_single_cell_2d(spec, budget)?;
                budget.charge_ops(1, "point query valid_mask")?;
                self.read_mask_cell(row, col)?
            }
            None => true,
        };
        let cum_ds = self.open_dataset(&self.cum_disp_spec.name)?;
        let values_m = read_pixel_column_3d(&cum_ds, &self.cum_disp_spec, axes.n_time, row, col)?;
        let has_nonfinite = values_m.iter().any(|v| !v.is_finite());
        let valid = mask_ok && !has_nonfinite;

        let (velocity_m_yr, _) = self.read_opt_2d_cell_budgeted(
            self.velocity_spec.as_ref(),
            row,
            col,
            deadline,
            budget,
        )?;
        let (velocity_std_m_yr, _) =
            self.read_opt_2d_cell_budgeted(self.vel_std_spec.as_ref(), row, col, deadline, budget)?;
        let (temporal_coherence, _) = self.read_opt_2d_cell_budgeted(
            self.temp_coh_spec.as_ref(),
            row,
            col,
            deadline,
            budget,
        )?;
        let (dem_height_m, _) = self.read_opt_2d_cell_budgeted(
            self.dem_height_spec.as_ref(),
            row,
            col,
            deadline,
            budget,
        )?;

        let ref_rc = self.resolve_ref_row_col();
        let ref_date_idx = self.resolve_ref_epoch_index();
        let ref_date_found = ref_date_idx.is_some();

        let (mut ref_ts_value_m, mut ref_ts_nonfinite) = (None, false);
        let (mut ref_temporal_coherence, mut ref_tcoh_nonfinite) = (None, false);
        let (mut ref_dem_height_m, mut ref_dem_nonfinite) = (None, false);
        let mut ref_masked = false;
        let mut ref_missing_or_oob = true;

        if let Some((ry_i, rx_i)) = ref_rc {
            if ry_i >= 0 && rx_i >= 0 {
                let (ry, rx) = (ry_i as usize, rx_i as usize);
                if ry < axes.n_rows && rx < axes.n_cols {
                    deadline.check()?;
                    ref_missing_or_oob = false;
                    let ref_mask_ok = match &self.valid_mask_spec {
                        Some(spec) => {
                            charge_single_cell_2d(spec, budget)?;
                            budget.charge_ops(1, "reference pixel valid_mask")?;
                            self.read_mask_cell(ry, rx)?
                        }
                        None => true,
                    };
                    if !ref_mask_ok {
                        ref_masked = true;
                    }
                    if let Some(ti) = ref_date_idx {
                        charge_single_cell_3d(&self.cum_disp_spec, budget)?;
                        budget.charge_ops(1, "reference pixel cum_disp")?;
                        let rv = read_scalar_at_3d(&cum_ds, &self.cum_disp_spec, ti, ry, rx)?;
                        if rv.is_finite() {
                            ref_ts_value_m = Some(rv);
                        } else {
                            ref_ts_nonfinite = true;
                        }
                    }
                    let (tc, tc_nf) = self.read_opt_2d_cell_budgeted(
                        self.temp_coh_spec.as_ref(),
                        ry,
                        rx,
                        deadline,
                        budget,
                    )?;
                    ref_temporal_coherence = tc;
                    ref_tcoh_nonfinite = tc_nf;
                    let (dm, dm_nf) = self.read_opt_2d_cell_budgeted(
                        self.dem_height_spec.as_ref(),
                        ry,
                        rx,
                        deadline,
                        budget,
                    )?;
                    ref_dem_height_m = dm;
                    ref_dem_nonfinite = dm_nf;
                }
            }
        }

        Ok(CfGridPixelSeries {
            dates_yyyymmdd: axes.dates_yyyymmdd.clone(),
            values_m,
            valid,
            masked: !mask_ok,
            velocity_m_yr,
            velocity_std_m_yr,
            temporal_coherence,
            dem_height_m,
            ref_ts_value_m,
            ref_temporal_coherence,
            ref_dem_height_m,
            ref_row: ref_rc.map(|(r, _)| r),
            ref_col: ref_rc.map(|(_, c)| c),
            ref_date_found,
            ref_ts_nonfinite,
            ref_tcoh_nonfinite,
            ref_dem_nonfinite,
            ref_masked,
            ref_missing_or_oob,
        })
    }

    /// Reads 2D layer values and cumulative displacement at a specific epoch index
    /// for a bounded list of `(row, col)` pixels (for profile transects).
    pub fn read_profile_pixels(
        &self,
        epoch_idx: usize,
        coords: &[(usize, usize)],
    ) -> Result<Vec<CfGridPixelSample2d>, CfGridError> {
        let deadline = Deadline::new(QUERY_DEADLINE)?;
        let mut budget = QueryBudget::new();
        self.read_profile_pixels_with_budget(epoch_idx, coords, &deadline, &mut budget)
    }

    /// Same as [`read_profile_pixels`], sharing a caller-owned `Deadline` and `QueryBudget`
    /// and pre-charging unique touched HDF5 chunks before decompressing any cell.
    pub fn read_profile_pixels_with_budget(
        &self,
        epoch_idx: usize,
        coords: &[(usize, usize)],
        deadline: &Deadline,
        budget: &mut QueryBudget,
    ) -> Result<Vec<CfGridPixelSample2d>, CfGridError> {
        let axes = &self.metadata.axes;
        if epoch_idx >= axes.n_time {
            return Err(CfGridError::new(
                "INVALID_EPOCH_DATE",
                format!("epoch index {epoch_idx} out of range (nt={})", axes.n_time),
            ));
        }
        if coords.len() > MAX_WINDOW_CELLS {
            return Err(CfGridError::new(
                "CF_GRID_BUDGET_EXCEEDED",
                format!(
                    "profile pixel count {} exceeds cap {MAX_WINDOW_CELLS}",
                    coords.len()
                ),
            ));
        }
        if coords.is_empty() {
            return Ok(Vec::new());
        }
        deadline.check()?;

        // Pre-charge unique touched chunk decompressions across every dataset before reading.
        let in_bounds: Vec<(usize, usize)> = coords
            .iter()
            .copied()
            .filter(|&(r, c)| r < axes.n_rows && c < axes.n_cols)
            .collect();
        charge_unique_chunks_3d(&self.cum_disp_spec, epoch_idx, &in_bounds, budget)?;
        for opt in [
            self.velocity_spec.as_ref(),
            self.vel_std_spec.as_ref(),
            self.temp_coh_spec.as_ref(),
            self.valid_mask_spec.as_ref(),
            self.dem_height_spec.as_ref(),
        ]
        .into_iter()
        .flatten()
        {
            charge_unique_chunks_2d(opt, &in_bounds, budget)?;
        }
        let layers_per_px = 1usize
            + usize::from(self.velocity_spec.is_some())
            + usize::from(self.vel_std_spec.is_some())
            + usize::from(self.temp_coh_spec.is_some())
            + usize::from(self.valid_mask_spec.is_some())
            + usize::from(self.dem_height_spec.is_some());
        let total_ops = in_bounds.len().checked_mul(layers_per_px).ok_or_else(|| {
            CfGridError::new("CF_GRID_BUDGET_EXCEEDED", "profile read-op overflow")
        })?;
        budget.charge_ops(total_ops, "profile query")?;

        let cum_ds = self.open_dataset(&self.cum_disp_spec.name)?;
        let vel_ds = self
            .velocity_spec
            .as_ref()
            .map(|s| self.open_dataset(&s.name))
            .transpose()?;
        let std_ds = self
            .vel_std_spec
            .as_ref()
            .map(|s| self.open_dataset(&s.name))
            .transpose()?;
        let tcoh_ds = self
            .temp_coh_spec
            .as_ref()
            .map(|s| self.open_dataset(&s.name))
            .transpose()?;
        let mask_ds = self
            .valid_mask_spec
            .as_ref()
            .map(|s| self.open_dataset(&s.name))
            .transpose()?;
        let dem_ds = self
            .dem_height_spec
            .as_ref()
            .map(|s| self.open_dataset(&s.name))
            .transpose()?;

        // Batch reads by unique HDF5 chunk so each touched chunk is decompressed
        // at most ONCE and QueryBudget matches actual physical chunk reads 1-to-1.
        let disp_vals = read_batched_3d_epoch_cells(
            &cum_ds,
            &self.cum_disp_spec,
            epoch_idx,
            coords,
            axes.n_rows,
            axes.n_cols,
            deadline,
        )?;
        let mask_vals = match (&mask_ds, &self.valid_mask_spec) {
            (Some(ds), Some(spec)) => Some(read_batched_2d_mask_cells(
                ds,
                spec,
                coords,
                axes.n_rows,
                axes.n_cols,
                deadline,
            )?),
            _ => None,
        };
        let vel_vals = match (&vel_ds, &self.velocity_spec) {
            (Some(ds), Some(spec)) => Some(read_batched_2d_cells(
                ds,
                spec,
                coords,
                axes.n_rows,
                axes.n_cols,
                deadline,
            )?),
            _ => None,
        };
        let std_vals = match (&std_ds, &self.vel_std_spec) {
            (Some(ds), Some(spec)) => Some(read_batched_2d_cells(
                ds,
                spec,
                coords,
                axes.n_rows,
                axes.n_cols,
                deadline,
            )?),
            _ => None,
        };
        let tcoh_vals = match (&tcoh_ds, &self.temp_coh_spec) {
            (Some(ds), Some(spec)) => Some(read_batched_2d_cells(
                ds,
                spec,
                coords,
                axes.n_rows,
                axes.n_cols,
                deadline,
            )?),
            _ => None,
        };
        let dem_vals = match (&dem_ds, &self.dem_height_spec) {
            (Some(ds), Some(spec)) => Some(read_batched_2d_cells(
                ds,
                spec,
                coords,
                axes.n_rows,
                axes.n_cols,
                deadline,
            )?),
            _ => None,
        };

        let mut out = Vec::with_capacity(coords.len());
        for i in 0..coords.len() {
            let (row, col) = coords[i];
            if row >= axes.n_rows || col >= axes.n_cols {
                out.push(CfGridPixelSample2d {
                    valid: false,
                    velocity_m_yr: None,
                    velocity_std_m_yr: None,
                    cumulative_disp_m: None,
                    temporal_coherence: None,
                    dem_height_m: None,
                });
                continue;
            }
            let mask_ok = mask_vals.as_ref().is_none_or(|v| v[i]);
            let disp_opt = disp_vals[i].filter(|v| v.is_finite());
            let valid = mask_ok && disp_opt.is_some();
            out.push(CfGridPixelSample2d {
                valid,
                velocity_m_yr: vel_vals
                    .as_ref()
                    .and_then(|v| v[i])
                    .filter(|x| valid && x.is_finite()),
                velocity_std_m_yr: std_vals
                    .as_ref()
                    .and_then(|v| v[i])
                    .filter(|x| valid && x.is_finite()),
                cumulative_disp_m: disp_opt.filter(|_| valid),
                temporal_coherence: tcoh_vals
                    .as_ref()
                    .and_then(|v| v[i])
                    .filter(|x| valid && x.is_finite()),
                dem_height_m: dem_vals
                    .as_ref()
                    .and_then(|v| v[i])
                    .filter(|x| valid && x.is_finite()),
            });
        }
        Ok(out)
    }

    /// Reads a single 2D layer slice (and optionally `valid_mask` / `temp_coh`)
    /// for a bounded list of in-bounds `(row, col)` pixels.
    ///
    /// Unlike [`read_profile_pixels_with_budget`], this method skips unused
    /// layers and charges **unique touched HDF5 chunks** against `QueryBudget`
    /// read ops so up to `1024 x 1024` overlays stay within budget while still
    /// honoring `Deadline`, plugin isolation, and cumulative byte caps.
    pub fn read_layer_2d_with_budget(
        &self,
        layer: CfGridOverlayLayerKind,
        coords: &[(usize, usize)],
        need_mask: bool,
        need_coh: bool,
        deadline: &Deadline,
        budget: &mut QueryBudget,
    ) -> Result<CfGrid2dBatchResult, CfGridError> {
        let axes = &self.metadata.axes;
        if coords.len() > MAX_WINDOW_CELLS {
            return Err(CfGridError::new(
                "CF_GRID_BUDGET_EXCEEDED",
                format!(
                    "overlay pixel count {} exceeds cap {MAX_WINDOW_CELLS}",
                    coords.len()
                ),
            ));
        }
        if let CfGridOverlayLayerKind::CumDisp { epoch_idx } = layer {
            if epoch_idx >= axes.n_time {
                return Err(CfGridError::new(
                    "INVALID_EPOCH_DATE",
                    format!("epoch index {epoch_idx} out of range (nt={})", axes.n_time),
                ));
            }
        }
        for &(r, c) in coords {
            if r >= axes.n_rows || c >= axes.n_cols {
                return Err(CfGridError::new(
                    "CF_GRID_OUT_OF_BOUNDS",
                    format!(
                        "pixel ({r}, {c}) is outside grid shape ({}, {})",
                        axes.n_rows, axes.n_cols
                    ),
                ));
            }
        }
        let primary_spec_2d = match layer {
            CfGridOverlayLayerKind::Velocity => {
                Some(self.velocity_spec.as_ref().ok_or_else(|| {
                    CfGridError::new(
                        "CF_GRID_LAYER_MISSING",
                        "cube does not contain a velocity layer",
                    )
                })?)
            }
            CfGridOverlayLayerKind::TempCoh => {
                Some(self.temp_coh_spec.as_ref().ok_or_else(|| {
                    CfGridError::new(
                        "CF_GRID_LAYER_MISSING",
                        "cube does not contain a temp_coh layer",
                    )
                })?)
            }
            CfGridOverlayLayerKind::DemHeight => {
                Some(self.dem_height_spec.as_ref().ok_or_else(|| {
                    CfGridError::new(
                        "CF_GRID_LAYER_MISSING",
                        "cube does not contain a dem_height layer",
                    )
                })?)
            }
            CfGridOverlayLayerKind::CumDisp { .. } => None,
        };

        if coords.is_empty() {
            return Ok(CfGrid2dBatchResult {
                values: Vec::new(),
                temp_coh: (need_coh && self.temp_coh_spec.is_some()).then(Vec::new),
                valid_mask: (need_mask && self.valid_mask_spec.is_some()).then(Vec::new),
            });
        }

        deadline.check()?;

        // Pre-charge all unique touched chunks (or bounded contiguous row-strips)
        // across primary + optional aux layers BEFORE any HDF5 dataset I/O.
        let mut total_ops = 0usize;
        let read_mask_spec = if need_mask {
            self.valid_mask_spec.as_ref()
        } else {
            None
        };
        let read_coh_spec = if need_coh && !matches!(layer, CfGridOverlayLayerKind::TempCoh) {
            self.temp_coh_spec.as_ref()
        } else {
            None
        };

        let any_contiguous = match layer {
            CfGridOverlayLayerKind::CumDisp { .. } => self.cum_disp_spec.chunk_dims.is_none(),
            _ => primary_spec_2d.is_some_and(|s| s.chunk_dims.is_none()),
        } || read_mask_spec.is_some_and(|s| s.chunk_dims.is_none())
            || read_coh_spec.is_some_and(|s| s.chunk_dims.is_none());
        let strips = if any_contiguous {
            group_contiguous_row_strips(coords, axes.n_cols)
        } else {
            Vec::new()
        };

        match layer {
            CfGridOverlayLayerKind::CumDisp { epoch_idx } => {
                let ops = if self.cum_disp_spec.chunk_dims.is_none() {
                    charge_contiguous_strips(&self.cum_disp_spec, &strips, axes.n_cols, budget)?
                } else {
                    charge_unique_chunks_3d(&self.cum_disp_spec, epoch_idx, coords, budget)?
                };
                total_ops = total_ops.checked_add(ops).ok_or_else(|| {
                    CfGridError::new("CF_GRID_BUDGET_EXCEEDED", "overlay op budget overflow")
                })?;
            }
            _ => {
                if let Some(spec) = primary_spec_2d {
                    let ops = if spec.chunk_dims.is_none() {
                        charge_contiguous_strips(spec, &strips, axes.n_cols, budget)?
                    } else {
                        charge_unique_chunks_2d(spec, coords, budget)?
                    };
                    total_ops = total_ops.checked_add(ops).ok_or_else(|| {
                        CfGridError::new("CF_GRID_BUDGET_EXCEEDED", "overlay op budget overflow")
                    })?;
                }
            }
        }
        if let Some(spec) = read_mask_spec {
            let ops = if spec.chunk_dims.is_none() {
                charge_contiguous_strips(spec, &strips, axes.n_cols, budget)?
            } else {
                charge_unique_chunks_2d(spec, coords, budget)?
            };
            total_ops = total_ops.checked_add(ops).ok_or_else(|| {
                CfGridError::new("CF_GRID_BUDGET_EXCEEDED", "overlay op budget overflow")
            })?;
        }
        if let Some(spec) = read_coh_spec {
            let ops = if spec.chunk_dims.is_none() {
                charge_contiguous_strips(spec, &strips, axes.n_cols, budget)?
            } else {
                charge_unique_chunks_2d(spec, coords, budget)?
            };
            total_ops = total_ops.checked_add(ops).ok_or_else(|| {
                CfGridError::new("CF_GRID_BUDGET_EXCEEDED", "overlay op budget overflow")
            })?;
        }
        budget.charge_ops(total_ops.max(1), "overlay 2d read")?;

        deadline.check()?;
        let raw_values = match layer {
            CfGridOverlayLayerKind::CumDisp { epoch_idx } => {
                let ds = self.open_dataset(&self.cum_disp_spec.name)?;
                if self.cum_disp_spec.chunk_dims.is_none() {
                    read_contiguous_strips_3d_epoch(
                        &ds,
                        &self.cum_disp_spec,
                        epoch_idx,
                        coords,
                        &strips,
                        axes.n_cols,
                        deadline,
                    )?
                } else {
                    read_batched_3d_epoch_cells(
                        &ds,
                        &self.cum_disp_spec,
                        epoch_idx,
                        coords,
                        axes.n_rows,
                        axes.n_cols,
                        deadline,
                    )?
                }
            }
            _ => {
                let spec = primary_spec_2d.ok_or_else(|| {
                    CfGridError::new("CF_GRID_LAYER_MISSING", "requested layer is unavailable")
                })?;
                let ds = self.open_dataset(&spec.name)?;
                if spec.chunk_dims.is_none() {
                    read_contiguous_strips_2d(&ds, spec, coords, &strips, axes.n_cols, deadline)?
                } else {
                    read_batched_2d_cells(&ds, spec, coords, axes.n_rows, axes.n_cols, deadline)?
                }
            }
        };
        let values: Vec<Option<f64>> = raw_values
            .into_iter()
            .map(|opt| opt.filter(|v| v.is_finite()))
            .collect();

        let valid_mask = match read_mask_spec {
            Some(spec) => {
                deadline.check()?;
                let ds = self.open_dataset(&spec.name)?;
                Some(if spec.chunk_dims.is_none() {
                    read_contiguous_strips_2d_mask(
                        &ds,
                        spec,
                        coords,
                        &strips,
                        axes.n_cols,
                        deadline,
                    )?
                } else {
                    read_batched_2d_mask_cells(
                        &ds,
                        spec,
                        coords,
                        axes.n_rows,
                        axes.n_cols,
                        deadline,
                    )?
                })
            }
            None => None,
        };

        let temp_coh = if need_coh && matches!(layer, CfGridOverlayLayerKind::TempCoh) {
            Some(values.clone())
        } else {
            match read_coh_spec {
                Some(spec) => {
                    deadline.check()?;
                    let ds = self.open_dataset(&spec.name)?;
                    let raw = if spec.chunk_dims.is_none() {
                        read_contiguous_strips_2d(
                            &ds,
                            spec,
                            coords,
                            &strips,
                            axes.n_cols,
                            deadline,
                        )?
                    } else {
                        read_batched_2d_cells(
                            &ds,
                            spec,
                            coords,
                            axes.n_rows,
                            axes.n_cols,
                            deadline,
                        )?
                    };
                    Some(
                        raw.into_iter()
                            .map(|opt| opt.filter(|v| v.is_finite()))
                            .collect(),
                    )
                }
                None => None,
            }
        };

        Ok(CfGrid2dBatchResult {
            values,
            temp_coh,
            valid_mask,
        })
    }

    /// Computes summary statistics strictly in bounded 2D row-strips and reads
    /// only a single scalar from `cum_disp` at `(ref_t, ref_row, ref_col)`.
    pub fn read_summary(&self) -> Result<CfGridSummaryData, CfGridError> {
        let deadline = Deadline::new(QUERY_DEADLINE)?;
        let mut budget = QueryBudget::new();
        self.read_summary_with_budget(&deadline, &mut budget)
    }

    /// Same as [`read_summary`], sharing a caller-owned `Deadline` and `QueryBudget`
    /// covering reference pixel reads, velocity strips, and coherence strips.
    pub fn read_summary_with_budget(
        &self,
        deadline: &Deadline,
        budget: &mut QueryBudget,
    ) -> Result<CfGridSummaryData, CfGridError> {
        deadline.check()?;
        let axes = &self.metadata.axes;
        let total_pixels = axes.n_rows.checked_mul(axes.n_cols).ok_or_else(|| {
            CfGridError::new("CF_GRID_BUDGET_EXCEEDED", "grid pixel count overflow")
        })?;

        let ref_rc = self.resolve_ref_row_col();
        let ref_date_idx = self.resolve_ref_epoch_index();
        let ref_date_found = ref_date_idx.is_some();
        let mut ref_valid = false;
        let mut ref_ts_value_m = None;
        let mut ref_temporal_coherence = None;
        let mut ref_dem_height_m = None;
        let mut ref_x_center = None;
        let mut ref_y_center = None;

        if let Some((ry_i, rx_i)) = ref_rc {
            if ry_i >= 0 && rx_i >= 0 {
                let (ry, rx) = (ry_i as usize, rx_i as usize);
                if ry < axes.n_rows && rx < axes.n_cols {
                    deadline.check()?;
                    ref_x_center = Some(axes.x_centers[rx]);
                    ref_y_center = Some(axes.y_centers[ry]);
                    let mask_ok = match &self.valid_mask_spec {
                        Some(spec) => {
                            charge_single_cell_2d(spec, budget)?;
                            budget.charge_ops(1, "summary ref valid_mask")?;
                            self.read_mask_cell(ry, rx)?
                        }
                        None => true,
                    };
                    let mut all_ok = mask_ok;
                    if let Some(ti) = ref_date_idx {
                        charge_single_cell_3d(&self.cum_disp_spec, budget)?;
                        budget.charge_ops(1, "summary ref cum_disp")?;
                        let cum_ds = self.open_dataset(&self.cum_disp_spec.name)?;
                        let rv = read_scalar_at_3d(&cum_ds, &self.cum_disp_spec, ti, ry, rx)?;
                        if rv.is_finite() {
                            ref_ts_value_m = Some(rv);
                        } else {
                            all_ok = false;
                        }
                    }
                    let (tc, tc_nf) = self.read_opt_2d_cell_budgeted(
                        self.temp_coh_spec.as_ref(),
                        ry,
                        rx,
                        deadline,
                        budget,
                    )?;
                    ref_temporal_coherence = tc;
                    if tc_nf {
                        all_ok = false;
                    }
                    let (dm, dm_nf) = self.read_opt_2d_cell_budgeted(
                        self.dem_height_spec.as_ref(),
                        ry,
                        rx,
                        deadline,
                        budget,
                    )?;
                    ref_dem_height_m = dm;
                    if dm_nf {
                        all_ok = false;
                    }
                    ref_valid = all_ok;
                }
            }
        }

        let velocity_stats_mm_yr = self.compute_velocity_stats(total_pixels, deadline, budget)?;
        let temporal_coherence_stats = self.compute_coherence_stats(deadline, budget)?;

        Ok(CfGridSummaryData {
            metadata: self.metadata.clone(),
            ref_row: ref_rc.map(|(r, _)| r),
            ref_col: ref_rc.map(|(_, c)| c),
            ref_x_center,
            ref_y_center,
            ref_valid,
            ref_ts_value_m,
            ref_date_found,
            ref_temporal_coherence,
            ref_dem_height_m,
            velocity_stats_mm_yr,
            temporal_coherence_stats,
        })
    }

    fn read_opt_2d_cell_budgeted(
        &self,
        spec: Option<&VarDecodeSpec>,
        row: usize,
        col: usize,
        deadline: &Deadline,
        budget: &mut QueryBudget,
    ) -> Result<(Option<f64>, bool), CfGridError> {
        let Some(s) = spec else {
            return Ok((None, false));
        };
        deadline.check()?;
        charge_single_cell_2d(s, budget)?;
        budget.charge_ops(1, &s.name)?;
        self.read_opt_2d_cell(spec, row, col)
    }

    fn compute_velocity_stats(
        &self,
        total_pixels: usize,
        deadline: &Deadline,
        budget: &mut QueryBudget,
    ) -> Result<CfGridStatsSummary, CfGridError> {
        let Some(spec) = &self.velocity_spec else {
            return Ok(CfGridStatsSummary {
                valid_pixels: 0,
                total_pixels,
                valid_ratio: 0.0,
                min: None,
                p2: None,
                p50: None,
                p98: None,
                max: None,
                std: None,
                percentile_method: "exact".to_owned(),
                reservoir_sample_size: 0,
            });
        };
        let ds = self.open_dataset(&spec.name)?;
        let mask_ds = self
            .valid_mask_spec
            .as_ref()
            .map(|m| self.open_dataset(&m.name))
            .transpose()?;
        let n_rows = self.metadata.axes.n_rows;
        let n_cols = self.metadata.axes.n_cols;
        let strip_rows = max_strip_rows(n_cols);

        let mut sampler = ReservoirStats::new(RESERVOIR_CAP, 0xE057_A6E1_C0DE_0001);
        let mut r0 = 0usize;
        while r0 < n_rows {
            deadline.check()?;
            let r1 = (r0 + strip_rows).min(n_rows);
            let strip_bytes = aligned_strip_chunk_bytes(spec, r0, r1, n_cols)?;
            budget.charge_bytes(strip_bytes, "summary velocity strip")?;
            budget.charge_ops(1, "summary velocity strip")?;
            let strip_m_yr = read_strip_2d(&ds, spec, r0, r1, n_cols)?;
            let strip_mask = match (&mask_ds, &self.valid_mask_spec) {
                (Some(mds), Some(mspec)) => {
                    let m_bytes = aligned_strip_chunk_bytes(mspec, r0, r1, n_cols)?;
                    budget.charge_bytes(m_bytes, "summary velocity mask strip")?;
                    budget.charge_ops(1, "summary velocity mask strip")?;
                    Some(read_strip_2d_mask(mds, mspec, r0, r1, n_cols)?)
                }
                _ => None,
            };
            for (i, &v_m_yr) in strip_m_yr.iter().enumerate() {
                if strip_mask.as_ref().is_some_and(|m| !m[i]) {
                    continue;
                }
                if v_m_yr.is_finite() {
                    sampler.push(v_m_yr * 1000.0); // canonical mm/yr for summary stats
                }
            }
            r0 = r1;
        }

        let valid_pixels = sampler.count;
        let valid_ratio = if total_pixels > 0 {
            ((valid_pixels as f64) / (total_pixels as f64)).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let (method, sample_size, mut sorted) = sampler.finish_sorted();
        let (p2, p50, p98) = if sorted.is_empty() {
            (None, None, None)
        } else {
            (
                Some(percentile_sorted(&sorted, 0.02)),
                Some(percentile_sorted(&sorted, 0.50)),
                Some(percentile_sorted(&sorted, 0.98)),
            )
        };
        sorted.clear();

        Ok(CfGridStatsSummary {
            valid_pixels,
            total_pixels,
            valid_ratio,
            min: sampler.min_val(),
            p2,
            p50,
            p98,
            max: sampler.max_val(),
            std: sampler.std_dev(),
            percentile_method: method.to_owned(),
            reservoir_sample_size: sample_size,
        })
    }

    fn compute_coherence_stats(
        &self,
        deadline: &Deadline,
        budget: &mut QueryBudget,
    ) -> Result<CfGridCoherenceSummary, CfGridError> {
        let Some(spec) = &self.temp_coh_spec else {
            return Ok(CfGridCoherenceSummary {
                p10: None,
                p50: None,
                p90: None,
                percentile_method: "exact".to_owned(),
                reservoir_sample_size: 0,
            });
        };
        let ds = self.open_dataset(&spec.name)?;
        let mask_ds = self
            .valid_mask_spec
            .as_ref()
            .map(|m| self.open_dataset(&m.name))
            .transpose()?;
        let n_rows = self.metadata.axes.n_rows;
        let n_cols = self.metadata.axes.n_cols;
        let strip_rows = max_strip_rows(n_cols);

        let mut sampler = ReservoirStats::new(RESERVOIR_CAP, 0xE057_A6E1_C0DE_0002);
        let mut r0 = 0usize;
        while r0 < n_rows {
            deadline.check()?;
            let r1 = (r0 + strip_rows).min(n_rows);
            let strip_bytes = aligned_strip_chunk_bytes(spec, r0, r1, n_cols)?;
            budget.charge_bytes(strip_bytes, "summary coherence strip")?;
            budget.charge_ops(1, "summary coherence strip")?;
            let strip = read_strip_2d(&ds, spec, r0, r1, n_cols)?;
            let strip_mask = match (&mask_ds, &self.valid_mask_spec) {
                (Some(mds), Some(mspec)) => {
                    let m_bytes = aligned_strip_chunk_bytes(mspec, r0, r1, n_cols)?;
                    budget.charge_bytes(m_bytes, "summary coherence mask strip")?;
                    budget.charge_ops(1, "summary coherence mask strip")?;
                    Some(read_strip_2d_mask(mds, mspec, r0, r1, n_cols)?)
                }
                _ => None,
            };
            for (i, &v) in strip.iter().enumerate() {
                if strip_mask.as_ref().is_some_and(|m| !m[i]) {
                    continue;
                }
                if v.is_finite() {
                    sampler.push(v);
                }
            }
            r0 = r1;
        }
        let (method, sample_size, sorted) = sampler.finish_sorted();
        let (p10, p50, p90) = if sorted.is_empty() {
            (None, None, None)
        } else {
            (
                Some(percentile_sorted(&sorted, 0.10)),
                Some(percentile_sorted(&sorted, 0.50)),
                Some(percentile_sorted(&sorted, 0.90)),
            )
        };
        Ok(CfGridCoherenceSummary {
            p10,
            p50,
            p90,
            percentile_method: method.to_owned(),
            reservoir_sample_size: sample_size,
        })
    }
}

fn max_strip_rows(n_cols: usize) -> usize {
    if n_cols == 0 {
        return 1;
    }
    let by_budget = (MAX_WINDOW_CELLS / n_cols).max(1);
    SUMMARY_STRIP_ROWS.min(by_budget)
}

struct ReservoirStats {
    cap: usize,
    samples: Vec<f64>,
    count: usize,
    mean: f64,
    m2: f64,
    min: f64,
    max: f64,
    rng: u64,
}

impl ReservoirStats {
    fn new(cap: usize, seed: u64) -> Self {
        Self {
            cap,
            samples: Vec::new(),
            count: 0,
            mean: 0.0,
            m2: 0.0,
            min: f64::INFINITY,
            max: f64::NEG_INFINITY,
            rng: seed,
        }
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng = x;
        x
    }

    fn push(&mut self, value: f64) {
        self.count += 1;
        if value < self.min {
            self.min = value;
        }
        if value > self.max {
            self.max = value;
        }
        let delta = value - self.mean;
        self.mean += delta / (self.count as f64);
        let delta2 = value - self.mean;
        self.m2 += delta * delta2;

        if self.samples.len() < self.cap {
            self.samples.push(value);
        } else {
            let j = (self.next_u64() as usize) % self.count;
            if j < self.cap {
                self.samples[j] = value;
            }
        }
    }

    fn min_val(&self) -> Option<f64> {
        (self.count > 0 && self.min.is_finite()).then_some(normalize_zero(self.min))
    }

    fn max_val(&self) -> Option<f64> {
        (self.count > 0 && self.max.is_finite()).then_some(normalize_zero(self.max))
    }

    fn std_dev(&self) -> Option<f64> {
        if self.count == 0 {
            return None;
        }
        let var = (self.m2 / (self.count as f64)).max(0.0);
        Some(normalize_zero(var.sqrt()))
    }

    fn finish_sorted(&mut self) -> (&'static str, usize, Vec<f64>) {
        let method = if self.count <= self.cap {
            "exact"
        } else {
            "reservoir_sample"
        };
        let mut vals = std::mem::take(&mut self.samples);
        let sample_size = vals.len();
        vals.sort_by(|a, b| a.total_cmp(b));
        (method, sample_size, vals)
    }
}

fn percentile_sorted(sorted: &[f64], q: f64) -> f64 {
    if sorted.len() == 1 {
        return normalize_zero(sorted[0]);
    }
    let pos = q.clamp(0.0, 1.0) * ((sorted.len() - 1) as f64);
    let lo = pos.floor() as usize;
    let hi = pos.ceil() as usize;
    if lo == hi {
        normalize_zero(sorted[lo])
    } else {
        let frac = pos - (lo as f64);
        normalize_zero(sorted[lo] * (1.0 - frac) + sorted[hi] * frac)
    }
}

fn normalize_zero(val: f64) -> f64 {
    if val == 0.0 {
        0.0
    } else {
        val
    }
}

fn aligned_strip_chunk_bytes(
    spec: &VarDecodeSpec,
    r0: usize,
    r1: usize,
    n_cols: usize,
) -> Result<usize, CfGridError> {
    if r1 <= r0 || n_cols == 0 {
        return Ok(0);
    }
    if let Some(ref dims) = spec.chunk_dims {
        if dims.len() == 2 && dims[0] > 0 && dims[1] > 0 {
            let cy = dims[0];
            let cx = dims[1];
            let chunks_y = ((r1 - 1) / cy) - (r0 / cy) + 1;
            let chunks_x = n_cols.div_ceil(cx);
            let cbytes = chunk_byte_size(spec)?.unwrap_or(spec.dtype_size.max(1));
            return chunks_y
                .checked_mul(chunks_x)
                .and_then(|n| n.checked_mul(cbytes))
                .ok_or_else(|| {
                    CfGridError::new(
                        "CF_GRID_BUDGET_EXCEEDED",
                        format!("aligned strip chunk byte overflow on '{}'", spec.name),
                    )
                });
        }
    }
    (r1 - r0)
        .checked_mul(n_cols)
        .and_then(|c| c.checked_mul(spec.dtype_size.max(1)))
        .ok_or_else(|| {
            CfGridError::new(
                "CF_GRID_BUDGET_EXCEEDED",
                format!("strip byte overflow on '{}'", spec.name),
            )
        })
}

fn group_contiguous_row_strips(coords: &[(usize, usize)], n_cols: usize) -> Vec<(usize, usize)> {
    if coords.is_empty() {
        return Vec::new();
    }
    let mut rows: Vec<usize> = coords.iter().map(|&(r, _)| r).collect();
    rows.sort_unstable();
    rows.dedup();
    let max_h = max_strip_rows(n_cols);
    let mut strips = Vec::new();
    let mut start = rows[0];
    let mut end = start + 1;
    for &r in &rows[1..] {
        if r == end && (end - start) < max_h {
            end += 1;
        } else {
            strips.push((start, end));
            start = r;
            end = r + 1;
        }
    }
    strips.push((start, end));
    strips
}

fn charge_contiguous_strips(
    spec: &VarDecodeSpec,
    strips: &[(usize, usize)],
    n_cols: usize,
    budget: &mut QueryBudget,
) -> Result<usize, CfGridError> {
    let mut total_bytes = 0usize;
    for &(r0, r1) in strips {
        let strip_bytes = (r1 - r0)
            .checked_mul(n_cols)
            .and_then(|n| n.checked_mul(spec.dtype_size.max(1)))
            .ok_or_else(|| {
                CfGridError::new(
                    "CF_GRID_BUDGET_EXCEEDED",
                    format!("contiguous strip byte overflow on '{}'", spec.name),
                )
            })?;
        total_bytes = total_bytes.checked_add(strip_bytes).ok_or_else(|| {
            CfGridError::new(
                "CF_GRID_BUDGET_EXCEEDED",
                format!("contiguous strip total byte overflow on '{}'", spec.name),
            )
        })?;
    }
    budget.charge_bytes(total_bytes, &format!("contiguous strip {}", spec.name))?;
    Ok(strips.len())
}

fn bucket_coords_by_strip(
    coords: &[(usize, usize)],
    strips: &[(usize, usize)],
) -> Vec<Vec<(usize, usize, usize)>> {
    let mut buckets = vec![Vec::new(); strips.len()];
    for (i, &(r, c)) in coords.iter().enumerate() {
        if let Ok(idx) = strips.binary_search_by(|&(r0, r1)| {
            if r < r0 {
                std::cmp::Ordering::Greater
            } else if r >= r1 {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Equal
            }
        }) {
            buckets[idx].push((i, r, c));
        }
    }
    buckets
}

fn read_contiguous_strips_2d(
    ds: &Dataset,
    spec: &VarDecodeSpec,
    coords: &[(usize, usize)],
    strips: &[(usize, usize)],
    n_cols: usize,
    deadline: &Deadline,
) -> Result<Vec<Option<f64>>, CfGridError> {
    let mut out = vec![None; coords.len()];
    let buckets = bucket_coords_by_strip(coords, strips);
    for (&(r0, r1), items) in strips.iter().zip(buckets) {
        if items.is_empty() {
            continue;
        }
        deadline.check()?;
        match spec.kind {
            NumericKind::I16 => {
                let arr = ds
                    .read_slice_2d::<i16, _>(s![r0..r1, 0..n_cols])
                    .map_err(|e| {
                        CfGridError::new("CF_GRID_READ_FAILED", format!("strip read failed: {e}"))
                    })?;
                for (i, r, c) in items {
                    out[i] = Some(decode_i16(arr[[r - r0, c]], spec));
                }
            }
            NumericKind::I32 => {
                let arr = ds
                    .read_slice_2d::<i32, _>(s![r0..r1, 0..n_cols])
                    .map_err(|e| {
                        CfGridError::new("CF_GRID_READ_FAILED", format!("strip read failed: {e}"))
                    })?;
                for (i, r, c) in items {
                    out[i] = Some(decode_i32(arr[[r - r0, c]], spec));
                }
            }
            NumericKind::F32 => {
                let arr = ds
                    .read_slice_2d::<f32, _>(s![r0..r1, 0..n_cols])
                    .map_err(|e| {
                        CfGridError::new("CF_GRID_READ_FAILED", format!("strip read failed: {e}"))
                    })?;
                for (i, r, c) in items {
                    out[i] = Some(decode_f32(arr[[r - r0, c]], spec));
                }
            }
            NumericKind::F64 | NumericKind::U8 => {
                return Err(CfGridError::new(
                    "CF_GRID_UNSUPPORTED_DTYPE",
                    "f64/u8 are not permitted for 2D raster layers",
                ));
            }
        }
    }
    Ok(out)
}

fn read_contiguous_strips_2d_mask(
    ds: &Dataset,
    spec: &VarDecodeSpec,
    coords: &[(usize, usize)],
    strips: &[(usize, usize)],
    n_cols: usize,
    deadline: &Deadline,
) -> Result<Vec<bool>, CfGridError> {
    let mut out = vec![false; coords.len()];
    let buckets = bucket_coords_by_strip(coords, strips);
    for (&(r0, r1), items) in strips.iter().zip(buckets) {
        if items.is_empty() {
            continue;
        }
        deadline.check()?;
        let arr = ds
            .read_slice_2d::<u8, _>(s![r0..r1, 0..n_cols])
            .map_err(|e| {
                CfGridError::new(
                    "CF_GRID_READ_FAILED",
                    format!("mask strip read failed: {e}"),
                )
            })?;
        for (i, r, c) in items {
            let val = arr[[r - r0, c]];
            if matches!(spec.fill, FillValue::U8(fv) if val == fv) || val == 0 {
                out[i] = false;
            } else if val == 1 {
                out[i] = true;
            } else {
                return Err(CfGridError::new(
                    "CF_GRID_INVALID_MASK",
                    format!("valid_mask value {val} outside allowed domain {{0, 1, 255}}"),
                ));
            }
        }
    }
    Ok(out)
}

fn read_contiguous_strips_3d_epoch(
    ds: &Dataset,
    spec: &VarDecodeSpec,
    epoch_idx: usize,
    coords: &[(usize, usize)],
    strips: &[(usize, usize)],
    n_cols: usize,
    deadline: &Deadline,
) -> Result<Vec<Option<f64>>, CfGridError> {
    let mut out = vec![None; coords.len()];
    let buckets = bucket_coords_by_strip(coords, strips);
    for (&(r0, r1), items) in strips.iter().zip(buckets) {
        if items.is_empty() {
            continue;
        }
        deadline.check()?;
        match spec.kind {
            NumericKind::I16 => {
                let arr = ds
                    .read_slice_2d::<i16, _>(s![epoch_idx, r0..r1, 0..n_cols])
                    .map_err(|e| {
                        CfGridError::new(
                            "CF_GRID_READ_FAILED",
                            format!("3D strip read failed: {e}"),
                        )
                    })?;
                for (i, r, c) in items {
                    out[i] = Some(decode_i16(arr[[r - r0, c]], spec));
                }
            }
            NumericKind::I32 => {
                let arr = ds
                    .read_slice_2d::<i32, _>(s![epoch_idx, r0..r1, 0..n_cols])
                    .map_err(|e| {
                        CfGridError::new(
                            "CF_GRID_READ_FAILED",
                            format!("3D strip read failed: {e}"),
                        )
                    })?;
                for (i, r, c) in items {
                    out[i] = Some(decode_i32(arr[[r - r0, c]], spec));
                }
            }
            NumericKind::F32 => {
                let arr = ds
                    .read_slice_2d::<f32, _>(s![epoch_idx, r0..r1, 0..n_cols])
                    .map_err(|e| {
                        CfGridError::new(
                            "CF_GRID_READ_FAILED",
                            format!("3D strip read failed: {e}"),
                        )
                    })?;
                for (i, r, c) in items {
                    out[i] = Some(decode_f32(arr[[r - r0, c]], spec));
                }
            }
            NumericKind::F64 | NumericKind::U8 => {
                return Err(CfGridError::new(
                    "CF_GRID_UNSUPPORTED_DTYPE",
                    "f64/u8 are not permitted for 3D cum_disp",
                ));
            }
        }
    }
    Ok(out)
}

type ChunkCellGroups = BTreeMap<(usize, usize), Vec<(usize, usize, usize)>>;

fn read_batched_2d_cells(
    ds: &Dataset,
    spec: &VarDecodeSpec,
    coords: &[(usize, usize)],
    n_rows: usize,
    n_cols: usize,
    deadline: &Deadline,
) -> Result<Vec<Option<f64>>, CfGridError> {
    let mut out = vec![None; coords.len()];
    let Some(ref dims) = spec.chunk_dims else {
        for (i, &(r, c)) in coords.iter().enumerate() {
            deadline.check()?;
            if r < n_rows && c < n_cols {
                out[i] = Some(read_scalar_at_2d(ds, spec, r, c)?);
            }
        }
        return Ok(out);
    };
    if dims.len() != 2 || dims[0] == 0 || dims[1] == 0 {
        return Err(CfGridError::new(
            "CF_GRID_BUDGET_EXCEEDED",
            format!("invalid 2D chunk dims on '{}'", spec.name),
        ));
    }
    let (cy, cx) = (dims[0], dims[1]);
    let mut groups: ChunkCellGroups = BTreeMap::new();
    for (i, &(r, c)) in coords.iter().enumerate() {
        if r < n_rows && c < n_cols {
            groups.entry((r / cy, c / cx)).or_default().push((i, r, c));
        }
    }
    for ((by, bx), items) in groups {
        deadline.check()?;
        let r0 = by * cy;
        let r1 = (r0 + cy).min(n_rows);
        let c0 = bx * cx;
        let c1 = (c0 + cx).min(n_cols);
        match spec.kind {
            NumericKind::I16 => {
                let arr = ds
                    .read_slice_2d::<i16, _>(s![r0..r1, c0..c1])
                    .map_err(|e| {
                        CfGridError::new("CF_GRID_READ_FAILED", format!("chunk read failed: {e}"))
                    })?;
                for (i, r, c) in items {
                    out[i] = Some(decode_i16(arr[[r - r0, c - c0]], spec));
                }
            }
            NumericKind::I32 => {
                let arr = ds
                    .read_slice_2d::<i32, _>(s![r0..r1, c0..c1])
                    .map_err(|e| {
                        CfGridError::new("CF_GRID_READ_FAILED", format!("chunk read failed: {e}"))
                    })?;
                for (i, r, c) in items {
                    out[i] = Some(decode_i32(arr[[r - r0, c - c0]], spec));
                }
            }
            NumericKind::F32 => {
                let arr = ds
                    .read_slice_2d::<f32, _>(s![r0..r1, c0..c1])
                    .map_err(|e| {
                        CfGridError::new("CF_GRID_READ_FAILED", format!("chunk read failed: {e}"))
                    })?;
                for (i, r, c) in items {
                    out[i] = Some(decode_f32(arr[[r - r0, c - c0]], spec));
                }
            }
            NumericKind::F64 | NumericKind::U8 => {
                return Err(CfGridError::new(
                    "CF_GRID_UNSUPPORTED_DTYPE",
                    "f64/u8 are not permitted for 2D raster layers",
                ));
            }
        }
    }
    Ok(out)
}

fn read_batched_2d_mask_cells(
    ds: &Dataset,
    spec: &VarDecodeSpec,
    coords: &[(usize, usize)],
    n_rows: usize,
    n_cols: usize,
    deadline: &Deadline,
) -> Result<Vec<bool>, CfGridError> {
    let mut out = vec![false; coords.len()];
    let Some(ref dims) = spec.chunk_dims else {
        for (i, &(r, c)) in coords.iter().enumerate() {
            deadline.check()?;
            if r < n_rows && c < n_cols {
                out[i] = read_scalar_at_2d_raw_mask(ds, spec, r, c)?;
            }
        }
        return Ok(out);
    };
    if dims.len() != 2 || dims[0] == 0 || dims[1] == 0 {
        return Err(CfGridError::new(
            "CF_GRID_BUDGET_EXCEEDED",
            format!("invalid 2D mask chunk dims on '{}'", spec.name),
        ));
    }
    let (cy, cx) = (dims[0], dims[1]);
    let mut groups: ChunkCellGroups = BTreeMap::new();
    for (i, &(r, c)) in coords.iter().enumerate() {
        if r < n_rows && c < n_cols {
            groups.entry((r / cy, c / cx)).or_default().push((i, r, c));
        }
    }
    for ((by, bx), items) in groups {
        deadline.check()?;
        let r0 = by * cy;
        let r1 = (r0 + cy).min(n_rows);
        let c0 = bx * cx;
        let c1 = (c0 + cx).min(n_cols);
        let arr = ds.read_slice_2d::<u8, _>(s![r0..r1, c0..c1]).map_err(|e| {
            CfGridError::new(
                "CF_GRID_READ_FAILED",
                format!("mask chunk read failed: {e}"),
            )
        })?;
        for (i, r, c) in items {
            let val = arr[[r - r0, c - c0]];
            if matches!(spec.fill, FillValue::U8(fv) if val == fv) || val == 0 {
                out[i] = false;
            } else if val == 1 {
                out[i] = true;
            } else {
                return Err(CfGridError::new(
                    "CF_GRID_INVALID_MASK",
                    format!("valid_mask value {val} outside allowed domain {{0, 1, 255}}"),
                ));
            }
        }
    }
    Ok(out)
}

fn read_batched_3d_epoch_cells(
    ds: &Dataset,
    spec: &VarDecodeSpec,
    epoch_idx: usize,
    coords: &[(usize, usize)],
    n_rows: usize,
    n_cols: usize,
    deadline: &Deadline,
) -> Result<Vec<Option<f64>>, CfGridError> {
    let mut out = vec![None; coords.len()];
    let Some(ref dims) = spec.chunk_dims else {
        for (i, &(r, c)) in coords.iter().enumerate() {
            deadline.check()?;
            if r < n_rows && c < n_cols {
                out[i] = Some(read_scalar_at_3d(ds, spec, epoch_idx, r, c)?);
            }
        }
        return Ok(out);
    };
    if dims.len() != 3 || dims[0] == 0 || dims[1] == 0 || dims[2] == 0 {
        return Err(CfGridError::new(
            "CF_GRID_BUDGET_EXCEEDED",
            format!("invalid 3D chunk dims on '{}'", spec.name),
        ));
    }
    let (cy, cx) = (dims[1], dims[2]);
    let mut groups: ChunkCellGroups = BTreeMap::new();
    for (i, &(r, c)) in coords.iter().enumerate() {
        if r < n_rows && c < n_cols {
            groups.entry((r / cy, c / cx)).or_default().push((i, r, c));
        }
    }
    for ((by, bx), items) in groups {
        deadline.check()?;
        let r0 = by * cy;
        let r1 = (r0 + cy).min(n_rows);
        let c0 = bx * cx;
        let c1 = (c0 + cx).min(n_cols);
        match spec.kind {
            NumericKind::I16 => {
                let arr = ds
                    .read_slice_2d::<i16, _>(s![epoch_idx, r0..r1, c0..c1])
                    .map_err(|e| {
                        CfGridError::new(
                            "CF_GRID_READ_FAILED",
                            format!("3D chunk read failed: {e}"),
                        )
                    })?;
                for (i, r, c) in items {
                    out[i] = Some(decode_i16(arr[[r - r0, c - c0]], spec));
                }
            }
            NumericKind::I32 => {
                let arr = ds
                    .read_slice_2d::<i32, _>(s![epoch_idx, r0..r1, c0..c1])
                    .map_err(|e| {
                        CfGridError::new(
                            "CF_GRID_READ_FAILED",
                            format!("3D chunk read failed: {e}"),
                        )
                    })?;
                for (i, r, c) in items {
                    out[i] = Some(decode_i32(arr[[r - r0, c - c0]], spec));
                }
            }
            NumericKind::F32 => {
                let arr = ds
                    .read_slice_2d::<f32, _>(s![epoch_idx, r0..r1, c0..c1])
                    .map_err(|e| {
                        CfGridError::new(
                            "CF_GRID_READ_FAILED",
                            format!("3D chunk read failed: {e}"),
                        )
                    })?;
                for (i, r, c) in items {
                    out[i] = Some(decode_f32(arr[[r - r0, c - c0]], spec));
                }
            }
            NumericKind::F64 | NumericKind::U8 => {
                return Err(CfGridError::new(
                    "CF_GRID_UNSUPPORTED_DTYPE",
                    "f64/u8 are not permitted for 3D cum_disp",
                ));
            }
        }
    }
    Ok(out)
}

fn chunk_byte_size(spec: &VarDecodeSpec) -> Result<Option<usize>, CfGridError> {
    let Some(ref dims) = spec.chunk_dims else {
        return Ok(None);
    };
    let mut bytes = spec.dtype_size.max(1);
    for &d in dims {
        if d == 0 {
            return Err(CfGridError::new(
                "CF_GRID_BUDGET_EXCEEDED",
                format!("dataset '{}' has zero-sized chunk dimension", spec.name),
            ));
        }
        bytes = bytes.checked_mul(d).ok_or_else(|| {
            CfGridError::new(
                "CF_GRID_BUDGET_EXCEEDED",
                format!("dataset '{}' chunk byte size overflow", spec.name),
            )
        })?;
    }
    Ok(Some(bytes))
}

fn charge_single_cell_2d(
    spec: &VarDecodeSpec,
    budget: &mut QueryBudget,
) -> Result<(), CfGridError> {
    let bytes = chunk_byte_size(spec)?.unwrap_or(spec.dtype_size.max(1));
    budget.charge_bytes(bytes, &format!("2D cell read {}", spec.name))
}

fn charge_single_cell_3d(
    spec: &VarDecodeSpec,
    budget: &mut QueryBudget,
) -> Result<(), CfGridError> {
    let bytes = chunk_byte_size(spec)?.unwrap_or(spec.dtype_size.max(1));
    budget.charge_bytes(bytes, &format!("3D cell read {}", spec.name))
}

fn charge_unique_chunks_2d(
    spec: &VarDecodeSpec,
    coords: &[(usize, usize)],
    budget: &mut QueryBudget,
) -> Result<usize, CfGridError> {
    let Some(cbytes) = chunk_byte_size(spec)? else {
        let total = coords
            .len()
            .checked_mul(spec.dtype_size.max(1))
            .ok_or_else(|| {
                CfGridError::new("CF_GRID_BUDGET_EXCEEDED", "contiguous read byte overflow")
            })?;
        budget.charge_bytes(total, &format!("profile contiguous {}", spec.name))?;
        return Ok(1);
    };
    let Some(ref dims) = spec.chunk_dims else {
        return Ok(1);
    };
    if dims.len() != 2 || dims[0] == 0 || dims[1] == 0 {
        return Err(CfGridError::new(
            "CF_GRID_BUDGET_EXCEEDED",
            format!("dataset '{}' has invalid 2D chunk dims", spec.name),
        ));
    }
    let mut touched = HashSet::new();
    for &(r, c) in coords {
        touched.insert((r / dims[0], c / dims[1]));
    }
    let est = touched.len().checked_mul(cbytes).ok_or_else(|| {
        CfGridError::new(
            "CF_GRID_BUDGET_EXCEEDED",
            format!("dataset '{}' chunk budget overflow", spec.name),
        )
    })?;
    budget.charge_bytes(est, &format!("profile {}", spec.name))?;
    Ok(touched.len().max(1))
}

fn charge_unique_chunks_3d(
    spec: &VarDecodeSpec,
    epoch_idx: usize,
    coords: &[(usize, usize)],
    budget: &mut QueryBudget,
) -> Result<usize, CfGridError> {
    let Some(cbytes) = chunk_byte_size(spec)? else {
        let total = coords
            .len()
            .checked_mul(spec.dtype_size.max(1))
            .ok_or_else(|| {
                CfGridError::new("CF_GRID_BUDGET_EXCEEDED", "contiguous read byte overflow")
            })?;
        budget.charge_bytes(total, &format!("profile contiguous {}", spec.name))?;
        return Ok(1);
    };
    let Some(ref dims) = spec.chunk_dims else {
        return Ok(1);
    };
    if dims.len() != 3 || dims[0] == 0 || dims[1] == 0 || dims[2] == 0 {
        return Err(CfGridError::new(
            "CF_GRID_BUDGET_EXCEEDED",
            format!("dataset '{}' has invalid 3D chunk dims", spec.name),
        ));
    }
    let ct = epoch_idx / dims[0];
    let mut touched = HashSet::new();
    for &(r, c) in coords {
        touched.insert((ct, r / dims[1], c / dims[2]));
    }
    let est = touched.len().checked_mul(cbytes).ok_or_else(|| {
        CfGridError::new(
            "CF_GRID_BUDGET_EXCEEDED",
            format!("dataset '{}' chunk budget overflow", spec.name),
        )
    })?;
    budget.charge_bytes(est, &format!("profile {}", spec.name))?;
    Ok(touched.len().max(1))
}

#[cfg(target_os = "macos")]
fn is_macos_root_alias(path: &Path) -> bool {
    let mut comps = path.components();
    matches!(comps.next(), Some(std::path::Component::RootDir))
        && comps.next().is_some()
        && comps.next().is_none()
        && matches!(path.to_str(), Some("/var") | Some("/tmp") | Some("/etc"))
        && std::fs::read_link(path)
            .map(|target| {
                let s = target.to_string_lossy();
                match path.to_str() {
                    Some("/var") => s == "private/var" || s == "/private/var",
                    Some("/tmp") => s == "private/tmp" || s == "/private/tmp",
                    Some("/etc") => s == "private/etc" || s == "/private/etc",
                    _ => false,
                }
            })
            .unwrap_or(false)
}

#[cfg(not(target_os = "macos"))]
fn is_macos_root_alias(_path: &Path) -> bool {
    false
}

fn reject_symlink_ancestors_in_reader(path: &Path) -> Result<(), CfGridError> {
    let mut cur = PathBuf::new();
    for comp in path.components() {
        cur.push(comp);
        if let Ok(meta) = std::fs::symlink_metadata(&cur) {
            if meta.file_type().is_symlink() && !is_macos_root_alias(&cur) {
                return Err(CfGridError::new(
                    "INV-BOUNDS-007",
                    "workspace root path must not contain symlinks",
                ));
            }
        }
    }
    Ok(())
}

/// Opens a `.nc` file relative to `workspace_root` using component-by-component
/// `openat` dirfd traversal on Unix (`O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC`) so
/// symlink ancestors and FIFOs cannot escape confinement or block `open(2)`.
fn open_pinned_hdf5_from_workspace(
    workspace_root: &Path,
    rel_path: &str,
    expected_root_dev_ino: Option<(u64, u64)>,
) -> Result<(StdFile, File, CfGridOpenReport), CfGridError> {
    reject_symlink_ancestors_in_reader(workspace_root)?;
    #[cfg(unix)]
    {
        let mut pinned = open_workspace_relative_nofollow_nonblocking(
            workspace_root,
            rel_path,
            expected_root_dev_ino,
        )?;
        let _ = file_status(&pinned).map_err(|_| {
            CfGridError::new(
                "INV-BOUNDS-007",
                "CF-1.8 cube handle failed regular-file identity verification",
            )
        })?;
        clear_nonblock_flag(&pinned)?;
        verify_hdf5_magic(&mut pinned)?;
        let (file, open_report) = open_hdf5_from_pinned_unix_fd(&pinned)?;
        Ok((pinned, file, open_report))
    }

    #[cfg(not(unix))]
    {
        let _ = expected_root_dev_ino;
        use std::path::Component;
        let rel = Path::new(rel_path);
        if rel_path.trim().is_empty() || rel_path.contains('\0') || rel.is_absolute() {
            return Err(CfGridError::new(
                "INV-BOUNDS-007",
                "CF-1.8 cube path must be a non-empty relative path",
            ));
        }
        for comp in rel.components() {
            match comp {
                Component::CurDir | Component::Normal(_) => {}
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    return Err(CfGridError::new(
                        "INV-BOUNDS-007",
                        "path traversal outside workspace root is forbidden",
                    ));
                }
            }
        }
        let ws_canon = std::fs::canonicalize(workspace_root).map_err(|_| {
            CfGridError::new(
                "INV-BOUNDS-007",
                "workspace root does not exist or is inaccessible",
            )
        })?;
        let joined = ws_canon.join(rel);
        let joined_canon = std::fs::canonicalize(&joined).map_err(|_| {
            CfGridError::new(
                "INV-BOUNDS-007",
                "CF-1.8 cube file does not exist or is inaccessible",
            )
        })?;
        if !joined_canon.starts_with(&ws_canon) {
            return Err(CfGridError::new(
                "INV-BOUNDS-007",
                "CF-1.8 cube path escapes authorized workspace root",
            ));
        }
        open_pinned_hdf5_readonly(&joined)
    }
}

/// Opens a regular non-symlink file, verifies HDF5 magic on that handle, and
/// opens HDF5 via descriptor path (Linux `/proc/self/fd`, macOS `/dev/fd` — NO
/// unbound path fallback) or pinned `FILE_SHARE_READ` + `long_path` + identity
/// re-check on Windows.
fn open_pinned_hdf5_readonly(
    path: &Path,
) -> Result<(StdFile, File, CfGridOpenReport), CfGridError> {
    let meta = std::fs::symlink_metadata(path).map_err(|_| {
        CfGridError::new(
            "INV-BOUNDS-007",
            "CF-1.8 cube file does not exist or is inaccessible",
        )
    })?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(CfGridError::new(
            "INV-BOUNDS-007",
            "CF-1.8 cube path must be a regular non-symlink file",
        ));
    }

    let mut pinned = open_nofollow_readonly(path)?;
    #[cfg(windows)]
    let before = file_status(&pinned).map_err(|_| {
        CfGridError::new(
            "INV-BOUNDS-007",
            "CF-1.8 cube handle failed regular-file identity verification",
        )
    })?;
    #[cfg(not(windows))]
    {
        let _ = file_status(&pinned).map_err(|_| {
            CfGridError::new(
                "INV-BOUNDS-007",
                "CF-1.8 cube handle failed regular-file identity verification",
            )
        })?;
    }
    #[cfg(unix)]
    clear_nonblock_flag(&pinned)?;
    verify_hdf5_magic(&mut pinned)?;

    #[cfg(any(target_os = "linux", target_os = "android", target_os = "macos"))]
    {
        let (file, open_report) = open_hdf5_from_pinned_unix_fd(&pinned)?;
        Ok((pinned, file, open_report))
    }

    #[cfg(windows)]
    {
        let file = open_path_with_identity_guard(path, &before)?;
        Ok((
            pinned,
            file,
            CfGridOpenReport {
                opened_via_fd: false,
                fallback_used: false,
            },
        ))
    }

    #[cfg(not(any(
        target_os = "linux",
        target_os = "android",
        target_os = "macos",
        windows
    )))]
    {
        Err(CfGridError::new(
            "CF_GRID_OPEN_FAILED",
            "single-handle CF-1.8 opening is unsupported on this platform",
        ))
    }
}

#[cfg(any(target_os = "linux", target_os = "android", target_os = "macos"))]
fn open_hdf5_from_pinned_unix_fd(
    pinned: &StdFile,
) -> Result<(File, CfGridOpenReport), CfGridError> {
    use std::os::unix::io::AsRawFd;
    let fd = pinned.as_raw_fd();
    #[cfg(any(target_os = "linux", target_os = "android"))]
    let fd_path = format!("/proc/self/fd/{fd}");
    #[cfg(target_os = "macos")]
    let fd_path = format!("/dev/fd/{fd}");
    let file = crate::hdf5_file::open(&fd_path).map_err(|e| {
        CfGridError::new(
            "CF_GRID_OPEN_FAILED",
            format!("failed to open CF-1.8 cube via bound descriptor handle: {e}"),
        )
    })?;
    Ok((
        file,
        CfGridOpenReport {
            opened_via_fd: true,
            fallback_used: false,
        },
    ))
}

#[cfg(unix)]
fn clear_nonblock_flag(file: &StdFile) -> Result<(), CfGridError> {
    use std::os::unix::io::AsRawFd;
    let fd = file.as_raw_fd();
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 {
        return Err(CfGridError::new(
            "INV-BOUNDS-007",
            "failed to read descriptor flags on CF-1.8 cube",
        ));
    }
    if flags & libc::O_NONBLOCK != 0 {
        let rc = unsafe { libc::fcntl(fd, libc::F_SETFL, flags & !libc::O_NONBLOCK) };
        if rc < 0 {
            return Err(CfGridError::new(
                "INV-BOUNDS-007",
                "failed to clear O_NONBLOCK on verified regular CF-1.8 cube",
            ));
        }
    }
    Ok(())
}

#[cfg(unix)]
fn open_workspace_relative_nofollow_nonblocking(
    workspace_root: &Path,
    rel_path: &str,
    expected_root_dev_ino: Option<(u64, u64)>,
) -> Result<StdFile, CfGridError> {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    use std::os::unix::io::FromRawFd;
    use std::path::Component;

    let rel = Path::new(rel_path);
    if rel_path.trim().is_empty() || rel_path.contains('\0') || rel.is_absolute() {
        return Err(CfGridError::new(
            "INV-BOUNDS-007",
            "CF-1.8 cube path must be a non-empty relative path",
        ));
    }
    let mut parts = Vec::new();
    for comp in rel.components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(seg) => parts.push(seg),
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(CfGridError::new(
                    "INV-BOUNDS-007",
                    "path traversal outside workspace root is forbidden",
                ));
            }
        }
    }
    if parts.is_empty() {
        return Err(CfGridError::new(
            "INV-BOUNDS-007",
            "CF-1.8 cube relative path has no filename component",
        ));
    }

    reject_symlink_ancestors_in_reader(workspace_root)?;
    let canon_root = std::fs::canonicalize(workspace_root).map_err(|_| {
        CfGridError::new(
            "INV-BOUNDS-007",
            "failed to canonicalize authorized workspace root directory",
        )
    })?;
    let expected_root_meta = std::fs::metadata(&canon_root).map_err(|_| {
        CfGridError::new(
            "INV-BOUNDS-007",
            "failed to stat authorized workspace root directory",
        )
    })?;
    if !expected_root_meta.is_dir() {
        return Err(CfGridError::new(
            "INV-BOUNDS-007",
            "authorized workspace root is not a directory",
        ));
    }

    let root_c = CString::new(canon_root.as_os_str().as_bytes())
        .map_err(|_| CfGridError::new("INV-BOUNDS-007", "workspace root path contains NUL byte"))?;
    let mut dir_fd = unsafe {
        libc::open(
            root_c.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if dir_fd < 0 {
        return Err(CfGridError::new(
            "INV-BOUNDS-007",
            "failed to open authorized workspace root directory without following symlinks",
        ));
    }

    // Bind opened root_fd identity (dev, ino) to authorization-time identity (when
    // provided) or canonicalized workspace_root before walking relative segments.
    let root_file = unsafe { StdFile::from_raw_fd(dir_fd) };
    let root_fd_meta = root_file.metadata().map_err(|_| {
        CfGridError::new(
            "INV-BOUNDS-007",
            "failed to fstat opened authorized workspace root directory",
        )
    })?;
    let (exp_dev, exp_ino) = expected_root_dev_ino
        .unwrap_or_else(|| (expected_root_meta.dev(), expected_root_meta.ino()));
    if !root_fd_meta.is_dir() || root_fd_meta.dev() != exp_dev || root_fd_meta.ino() != exp_ino {
        return Err(CfGridError::new(
            "INV-BOUNDS-007",
            "authorized workspace root identity changed before traversal (TOCTOU blocked)",
        ));
    }
    dir_fd = std::os::unix::io::IntoRawFd::into_raw_fd(root_file);

    let last_idx = parts.len() - 1;
    for (idx, seg) in parts.iter().enumerate() {
        let seg_c = CString::new(seg.as_bytes()).map_err(|_| {
            unsafe { libc::close(dir_fd) };
            CfGridError::new("INV-BOUNDS-007", "path segment contains NUL byte")
        })?;
        let is_last = idx == last_idx;
        let flags = if is_last {
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC
        } else {
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC
        };
        let next_fd = unsafe { libc::openat(dir_fd, seg_c.as_ptr(), flags) };
        unsafe { libc::close(dir_fd) };
        if next_fd < 0 {
            return Err(CfGridError::new(
                "INV-BOUNDS-007",
                "failed to open CF-1.8 cube via dirfd traversal (symlink or missing entry rejected)",
            ));
        }
        if is_last {
            let file = unsafe { StdFile::from_raw_fd(next_fd) };
            let meta = file.metadata().map_err(|_| {
                CfGridError::new("INV-BOUNDS-007", "failed to fstat opened CF-1.8 cube")
            })?;
            if !meta.is_file() {
                return Err(CfGridError::new(
                    "INV-BOUNDS-007",
                    "CF-1.8 cube target is not a regular file (FIFO/device/directory rejected)",
                ));
            }
            return Ok(file);
        }
        dir_fd = next_fd;
    }
    unsafe { libc::close(dir_fd) };
    Err(CfGridError::new(
        "INV-BOUNDS-007",
        "CF-1.8 cube dirfd traversal did not resolve a file",
    ))
}

#[cfg(unix)]
fn open_nofollow_readonly(path: &Path) -> Result<StdFile, CfGridError> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
        .map_err(|_| {
            CfGridError::new(
                "INV-BOUNDS-007",
                "failed to open CF-1.8 cube without following symlinks",
            )
        })?;
    let meta = file
        .metadata()
        .map_err(|_| CfGridError::new("INV-BOUNDS-007", "failed to fstat CF-1.8 cube"))?;
    if !meta.is_file() {
        return Err(CfGridError::new(
            "INV-BOUNDS-007",
            "CF-1.8 cube path must be a regular file (FIFO/device/directory rejected)",
        ));
    }
    Ok(file)
}

#[cfg(windows)]
fn open_nofollow_readonly(path: &Path) -> Result<StdFile, CfGridError> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ};
    std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|_| {
            CfGridError::new(
                "INV-BOUNDS-007",
                "failed to open CF-1.8 cube with shared-read reparse-point guard",
            )
        })
}

#[cfg(not(any(unix, windows)))]
fn open_nofollow_readonly(path: &Path) -> Result<StdFile, CfGridError> {
    std::fs::OpenOptions::new()
        .read(true)
        .open(path)
        .map_err(|_| CfGridError::new("INV-BOUNDS-007", "failed to open CF-1.8 cube read-only"))
}

#[cfg(windows)]
fn open_path_with_identity_guard(path: &Path, expected: &FileStatus) -> Result<File, CfGridError> {
    let check_file = open_nofollow_readonly(path)?;
    let pre = file_status(&check_file)
        .map_err(|_| CfGridError::new("INV-BOUNDS-007", "pre-open file identity unavailable"))?;
    if pre != *expected {
        return Err(CfGridError::new(
            "INV-BOUNDS-007",
            "CF-1.8 cube file identity changed before HDF5 open (TOCTOU blocked)",
        ));
    }
    drop(check_file);

    let file = crate::hdf5_file::open(path).map_err(|e| {
        CfGridError::new(
            "CF_GRID_OPEN_FAILED",
            format!("failed to open CF-1.8 cube with HDF5: {e}"),
        )
    })?;

    let post_file = open_nofollow_readonly(path)?;
    let post = file_status(&post_file)
        .map_err(|_| CfGridError::new("INV-BOUNDS-007", "post-open file identity unavailable"))?;
    if post != *expected {
        return Err(CfGridError::new(
            "INV-BOUNDS-007",
            "CF-1.8 cube file identity changed during HDF5 open (TOCTOU blocked)",
        ));
    }
    Ok(file)
}

fn verify_hdf5_magic(file: &mut StdFile) -> Result<(), CfGridError> {
    file.seek(SeekFrom::Start(0))
        .map_err(|_| CfGridError::new("CF_GRID_INVALID_SIGNATURE", "failed to seek cube start"))?;
    let mut sig = [0_u8; 8];
    file.read_exact(&mut sig).map_err(|_| {
        CfGridError::new(
            "CF_GRID_INVALID_SIGNATURE",
            "file is shorter than 8-byte HDF5 signature",
        )
    })?;
    if sig != HDF5_SIGNATURE {
        return Err(CfGridError::new(
            "CF_GRID_INVALID_SIGNATURE",
            "file does not start with valid HDF5 signature",
        ));
    }
    Ok(())
}

struct GroupFrame {
    group: Group,
    key: (u64, LocationToken),
    depth: usize,
    names: Vec<String>,
    next_idx: usize,
}

fn traverse_and_validate_security(file: &File, deadline: &Deadline) -> Result<(), CfGridError> {
    let root = file
        .group("/")
        .map_err(|_| CfGridError::new("CF_GRID_OPEN_FAILED", "cannot open root group"))?;
    let root_info = root
        .loc_info()
        .map_err(|_| CfGridError::new("CF_GRID_OPEN_FAILED", "cannot stat root group"))?;
    if root_info.num_attrs > MAX_ATTRIBUTES {
        return Err(CfGridError::new(
            "CF_GRID_BUDGET_EXCEEDED",
            "root group exceeds attribute count limit",
        ));
    }

    let root_key = (root_info.fileno, root_info.token);
    let mut active_ancestors: Vec<(u64, LocationToken)> = vec![root_key];
    let mut completed: Vec<(u64, LocationToken)> = Vec::new();
    let mut visited_datasets: Vec<(u64, LocationToken)> = Vec::new();
    let mut groups_seen = 1usize;
    let mut datasets_seen = 0usize;
    let mut links_seen = 0usize;
    let mut link_name_bytes = 0usize;

    let root_names = read_strict_hard_link_names(&root, deadline, &mut link_name_bytes)?;
    links_seen = links_seen
        .checked_add(root_names.len())
        .filter(|n| *n <= MAX_VISITED_LINKS)
        .ok_or_else(|| {
            CfGridError::new(
                "CF_GRID_BUDGET_EXCEEDED",
                "HDF5 link traversal limit exceeded",
            )
        })?;
    let mut stack = vec![GroupFrame {
        group: root,
        key: root_key,
        depth: 0,
        names: root_names,
        next_idx: 0,
    }];

    while let Some(frame) = stack.last_mut() {
        deadline.check()?;
        if frame.next_idx >= frame.names.len() {
            let key = frame.key;
            stack.pop();
            active_ancestors.retain(|k| *k != key);
            completed.push(key);
            continue;
        }
        let name = frame.names[frame.next_idx].clone();
        frame.next_idx += 1;
        let depth = frame.depth + 1;
        if depth > MAX_DEPTH {
            return Err(CfGridError::new(
                "CF_GRID_BUDGET_EXCEEDED",
                "HDF5 group nesting exceeds allowed depth",
            ));
        }
        let info = frame.group.loc_info_by_name(&name).map_err(|_| {
            CfGridError::new(
                "CF_GRID_UNSUPPORTED_OBJECT",
                format!("failed to inspect HDF5 object '{name}'"),
            )
        })?;
        if info.num_attrs > MAX_ATTRIBUTES {
            return Err(CfGridError::new(
                "CF_GRID_BUDGET_EXCEEDED",
                format!("object '{name}' exceeds attribute limit"),
            ));
        }
        let key = (info.fileno, info.token);
        match info.loc_type {
            LocationType::Group => {
                if active_ancestors.contains(&key) {
                    return Err(CfGridError::new(
                        "CF_GRID_GROUP_CYCLE",
                        format!("HDF5 group hard-link cycle detected at '{name}'"),
                    ));
                }
                if completed.contains(&key) {
                    continue;
                }
                groups_seen = groups_seen
                    .checked_add(1)
                    .filter(|n| *n <= MAX_GROUPS)
                    .ok_or_else(|| {
                        CfGridError::new(
                            "CF_GRID_BUDGET_EXCEEDED",
                            "HDF5 group count limit exceeded",
                        )
                    })?;
                let sub = frame.group.group(&name).map_err(|_| {
                    CfGridError::new(
                        "CF_GRID_UNSUPPORTED_OBJECT",
                        format!("failed to open HDF5 group '{name}'"),
                    )
                })?;
                let sub_names = read_strict_hard_link_names(&sub, deadline, &mut link_name_bytes)?;
                links_seen = links_seen
                    .checked_add(sub_names.len())
                    .filter(|n| *n <= MAX_VISITED_LINKS)
                    .ok_or_else(|| {
                        CfGridError::new(
                            "CF_GRID_BUDGET_EXCEEDED",
                            "HDF5 link traversal limit exceeded",
                        )
                    })?;
                active_ancestors.push(key);
                stack.push(GroupFrame {
                    group: sub,
                    key,
                    depth,
                    names: sub_names,
                    next_idx: 0,
                });
            }
            LocationType::Dataset => {
                if visited_datasets.contains(&key) {
                    continue;
                }
                visited_datasets.push(key);
                datasets_seen = datasets_seen
                    .checked_add(1)
                    .filter(|n| *n <= MAX_DATASETS)
                    .ok_or_else(|| {
                        CfGridError::new(
                            "CF_GRID_BUDGET_EXCEEDED",
                            "HDF5 dataset count limit exceeded",
                        )
                    })?;
                let ds = frame.group.dataset(&name).map_err(|_| {
                    CfGridError::new(
                        "CF_GRID_UNSUPPORTED_OBJECT",
                        format!("failed to open HDF5 dataset '{name}'"),
                    )
                })?;
                inspect_dataset_security(&ds, &name, deadline)?;
            }
            _ => {
                return Err(CfGridError::new(
                    "CF_GRID_UNSUPPORTED_OBJECT",
                    format!("HDF5 object '{name}' has unsupported type"),
                ));
            }
        }
    }
    Ok(())
}

fn read_strict_hard_link_names(
    group: &Group,
    deadline: &Deadline,
    link_name_bytes: &mut usize,
) -> Result<Vec<String>, CfGridError> {
    let mut group_info = H5G_info_t::default();
    let status = hdf5::sync::sync(|| unsafe { H5Gget_info(group.id(), &mut group_info) });
    if status < 0 || group_info.nlinks > MAX_DIRECT_MEMBERS as u64 {
        return Err(CfGridError::new(
            "CF_GRID_BUDGET_EXCEEDED",
            "HDF5 group exceeds direct member limit",
        ));
    }
    let count = usize::try_from(group_info.nlinks)
        .map_err(|_| CfGridError::new("CF_GRID_BUDGET_EXCEEDED", "group link count overflow"))?;
    let mut out = Vec::with_capacity(count);
    let dot = b".\0";

    for idx in 0..count {
        deadline.check()?;
        let mut linfo = H5L_info_t::default();
        let rc = hdf5::sync::sync(|| unsafe {
            H5Lget_info_by_idx2(
                group.id(),
                dot.as_ptr().cast(),
                H5_INDEX_NAME,
                H5_ITER_INC,
                idx as u64,
                &mut linfo,
                H5P_DEFAULT,
            )
        });
        if rc < 0 {
            return Err(CfGridError::new(
                "CF_GRID_FORBIDDEN_LINK",
                "failed to inspect HDF5 link info",
            ));
        }
        // Strictly reject ALL non-hard links (soft, external, user-defined).
        if linfo.type_ != H5L_TYPE_HARD {
            return Err(CfGridError::new(
                "CF_GRID_FORBIDDEN_LINK",
                format!(
                    "non-hard HDF5 link rejected (link_type={:?}); only hard links are permitted",
                    linfo.type_
                ),
            ));
        }

        let name_len = hdf5::sync::sync(|| unsafe {
            H5Lget_name_by_idx(
                group.id(),
                dot.as_ptr().cast(),
                H5_INDEX_NAME,
                H5_ITER_INC,
                idx as u64,
                ptr::null_mut(),
                0,
                H5P_DEFAULT,
            )
        });
        if name_len <= 0 || (name_len as usize) > MAX_NAME_BYTES {
            return Err(CfGridError::new(
                "CF_GRID_BUDGET_EXCEEDED",
                "HDF5 link name length out of bounds",
            ));
        }
        let len = name_len as usize;
        *link_name_bytes = link_name_bytes
            .checked_add(len)
            .filter(|n| *n <= MAX_LINK_NAME_BYTES)
            .ok_or_else(|| {
                CfGridError::new(
                    "CF_GRID_BUDGET_EXCEEDED",
                    "HDF5 link name bytes limit exceeded",
                )
            })?;
        let mut buf = vec![0_u8; len + 1];
        let copied = hdf5::sync::sync(|| unsafe {
            H5Lget_name_by_idx(
                group.id(),
                dot.as_ptr().cast(),
                H5_INDEX_NAME,
                H5_ITER_INC,
                idx as u64,
                buf.as_mut_ptr().cast(),
                buf.len(),
                H5P_DEFAULT,
            )
        });
        if copied < 0 || copied as usize != len || buf[len] != 0 {
            return Err(CfGridError::new(
                "CF_GRID_FORBIDDEN_LINK",
                "HDF5 link name copy mismatch",
            ));
        }
        let name = std::str::from_utf8(&buf[..len])
            .map_err(|_| CfGridError::new("CF_GRID_FORBIDDEN_LINK", "non-UTF-8 HDF5 link name"))?;
        if name.as_bytes().contains(&0) {
            return Err(CfGridError::new(
                "CF_GRID_FORBIDDEN_LINK",
                "HDF5 link name contains NUL byte",
            ));
        }
        out.push(name.to_owned());
    }
    Ok(out)
}

fn inspect_dataset_security(
    ds: &Dataset,
    name: &str,
    deadline: &Deadline,
) -> Result<(), CfGridError> {
    let shape = ds.shape();
    if shape.len() > 3 {
        return Err(CfGridError::new(
            "CF_GRID_INVALID_SHAPE",
            format!("dataset '{name}' rank {} exceeds maximum 3", shape.len()),
        ));
    }
    for &d in &shape {
        if d == 0 || d > MAX_DIM {
            return Err(CfGridError::new(
                "CF_GRID_BUDGET_EXCEEDED",
                format!("dataset '{name}' dimension {d} is out of bounds (1..={MAX_DIM})"),
            ));
        }
    }
    deadline.check()?;

    let dcpl = ds.dcpl().map_err(|_| {
        CfGridError::new(
            "CF_GRID_OPEN_FAILED",
            format!("cannot read creation property list for '{name}'"),
        )
    })?;
    let layout = dcpl.get_layout().map_err(|_| {
        CfGridError::new(
            "CF_GRID_VIRTUAL_DATASET",
            format!("cannot query storage layout for '{name}'"),
        )
    })?;
    if layout == Layout::Virtual {
        return Err(CfGridError::new(
            "CF_GRID_VIRTUAL_DATASET",
            format!("dataset '{name}' uses forbidden HDF5 virtual dataset (VDS) layout"),
        ));
    }
    let ext_count = hdf5::sync::sync(|| unsafe { H5Pget_external_count(dcpl.id()) });
    if ext_count != 0 {
        return Err(CfGridError::new(
            "CF_GRID_EXTERNAL_STORAGE",
            format!("dataset '{name}' uses forbidden external raw storage"),
        ));
    }
    let dtype_size = ds
        .dtype()
        .map_err(|_| {
            CfGridError::new(
                "CF_GRID_UNSUPPORTED_DTYPE",
                format!("cannot read datatype for '{name}'"),
            )
        })?
        .size();
    validate_hdf5_filter_pipeline(dcpl.id(), dtype_size).map_err(|reason| {
        CfGridError::new(
            "CF_GRID_FORBIDDEN_FILTER",
            format!("dataset '{name}' rejected: {reason}"),
        )
    })?;

    if layout == Layout::Chunked {
        let Some(chunk_dims) = ds.chunk() else {
            return Err(CfGridError::new(
                "CF_GRID_OPEN_FAILED",
                format!("chunked dataset '{name}' is missing chunk dimensions"),
            ));
        };
        let mut chunk_bytes = dtype_size.max(1);
        for cd in chunk_dims {
            chunk_bytes = chunk_bytes.checked_mul(cd).ok_or_else(|| {
                CfGridError::new(
                    "CF_GRID_BUDGET_EXCEEDED",
                    format!("dataset '{name}' chunk byte size overflow"),
                )
            })?;
        }
        if chunk_bytes > MAX_CHUNK_BYTES {
            return Err(CfGridError::new(
                "CF_GRID_BUDGET_EXCEEDED",
                format!(
                    "dataset '{name}' uncompressed chunk size ({chunk_bytes} B) exceeds {MAX_CHUNK_BYTES} B limit"
                ),
            ));
        }
    }
    deadline.check()
}

fn open_required_dataset(root: &Group, name: &str) -> Result<Dataset, CfGridError> {
    root.dataset(name).map_err(|_| {
        CfGridError::new(
            "CF_GRID_MISSING_VARIABLE",
            format!("required CF-1.8 variable '{name}' is missing"),
        )
    })
}

fn attr_exists(obj: &hdf5::Location, name: &str) -> bool {
    let Ok(c) = CString::new(name) else {
        return false;
    };
    let status = hdf5::sync::sync(|| unsafe { hdf5_sys::h5a::H5Aexists(obj.id(), c.as_ptr()) });
    status > 0
}

fn read_attr_string(obj: &hdf5::Location, name: &str) -> Result<Option<String>, CfGridError> {
    if !attr_exists(obj, name) {
        return Ok(None);
    }
    let attr = obj.attr(name).map_err(|_| {
        CfGridError::new(
            "CF_GRID_OPEN_FAILED",
            format!("failed to open attribute '{name}'"),
        )
    })?;
    let val = read_string_from_attr(&attr, name)?;
    Ok(Some(val))
}

fn read_attr_scalar_or_len1<T: hdf5::types::H5Type + Copy>(
    attr: &Attribute,
    name: &str,
) -> Result<T, CfGridError> {
    let shape = attr.shape();
    if shape.is_empty() {
        attr.read_scalar::<T>().map_err(|_| {
            CfGridError::new("CF_GRID_OPEN_FAILED", format!("failed reading '{name}'"))
        })
    } else if shape == [1] {
        attr.read_1d::<T>()
            .ok()
            .and_then(|a| a.first().copied())
            .ok_or_else(|| {
                CfGridError::new("CF_GRID_OPEN_FAILED", format!("failed reading '{name}'"))
            })
    } else {
        Err(CfGridError::new(
            "CF_GRID_INVALID_METADATA",
            format!("attribute '{name}' must be scalar or length-1, got shape {shape:?}"),
        ))
    }
}

fn read_string_from_attr(attr: &Attribute, name: &str) -> Result<String, CfGridError> {
    // Reject non-scalar / multi-element string arrays BEFORE any H5Aread FFI call.
    let shape = attr.shape();
    if !(shape.is_empty() || shape == [1]) {
        return Err(CfGridError::new(
            "CF_GRID_INVALID_METADATA",
            format!("string attribute '{name}' must be scalar or length-1, got shape {shape:?}"),
        ));
    }

    let desc = attr
        .dtype()
        .map_err(|_| CfGridError::new("CF_GRID_OPEN_FAILED", format!("bad attr dtype '{name}'")))?
        .to_descriptor()
        .map_err(|_| {
            CfGridError::new(
                "CF_GRID_OPEN_FAILED",
                format!("unsupported attr descriptor '{name}'"),
            )
        })?;

    let raw = match desc {
        TypeDescriptor::VarLenUnicode | TypeDescriptor::VarLenAscii => {
            read_vlen_string_attr_bounded(attr, name)?
        }
        TypeDescriptor::FixedUnicode(len) | TypeDescriptor::FixedAscii(len) => {
            let cap = 1usize.checked_mul(len).ok_or_else(|| {
                CfGridError::new(
                    "CF_GRID_BUDGET_EXCEEDED",
                    format!("attribute '{name}' fixed string capacity overflow"),
                )
            })?;
            if cap > MAX_ATTR_STRING_BYTES {
                return Err(CfGridError::new(
                    "CF_GRID_BUDGET_EXCEEDED",
                    format!("attribute '{name}' exceeds string byte limit"),
                ));
            }
            read_fixed_string_attr_bytes(attr, cap)?
        }
        _ => {
            return Err(CfGridError::new(
                "CF_GRID_INVALID_METADATA",
                format!("attribute '{name}' must be a string"),
            ));
        }
    };
    if raw.len() > MAX_ATTR_STRING_BYTES {
        return Err(CfGridError::new(
            "CF_GRID_BUDGET_EXCEEDED",
            format!("attribute '{name}' exceeds string byte limit"),
        ));
    }
    Ok(raw.trim_end_matches('\0').trim().to_owned())
}

unsafe fn bounded_cstr_len(ptr: *const std::ffi::c_char, max: usize) -> usize {
    let mut len = 0usize;
    while len < max {
        // SAFETY: Caller guarantees `ptr` points to a NUL-terminated HDF5 C string.
        if unsafe { *ptr.add(len) } == 0 {
            break;
        }
        len += 1;
    }
    len
}

fn read_vlen_string_attr_bounded(attr: &Attribute, name: &str) -> Result<String, CfGridError> {
    let storage_bytes =
        hdf5::sync::sync(|| unsafe { hdf5_sys::h5a::H5Aget_storage_size(attr.id()) });
    // libhdf5 limitation: H5Aread does not accept a data-transfer property list
    // (so H5Pset_vlen_mem_manager cannot cap the native global-heap allocation
    // before H5Aread returns). Global-heap payloads are stored uncompressed in
    // the HDF5 file, so we reject headers exceeding MAX_ATTR_STRING_BYTES up
    // front, cap Rust scanning/allocation via bounded_cstr_len before copying
    // into a Rust String, always reclaim via H5Treclaim, and fail closed if
    // H5Treclaim returns an error.
    if storage_bytes > (MAX_ATTR_STRING_BYTES as u64) {
        return Err(CfGridError::new(
            "CF_GRID_BUDGET_EXCEEDED",
            format!("variable-length string attribute '{name}' storage exceeds limit"),
        ));
    }
    let dtype = attr
        .dtype()
        .map_err(|_| CfGridError::new("CF_GRID_OPEN_FAILED", "cannot read vlen attr dtype"))?;
    let space = attr
        .space()
        .map_err(|_| CfGridError::new("CF_GRID_OPEN_FAILED", "cannot read vlen attr space"))?;
    let mut raw_ptr: *mut std::ffi::c_char = ptr::null_mut();
    let rc = hdf5::sync::sync(|| unsafe {
        hdf5_sys::h5a::H5Aread(
            attr.id(),
            dtype.id(),
            std::ptr::addr_of_mut!(raw_ptr).cast(),
        )
    });
    if rc < 0 {
        return Err(CfGridError::new(
            "CF_GRID_OPEN_FAILED",
            format!("failed reading variable-length string attribute '{name}'"),
        ));
    }

    let result = if raw_ptr.is_null() {
        Ok(String::new())
    } else {
        let len = unsafe { bounded_cstr_len(raw_ptr, MAX_ATTR_STRING_BYTES + 1) };
        if len > MAX_ATTR_STRING_BYTES {
            Err(CfGridError::new(
                "CF_GRID_BUDGET_EXCEEDED",
                format!("variable-length string attribute '{name}' exceeds {MAX_ATTR_STRING_BYTES} B limit"),
            ))
        } else {
            let bytes = unsafe { std::slice::from_raw_parts(raw_ptr.cast::<u8>(), len) };
            std::str::from_utf8(bytes).map(str::to_owned).map_err(|_| {
                CfGridError::new(
                    "CF_GRID_INVALID_METADATA",
                    format!("attribute '{name}' contains invalid UTF-8"),
                )
            })
        }
    };

    // Always reclaim HDF5-allocated variable-length memory even on error and propagate failure.
    let reclaim_rc = hdf5::sync::sync(|| unsafe {
        hdf5_sys::h5t::H5Treclaim(
            dtype.id(),
            space.id(),
            H5P_DEFAULT,
            std::ptr::addr_of_mut!(raw_ptr).cast(),
        )
    });
    if reclaim_rc < 0 {
        return Err(CfGridError::new(
            "CF_GRID_OPEN_FAILED",
            format!("H5Treclaim failed for variable-length string attribute '{name}'"),
        ));
    }
    result
}

fn read_fixed_string_attr_bytes(attr: &Attribute, len: usize) -> Result<String, CfGridError> {
    let mut buf = vec![0_u8; len];
    let dtype = attr
        .dtype()
        .map_err(|_| CfGridError::new("CF_GRID_OPEN_FAILED", "cannot read attr datatype"))?;
    let rc = hdf5::sync::sync(|| unsafe {
        hdf5_sys::h5a::H5Aread(attr.id(), dtype.id(), buf.as_mut_ptr().cast())
    });
    if rc < 0 {
        return Err(CfGridError::new(
            "CF_GRID_OPEN_FAILED",
            "failed to read fixed-length string attribute",
        ));
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8(buf[..end].to_vec())
        .map_err(|_| CfGridError::new("CF_GRID_INVALID_METADATA", "non-UTF-8 string attribute"))
}

fn read_attr_f64(obj: &hdf5::Location, name: &str) -> Result<Option<f64>, CfGridError> {
    if !attr_exists(obj, name) {
        return Ok(None);
    }
    let attr = obj.attr(name).map_err(|_| {
        CfGridError::new(
            "CF_GRID_OPEN_FAILED",
            format!("failed opening attr '{name}'"),
        )
    })?;
    let desc = attr
        .dtype()
        .map_err(|_| CfGridError::new("CF_GRID_OPEN_FAILED", format!("bad attr dtype '{name}'")))?
        .to_descriptor()
        .map_err(|_| {
            CfGridError::new(
                "CF_GRID_OPEN_FAILED",
                format!("bad attr descriptor '{name}'"),
            )
        })?;
    let val = match desc {
        TypeDescriptor::Float(FloatSize::U8) => read_attr_scalar_or_len1::<f64>(&attr, name)?,
        TypeDescriptor::Float(FloatSize::U4) => {
            f64::from(read_attr_scalar_or_len1::<f32>(&attr, name)?)
        }
        TypeDescriptor::Integer(IntSize::U8) => {
            read_attr_scalar_or_len1::<i64>(&attr, name)? as f64
        }
        TypeDescriptor::Integer(IntSize::U4) => {
            f64::from(read_attr_scalar_or_len1::<i32>(&attr, name)?)
        }
        TypeDescriptor::Integer(IntSize::U2) => {
            f64::from(read_attr_scalar_or_len1::<i16>(&attr, name)?)
        }
        TypeDescriptor::Integer(IntSize::U1) => {
            f64::from(read_attr_scalar_or_len1::<i8>(&attr, name)?)
        }
        TypeDescriptor::Unsigned(IntSize::U4) => {
            f64::from(read_attr_scalar_or_len1::<u32>(&attr, name)?)
        }
        TypeDescriptor::Unsigned(IntSize::U2) => {
            f64::from(read_attr_scalar_or_len1::<u16>(&attr, name)?)
        }
        TypeDescriptor::Unsigned(IntSize::U1) => {
            f64::from(read_attr_scalar_or_len1::<u8>(&attr, name)?)
        }
        _ => {
            return Err(CfGridError::new(
                "CF_GRID_INVALID_METADATA",
                format!("attribute '{name}' must be numeric"),
            ));
        }
    };
    Ok(Some(val))
}

fn read_attr_i64(obj: &hdf5::Location, name: &str) -> Result<Option<i64>, CfGridError> {
    if !attr_exists(obj, name) {
        return Ok(None);
    }
    let attr = obj.attr(name).map_err(|_| {
        CfGridError::new(
            "CF_GRID_OPEN_FAILED",
            format!("failed opening attr '{name}'"),
        )
    })?;
    let desc = attr
        .dtype()
        .map_err(|_| CfGridError::new("CF_GRID_OPEN_FAILED", format!("bad attr dtype '{name}'")))?
        .to_descriptor()
        .map_err(|_| {
            CfGridError::new(
                "CF_GRID_OPEN_FAILED",
                format!("bad attr descriptor '{name}'"),
            )
        })?;
    let val = match desc {
        TypeDescriptor::Integer(IntSize::U8) => read_attr_scalar_or_len1::<i64>(&attr, name)?,
        TypeDescriptor::Integer(IntSize::U4) => {
            i64::from(read_attr_scalar_or_len1::<i32>(&attr, name)?)
        }
        TypeDescriptor::Integer(IntSize::U2) => {
            i64::from(read_attr_scalar_or_len1::<i16>(&attr, name)?)
        }
        TypeDescriptor::Integer(IntSize::U1) => {
            i64::from(read_attr_scalar_or_len1::<i8>(&attr, name)?)
        }
        TypeDescriptor::Unsigned(IntSize::U4) => {
            i64::from(read_attr_scalar_or_len1::<u32>(&attr, name)?)
        }
        TypeDescriptor::Unsigned(IntSize::U2) => {
            i64::from(read_attr_scalar_or_len1::<u16>(&attr, name)?)
        }
        TypeDescriptor::Unsigned(IntSize::U1) => {
            i64::from(read_attr_scalar_or_len1::<u8>(&attr, name)?)
        }
        _ => {
            return Err(CfGridError::new(
                "CF_GRID_INVALID_METADATA",
                format!("attribute '{name}' must be an integer"),
            ));
        }
    };
    Ok(Some(val))
}

fn parse_root_attrs(root: &Group) -> Result<CfGridRootAttrs, CfGridError> {
    let conventions = read_attr_string(root, "Conventions")?.ok_or_else(|| {
        CfGridError::new(
            "CF_GRID_INVALID_CONVENTIONS",
            "missing required root attribute 'Conventions'",
        )
    })?;
    let has_cf18 = conventions
        .split_whitespace()
        .any(|tok| tok == CF_GRID_CONVENTIONS_TOKEN);
    if !has_cf18 {
        return Err(CfGridError::new(
            "CF_GRID_INVALID_CONVENTIONS",
            format!(
                "root Conventions '{conventions}' does not declare '{CF_GRID_CONVENTIONS_TOKEN}'"
            ),
        ));
    }

    let schema_version = read_attr_string(root, "schema_version")?.ok_or_else(|| {
        CfGridError::new(
            "CF_GRID_UNSUPPORTED_SCHEMA",
            "missing required root attribute 'schema_version'",
        )
    })?;
    if schema_version != CF_GRID_SCHEMA_VERSION {
        return Err(CfGridError::new(
            "CF_GRID_UNSUPPORTED_SCHEMA",
            format!("unsupported schema_version '{schema_version}'; expected '{CF_GRID_SCHEMA_VERSION}'"),
        ));
    }

    let los_sign = read_attr_string(root, "los_sign")?.ok_or_else(|| {
        CfGridError::new(
            "CF_GRID_INVALID_METADATA",
            "missing required root attribute 'los_sign'",
        )
    })?;
    if los_sign.is_empty() {
        return Err(CfGridError::new(
            "CF_GRID_INVALID_METADATA",
            "root attribute 'los_sign' must be non-empty",
        ));
    }

    let wavelength_m = read_attr_f64(root, "wavelength_m")?.ok_or_else(|| {
        CfGridError::new(
            "CF_GRID_INVALID_METADATA",
            "missing required root attribute 'wavelength_m'",
        )
    })?;
    if !wavelength_m.is_finite() || wavelength_m <= 0.0 || wavelength_m > 10.0 {
        return Err(CfGridError::new(
            "CF_GRID_INVALID_METADATA",
            format!("wavelength_m ({wavelength_m}) must be finite and in (0, 10] m"),
        ));
    }

    let orbit_raw = read_attr_string(root, "orbit_direction")?.ok_or_else(|| {
        CfGridError::new(
            "CF_GRID_INVALID_METADATA",
            "missing required root attribute 'orbit_direction'",
        )
    })?;
    let orbit_direction = orbit_raw.to_ascii_uppercase();

    let look_raw = read_attr_string(root, "look_direction")?.ok_or_else(|| {
        CfGridError::new(
            "CF_GRID_INVALID_METADATA",
            "missing required root attribute 'look_direction'",
        )
    })?;
    let look_direction = look_raw.to_ascii_uppercase();

    let ref_date_raw = read_attr_string(root, "reference_date")?.ok_or_else(|| {
        CfGridError::new(
            "CF_GRID_INVALID_METADATA",
            "missing required root attribute 'reference_date'",
        )
    })?;
    let reference_date_yyyymmdd = normalize_iso_or_compact_date(&ref_date_raw)?;

    let reference_method = read_attr_string(root, "reference_method")?.ok_or_else(|| {
        CfGridError::new(
            "CF_GRID_INVALID_METADATA",
            "missing required root attribute 'reference_method'",
        )
    })?;

    let track_number = read_attr_string(root, "track_number")
        .ok()
        .flatten()
        .or_else(|| {
            read_attr_i64(root, "track_number")
                .ok()
                .flatten()
                .map(|n| n.to_string())
        });

    let read_finite_ref = |name: &str| -> Result<Option<f64>, CfGridError> {
        match read_attr_f64(root, name)? {
            Some(v) if v.is_finite() => Ok(Some(v)),
            Some(_) => Err(CfGridError::new(
                "CF_GRID_INVALID_METADATA",
                format!("reference attribute '{name}' must be finite"),
            )),
            None => Ok(None),
        }
    };
    let reference_lat = read_finite_ref("reference_lat")?;
    let reference_lon = read_finite_ref("reference_lon")?;
    let reference_y_m = read_finite_ref("reference_y")?;
    let reference_x_m = read_finite_ref("reference_x")?;
    let reference_row = read_attr_i64(root, "reference_row")?;
    let reference_col = read_attr_i64(root, "reference_col")?;

    if reference_lat.is_some() != reference_lon.is_some() {
        return Err(CfGridError::new(
            "CF_GRID_INVALID_METADATA",
            "reference_lat and reference_lon must be specified together",
        ));
    }
    if reference_y_m.is_some() != reference_x_m.is_some() {
        return Err(CfGridError::new(
            "CF_GRID_INVALID_METADATA",
            "reference_y and reference_x must be specified together",
        ));
    }
    if reference_row.is_some() != reference_col.is_some() {
        return Err(CfGridError::new(
            "CF_GRID_INVALID_METADATA",
            "reference_row and reference_col must be specified together",
        ));
    }

    Ok(CfGridRootAttrs {
        conventions,
        schema_version,
        los_sign,
        wavelength_m,
        orbit_direction,
        look_direction,
        reference_date_yyyymmdd,
        reference_method,
        reference_lat,
        reference_lon,
        reference_y_m,
        reference_x_m,
        reference_row,
        reference_col,
        platform: read_attr_string(root, "platform").ok().flatten(),
        sensor: read_attr_string(root, "sensor").ok().flatten(),
        track_number,
    })
}

type ParsedAxesAndInventory = (
    CfGridAxisMeta,
    Vec<CfGridCompanionInfo>,
    CfGridLayersPresent,
    Option<Vec<f64>>,
);

fn parse_axes_crs_and_inventory(
    root: &Group,
    crs_ds: &Dataset,
) -> Result<ParsedAxesAndInventory, CfGridError> {
    // 1. Parse time coordinate
    let time_ds = open_required_dataset(root, "time")?;
    let time_units = read_attr_string(&time_ds, "units")?.ok_or_else(|| {
        CfGridError::new(
            "CF_GRID_INVALID_TIME_UNITS",
            "time variable is missing 'units'",
        )
    })?;
    if time_units != CF_GRID_TIME_UNITS {
        return Err(CfGridError::new(
            "CF_GRID_INVALID_TIME_UNITS",
            format!("unsupported time units '{time_units}'; expected '{CF_GRID_TIME_UNITS}'"),
        ));
    }
    if let Some(cal) = read_attr_string(&time_ds, "calendar")? {
        let cal_lc = cal.to_ascii_lowercase();
        if !matches!(
            cal_lc.as_str(),
            "standard" | "gregorian" | "proleptic_gregorian"
        ) {
            return Err(CfGridError::new(
                "CF_GRID_INVALID_TIME_UNITS",
                format!("unsupported calendar '{cal}' on time axis"),
            ));
        }
    }
    let time_days = read_1d_f64_bounded(&time_ds, "time", MAX_TIME_EPOCHS)?;
    if time_days.is_empty() {
        return Err(CfGridError::new(
            "CF_GRID_INVALID_TIME_AXIS",
            "time coordinate axis cannot be empty",
        ));
    }
    let mut dates_yyyymmdd = Vec::with_capacity(time_days.len());
    let mut prev_day: Option<i64> = None;
    for (idx, &d) in time_days.iter().enumerate() {
        if !d.is_finite() || !(-719_468.0..=2_932_897.0).contains(&d) {
            return Err(CfGridError::new(
                "CF_GRID_INVALID_TIME_AXIS",
                format!("time coordinate contains non-finite or out-of-range value at index {idx}"),
            ));
        }
        let day = d.floor() as i64;
        if let Some(pd) = prev_day {
            if day <= pd {
                return Err(CfGridError::new(
                    "CF_GRID_INVALID_TIME_AXIS",
                    format!(
                        "time coordinate UTC calendar day is not strictly increasing at index {idx}"
                    ),
                ));
            }
        }
        prev_day = Some(day);
        dates_yyyymmdd.push(epoch_days_to_yyyymmdd(day)?);
    }

    // 2. Determine geographic (lat, lon) vs projected (y, x)
    let has_lat_lon = root.dataset("lat").is_ok() && root.dataset("lon").is_ok();
    let has_y_x = root.dataset("y").is_ok() && root.dataset("x").is_ok();
    let (is_geographic, y_name, x_name) = match (has_lat_lon, has_y_x) {
        (true, false) => (true, "lat", "lon"),
        (false, true) => (false, "y", "x"),
        _ => {
            return Err(CfGridError::new(
                "CF_GRID_MISSING_VARIABLE",
                "cube must define exactly one spatial axis pair: (lat, lon) or (y, x)",
            ));
        }
    };
    let y_ds = open_required_dataset(root, y_name)?;
    let x_ds = open_required_dataset(root, x_name)?;
    let y_centers = read_1d_f64_bounded(&y_ds, y_name, MAX_META_ARRAY_ELEMS)?;
    let x_centers = read_1d_f64_bounded(&x_ds, x_name, MAX_META_ARRAY_ELEMS)?;
    if y_centers.is_empty() || x_centers.is_empty() {
        return Err(CfGridError::new(
            "CF_GRID_INVALID_GRID",
            "spatial coordinate axes must be non-empty",
        ));
    }
    let n_rows = y_centers.len();
    let n_cols = x_centers.len();
    let total_pixels = n_rows
        .checked_mul(n_cols)
        .ok_or_else(|| CfGridError::new("CF_GRID_BUDGET_EXCEEDED", "grid pixel count overflow"))?;
    if total_pixels > MAX_GRID_PIXELS {
        return Err(CfGridError::new(
            "CF_GRID_BUDGET_EXCEEDED",
            format!("grid pixel count ({total_pixels}) exceeds limit ({MAX_GRID_PIXELS})"),
        ));
    }

    // Validate spatial axis units match geographic vs projected convention when declared.
    if let Some(yu) = read_attr_string(&y_ds, "units")? {
        let ok = if is_geographic {
            yu == "degrees_north"
        } else {
            matches!(yu.to_ascii_lowercase().as_str(), "m" | "metre" | "meter")
        };
        if !ok {
            return Err(CfGridError::new(
                "CF_GRID_UNSUPPORTED_UNITS",
                format!("incompatible '{y_name}' axis units '{yu}'"),
            ));
        }
    }
    if let Some(xu) = read_attr_string(&x_ds, "units")? {
        let ok = if is_geographic {
            xu == "degrees_east"
        } else {
            matches!(xu.to_ascii_lowercase().as_str(), "m" | "metre" | "meter")
        };
        if !ok {
            return Err(CfGridError::new(
                "CF_GRID_UNSUPPORTED_UNITS",
                format!("incompatible '{x_name}' axis units '{xu}'"),
            ));
        }
    }

    // 3. Parse scalar `crs` grid_mapping variable & GeoTransform
    if !crs_ds.shape().is_empty() {
        return Err(CfGridError::new(
            "CF_GRID_INVALID_SHAPE",
            "grid_mapping variable 'crs' must be scalar",
        ));
    }
    let epsg_code = read_attr_i64(crs_ds, "epsg_code")?;
    let crs_wkt = read_attr_string(crs_ds, "crs_wkt")?
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            CfGridError::new(
                "CF_GRID_INVALID_METADATA",
                "scalar 'crs' variable is missing required 'crs_wkt' attribute",
            )
        })?;
    let spatial_ref = read_attr_string(crs_ds, "spatial_ref")?
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            CfGridError::new(
                "CF_GRID_INVALID_METADATA",
                "scalar 'crs' variable is missing required 'spatial_ref' attribute",
            )
        })?;
    let grid_mapping_name = read_attr_string(crs_ds, "grid_mapping_name")?
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            CfGridError::new(
                "CF_GRID_INVALID_METADATA",
                "scalar 'crs' variable is missing required 'grid_mapping_name' attribute",
            )
        })?;
    if is_geographic {
        if grid_mapping_name != "latitude_longitude" {
            return Err(CfGridError::new(
                "CF_GRID_CRS_CONFLICT",
                format!("geographic cube must declare grid_mapping_name = 'latitude_longitude', got '{grid_mapping_name}'"),
            ));
        }
        if let Some(code) = epsg_code {
            if code != 4326 {
                return Err(CfGridError::new(
                    "CF_GRID_CRS_CONFLICT",
                    format!("geographic cube epsg_code={code} is not WGS84 (EPSG:4326)"),
                ));
            }
        }
    } else {
        if grid_mapping_name == "latitude_longitude" {
            return Err(CfGridError::new(
                "CF_GRID_CRS_CONFLICT",
                "projected (y, x) cube cannot declare grid_mapping_name = 'latitude_longitude'",
            ));
        }
        if epsg_code == Some(4326) {
            return Err(CfGridError::new(
                "CF_GRID_CRS_CONFLICT",
                "projected (y, x) cube cannot declare geographic epsg_code = 4326",
            ));
        }
    }
    let wkt_epsg = parse_top_level_epsg_from_wkt(&crs_wkt)?;
    let sref_epsg = parse_top_level_epsg_from_wkt(&spatial_ref)?;
    if let (Some(a), Some(b)) = (wkt_epsg, sref_epsg) {
        if a != b {
            return Err(CfGridError::new(
                "CF_GRID_CRS_CONFLICT",
                format!(
                    "crs_wkt top-level EPSG ({a}) disagrees with spatial_ref top-level EPSG ({b})"
                ),
            ));
        }
    }
    if let Some(code) = epsg_code {
        if let Some(a) = wkt_epsg {
            if a != code {
                return Err(CfGridError::new(
                    "CF_GRID_CRS_CONFLICT",
                    format!(
                        "crs.epsg_code ({code}) disagrees with top-level EPSG ({a}) in crs_wkt"
                    ),
                ));
            }
        }
        if let Some(b) = sref_epsg {
            if b != code {
                return Err(CfGridError::new(
                    "CF_GRID_CRS_CONFLICT",
                    format!(
                        "crs.epsg_code ({code}) disagrees with top-level EPSG ({b}) in spatial_ref"
                    ),
                ));
            }
        }
    }
    let crs_wkt = Some(crs_wkt);
    let spatial_ref = Some(spatial_ref);
    let gt_raw = read_attr_string(crs_ds, "GeoTransform")?.ok_or_else(|| {
        CfGridError::new(
            "CF_GRID_INVALID_GEOTRANSFORM",
            "scalar 'crs' variable is missing required 'GeoTransform' attribute",
        )
    })?;
    let geotransform = parse_geotransform(&gt_raw)?;
    if geotransform[2] != 0.0 || geotransform[4] != 0.0 {
        return Err(CfGridError::new(
            "CF_GRID_INVALID_GEOTRANSFORM",
            "rotated or sheared GeoTransform grids are not supported in Slice 1",
        ));
    }
    let dx = geotransform[1];
    let dy = geotransform[5];
    if !dx.is_finite() || dx == 0.0 || !dy.is_finite() || dy == 0.0 {
        return Err(CfGridError::new(
            "CF_GRID_INVALID_GEOTRANSFORM",
            "GeoTransform pixel spacing (dx, dy) must be finite and non-zero",
        ));
    }

    // Cross-check pixel-center 1D axes against spacing and outer-corner GeoTransform.
    validate_uniform_axis(&x_centers, dx, x_name)?;
    validate_uniform_axis(&y_centers, dy, y_name)?;
    let expected_gt0 = x_centers[0] - 0.5 * dx;
    let expected_gt3 = y_centers[0] - 0.5 * dy;
    let tol_x = 1e-6 * dx.abs().max(1.0);
    let tol_y = 1e-6 * dy.abs().max(1.0);
    if (expected_gt0 - geotransform[0]).abs() > tol_x
        || (expected_gt3 - geotransform[3]).abs() > tol_y
    {
        return Err(CfGridError::new(
            "CF_GRID_INVALID_GEOTRANSFORM",
            "1D pixel-center axes disagree with crs.GeoTransform outer upper-left corner (half-pixel drift rejected)",
        ));
    }

    // 4. Optional 1D `bperp` (decoded via native _FillValue + scale_factor + add_offset)
    let bperp_m = if root.link_exists("bperp") {
        let bp_ds = open_required_dataset(root, "bperp")?;
        let bp_spec = parse_decode_spec(&bp_ds, "bperp", UnitCategory::Meters)?;
        let shape = bp_ds.shape();
        if shape != [time_days.len()] {
            return Err(CfGridError::new(
                "CF_GRID_INVALID_SHAPE",
                format!(
                    "bperp shape {shape:?} does not match time length ({})",
                    time_days.len()
                ),
            ));
        }
        Some(read_1d_decoded_bounded(&bp_ds, &bp_spec, MAX_TIME_EPOCHS)?)
    } else {
        None
    };

    // 5. Companion 2D inventory — fail closed on shape, grid_mapping, units, dtype, and packing
    let mut companions = Vec::new();
    let mut velocity_var = None;
    let mut present_set = HashSet::new();
    for &name in COMPANION_2D_CANDIDATES {
        if !root.link_exists(name) {
            continue;
        }
        let ds = open_required_dataset(root, name)?;
        let shape = ds.shape();
        if shape != [n_rows, n_cols] {
            return Err(CfGridError::new(
                "CF_GRID_INVALID_SHAPE",
                format!(
                    "companion layer '{name}' shape {shape:?} does not match primary grid [{n_rows}, {n_cols}]"
                ),
            ));
        }
        let gm = read_attr_string(&ds, "grid_mapping")?;
        if gm.as_deref() != Some("crs") {
            return Err(CfGridError::new(
                "CF_GRID_INVALID_METADATA",
                format!("companion layer '{name}' must declare grid_mapping = 'crs'"),
            ));
        }
        let category = companion_unit_category(name);
        let _ = parse_decode_spec(&ds, name, category)?;
        let units = read_attr_string(&ds, "units")?;
        present_set.insert(name);
        companions.push(CfGridCompanionInfo {
            name: name.to_owned(),
            n_rows: shape[0] as i64,
            n_cols: shape[1] as i64,
            grid_mapping: gm,
            units,
        });
    }
    for &vname in VELOCITY_PRIORITY {
        if present_set.contains(vname) {
            velocity_var = Some(vname.to_owned());
            break;
        }
    }

    let layers = CfGridLayersPresent {
        velocity: velocity_var.is_some(),
        velocity_var,
        velocity_std: present_set.contains("vel_std"),
        temp_coh: present_set.contains("temp_coh"),
        valid_mask: present_set.contains("valid_mask"),
        dem_height: present_set.contains("dem_height"),
        bperp: bperp_m.is_some(),
    };

    let axes = CfGridAxisMeta {
        n_time: time_days.len(),
        n_rows,
        n_cols,
        x_centers,
        y_centers,
        dx,
        dy,
        time_days,
        dates_yyyymmdd,
        crs: CfGridCrs {
            is_geographic,
            epsg_code,
            crs_wkt,
            spatial_ref,
            geotransform,
        },
    };
    Ok((axes, companions, layers, bperp_m))
}

fn parse_top_level_epsg_from_wkt(wkt: &str) -> Result<Option<i64>, CfGridError> {
    let trimmed = wkt.trim();
    let Some(open) = trimmed.find('[') else {
        return Ok(None);
    };
    let bytes = trimmed.as_bytes();
    let mut depth = 0usize;
    let mut quote = None;
    let mut close = None;
    let mut i = open;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == q {
                if bytes.get(i + 1) == Some(&q) {
                    i += 2;
                    continue;
                }
                quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b'[' {
            depth += 1;
        } else if b == b']' {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                close = Some(i);
                break;
            }
        }
        i += 1;
    }
    let Some(end) = close else {
        return Err(CfGridError::new(
            "CF_GRID_CRS_CONFLICT",
            "unbalanced brackets in CRS WKT",
        ));
    };
    let inner = &trimmed[open + 1..end];
    let inner_bytes = inner.as_bytes();
    let mut parts = Vec::new();
    let mut start = 0usize;
    depth = 0;
    quote = None;
    i = 0;
    while i < inner_bytes.len() {
        let b = inner_bytes[i];
        if let Some(q) = quote {
            if b == q {
                if inner_bytes.get(i + 1) == Some(&q) {
                    i += 2;
                    continue;
                }
                quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b'[' || b == b'(' {
            depth += 1;
        } else if b == b']' || b == b')' {
            depth = depth.saturating_sub(1);
        } else if b == b',' && depth == 0 {
            parts.push(inner[start..i].trim());
            start = i + 1;
        }
        i += 1;
    }
    parts.push(inner[start..].trim());

    for part in parts.iter().rev() {
        let upper = part.to_ascii_uppercase();
        let after_kw = if let Some(rest) = upper.strip_prefix("AUTHORITY") {
            Some(&part[part.len() - rest.len()..])
        } else {
            upper
                .strip_prefix("ID")
                .map(|rest| &part[part.len() - rest.len()..])
        };
        let Some(rest) = after_kw else { continue };
        let rest_t = rest.trim_start();
        if !rest_t.starts_with('[') || !rest_t.ends_with(']') {
            continue;
        }
        let body = &rest_t[1..rest_t.len() - 1];
        let mut fields = body.split(',');
        let Some(auth) = fields
            .next()
            .map(|s| s.trim().trim_matches('"').trim_matches('\'').trim())
        else {
            continue;
        };
        let Some(code_raw) = fields
            .next()
            .map(|s| s.trim().trim_matches('"').trim_matches('\'').trim())
        else {
            continue;
        };
        if auth.eq_ignore_ascii_case("EPSG") {
            let code = code_raw.parse::<i64>().map_err(|_| {
                CfGridError::new(
                    "CF_GRID_CRS_CONFLICT",
                    format!("invalid top-level EPSG code '{code_raw}' in CRS WKT"),
                )
            })?;
            return Ok(Some(code));
        }
    }
    Ok(None)
}

fn validate_uniform_axis(axis: &[f64], step: f64, name: &str) -> Result<(), CfGridError> {
    for (i, &v) in axis.iter().enumerate() {
        if !v.is_finite() {
            return Err(CfGridError::new(
                "CF_GRID_INVALID_GRID",
                format!("coordinate axis '{name}' has non-finite value at index {i}"),
            ));
        }
        if i > 0 {
            let diff = v - axis[i - 1];
            let tol = AXIS_SPACING_ATOL + AXIS_SPACING_RTOL * step.abs();
            if (diff - step).abs() > tol {
                return Err(CfGridError::new(
                    "CF_GRID_INVALID_GRID",
                    format!("coordinate axis '{name}' is not uniformly spaced at index {i}"),
                ));
            }
        }
    }
    Ok(())
}

fn parse_geotransform(raw: &str) -> Result<[f64; 6], CfGridError> {
    let parts: Vec<&str> = raw.split_whitespace().collect();
    if parts.len() != 6 {
        return Err(CfGridError::new(
            "CF_GRID_INVALID_GEOTRANSFORM",
            format!("GeoTransform must contain 6 numbers, got {}", parts.len()),
        ));
    }
    let mut out = [0.0_f64; 6];
    for (i, p) in parts.iter().enumerate() {
        let v: f64 = p.parse().map_err(|_| {
            CfGridError::new(
                "CF_GRID_INVALID_GEOTRANSFORM",
                format!("invalid GeoTransform number '{p}'"),
            )
        })?;
        if !v.is_finite() {
            return Err(CfGridError::new(
                "CF_GRID_INVALID_GEOTRANSFORM",
                "GeoTransform contains non-finite value",
            ));
        }
        out[i] = v;
    }
    Ok(out)
}

#[derive(Debug, Clone, Copy)]
enum UnitCategory {
    Displacement,
    Velocity,
    Meters,
    Dimensionless,
}

fn companion_unit_category(name: &str) -> UnitCategory {
    match name {
        "vel_sbas" | "vel_ols" | "vel_stack48d" | "vel_stack24d" | "vel_std" => {
            UnitCategory::Velocity
        }
        "cum_disp" | "cum_disp_total" => UnitCategory::Displacement,
        "dem_height" | "dem_err" | "bperp" => UnitCategory::Meters,
        _ => UnitCategory::Dimensionless,
    }
}

fn read_1d_decoded_bounded(
    ds: &Dataset,
    spec: &VarDecodeSpec,
    max_elems: usize,
) -> Result<Vec<f64>, CfGridError> {
    let shape = ds.shape();
    if shape.len() != 1 || shape[0] > max_elems {
        return Err(CfGridError::new(
            "CF_GRID_BUDGET_EXCEEDED",
            format!("1D variable '{}' exceeds shape/budget limits", spec.name),
        ));
    }
    match spec.kind {
        NumericKind::I16 => ds
            .read_1d::<i16>()
            .map(|a| a.iter().map(|&v| decode_i16(v, spec)).collect())
            .map_err(|e| CfGridError::new("CF_GRID_READ_FAILED", format!("read failed: {e}"))),
        NumericKind::I32 => ds
            .read_1d::<i32>()
            .map(|a| a.iter().map(|&v| decode_i32(v, spec)).collect())
            .map_err(|e| CfGridError::new("CF_GRID_READ_FAILED", format!("read failed: {e}"))),
        NumericKind::F32 => ds
            .read_1d::<f32>()
            .map(|a| a.iter().map(|&v| decode_f32(v, spec)).collect())
            .map_err(|e| CfGridError::new("CF_GRID_READ_FAILED", format!("read failed: {e}"))),
        NumericKind::F64 => ds
            .read_1d::<f64>()
            .map(|a| a.iter().map(|&v| decode_f64(v, spec)).collect())
            .map_err(|e| CfGridError::new("CF_GRID_READ_FAILED", format!("read failed: {e}"))),
        NumericKind::U8 => Err(CfGridError::new(
            "CF_GRID_UNSUPPORTED_DTYPE",
            "u8 is only permitted for valid_mask",
        )),
    }
}

fn unit_to_canonical_multiplier(
    units: Option<&str>,
    category: UnitCategory,
    var_name: &str,
) -> Result<f64, CfGridError> {
    let Some(raw) = units.map(str::trim).filter(|s| !s.is_empty()) else {
        return Err(CfGridError::new(
            "CF_GRID_MISSING_UNITS",
            format!("variable '{var_name}' is missing mandatory 'units' attribute"),
        ));
    };
    match category {
        UnitCategory::Displacement => match raw {
            "mm" => Ok(1e-3),
            "m" => Ok(1.0),
            other => Err(CfGridError::new(
                "CF_GRID_UNSUPPORTED_UNITS",
                format!("unsupported displacement units '{other}' on '{var_name}'; expected 'mm' or 'm'"),
            )),
        },
        UnitCategory::Velocity => match raw {
            "mm/yr" | "mm yr-1" => Ok(1e-3),
            "m/yr" | "m yr-1" => Ok(1.0),
            other => Err(CfGridError::new(
                "CF_GRID_UNSUPPORTED_UNITS",
                format!("unsupported velocity units '{other}' on '{var_name}'; expected 'mm/yr', 'mm yr-1', 'm/yr', or 'm yr-1'"),
            )),
        },
        UnitCategory::Meters => match raw {
            "m" => Ok(1.0),
            other => Err(CfGridError::new(
                "CF_GRID_UNSUPPORTED_UNITS",
                format!("unsupported geometry units '{other}' on '{var_name}'; expected 'm'"),
            )),
        },
        UnitCategory::Dimensionless => match raw {
            "1" => Ok(1.0),
            other => Err(CfGridError::new(
                "CF_GRID_UNSUPPORTED_UNITS",
                format!("unsupported dimensionless units '{other}' on '{var_name}'; expected '1'"),
            )),
        },
    }
}

fn parse_decode_spec(
    ds: &Dataset,
    name: &str,
    category: UnitCategory,
) -> Result<VarDecodeSpec, CfGridError> {
    let units = read_attr_string(ds, "units")?;
    let unit_to_canonical = unit_to_canonical_multiplier(units.as_deref(), category, name)?;

    let desc = ds
        .dtype()
        .map_err(|_| {
            CfGridError::new(
                "CF_GRID_UNSUPPORTED_DTYPE",
                format!("bad dtype on '{name}'"),
            )
        })?
        .to_descriptor()
        .map_err(|_| {
            CfGridError::new(
                "CF_GRID_UNSUPPORTED_DTYPE",
                format!("unsupported dtype descriptor on '{name}'"),
            )
        })?;
    let kind = match desc {
        TypeDescriptor::Integer(IntSize::U2) => NumericKind::I16,
        TypeDescriptor::Integer(IntSize::U4) => NumericKind::I32,
        TypeDescriptor::Float(FloatSize::U4) => NumericKind::F32,
        TypeDescriptor::Float(FloatSize::U8) if name == "bperp" => NumericKind::F64,
        TypeDescriptor::Unsigned(IntSize::U1) if name == "valid_mask" => NumericKind::U8,
        other => {
            return Err(CfGridError::new(
                "CF_GRID_UNSUPPORTED_DTYPE",
                format!("unsupported element dtype {other:?} on '{name}'"),
            ));
        }
    };
    let dtype_size = ds
        .dtype()
        .map_err(|_| {
            CfGridError::new(
                "CF_GRID_UNSUPPORTED_DTYPE",
                format!("bad dtype on '{name}'"),
            )
        })?
        .size();
    let chunk_dims = ds.chunk();

    let fill = read_native_fill_value(ds, kind)?;
    let scale_factor = match read_attr_f64(ds, "scale_factor")? {
        Some(sf) if sf.is_finite() && sf != 0.0 => sf,
        Some(sf) => {
            return Err(CfGridError::new(
                "CF_GRID_INVALID_SCALE",
                format!("invalid scale_factor ({sf}) on '{name}'; must be finite and non-zero"),
            ));
        }
        None => 1.0,
    };
    let add_offset = match read_attr_f64(ds, "add_offset")? {
        Some(ao) if ao.is_finite() => ao,
        Some(ao) => {
            return Err(CfGridError::new(
                "CF_GRID_INVALID_SCALE",
                format!("invalid add_offset ({ao}) on '{name}'; must be finite"),
            ));
        }
        None => 0.0,
    };

    if name == "valid_mask" {
        if kind != NumericKind::U8 {
            return Err(CfGridError::new(
                "CF_GRID_INVALID_MASK",
                "valid_mask must have dtype uint8",
            ));
        }
        if !matches!(fill, FillValue::U8(255)) {
            return Err(CfGridError::new(
                "CF_GRID_INVALID_MASK",
                "valid_mask must declare _FillValue = 255",
            ));
        }
        if scale_factor != 1.0 || add_offset != 0.0 {
            return Err(CfGridError::new(
                "CF_GRID_INVALID_MASK",
                "valid_mask must not declare non-identity scale_factor or non-zero add_offset",
            ));
        }
    }

    Ok(VarDecodeSpec {
        name: name.to_owned(),
        kind,
        fill,
        scale_factor,
        add_offset,
        unit_to_canonical,
        chunk_dims,
        dtype_size,
    })
}

fn read_native_fill_value(ds: &Dataset, kind: NumericKind) -> Result<FillValue, CfGridError> {
    if !attr_exists(ds, "_FillValue") {
        return Ok(FillValue::None);
    }
    let attr = ds
        .attr("_FillValue")
        .map_err(|_| CfGridError::new("CF_GRID_OPEN_FAILED", "cannot open _FillValue attribute"))?;
    match kind {
        NumericKind::I16 => read_attr_scalar_or_len1::<i16>(&attr, "_FillValue")
            .map(FillValue::I16)
            .map_err(|_| CfGridError::new("CF_GRID_INVALID_METADATA", "invalid i16 _FillValue")),
        NumericKind::I32 => read_attr_scalar_or_len1::<i32>(&attr, "_FillValue")
            .map(FillValue::I32)
            .map_err(|_| CfGridError::new("CF_GRID_INVALID_METADATA", "invalid i32 _FillValue")),
        NumericKind::F32 => read_attr_scalar_or_len1::<f32>(&attr, "_FillValue")
            .map(FillValue::F32)
            .map_err(|_| CfGridError::new("CF_GRID_INVALID_METADATA", "invalid f32 _FillValue")),
        NumericKind::F64 => read_attr_scalar_or_len1::<f64>(&attr, "_FillValue")
            .map(FillValue::F64)
            .map_err(|_| CfGridError::new("CF_GRID_INVALID_METADATA", "invalid f64 _FillValue")),
        NumericKind::U8 => read_attr_scalar_or_len1::<u8>(&attr, "_FillValue")
            .map(FillValue::U8)
            .map_err(|_| CfGridError::new("CF_GRID_INVALID_METADATA", "invalid u8 _FillValue")),
    }
}

/// Checks native `_FillValue` BEFORE widening/scaling, never treating `0`/`0.0`
/// as NoData unless `_FillValue` explicitly equals `0`.
#[inline]
fn decode_i16(raw: i16, spec: &VarDecodeSpec) -> f64 {
    if matches!(spec.fill, FillValue::I16(fv) if raw == fv) {
        return f64::NAN;
    }
    let v = (f64::from(raw)) * spec.scale_factor + spec.add_offset;
    let out = v * spec.unit_to_canonical;
    if out.is_finite() {
        normalize_zero(out)
    } else {
        f64::NAN
    }
}

#[inline]
fn decode_i32(raw: i32, spec: &VarDecodeSpec) -> f64 {
    if matches!(spec.fill, FillValue::I32(fv) if raw == fv) {
        return f64::NAN;
    }
    let v = (f64::from(raw)) * spec.scale_factor + spec.add_offset;
    let out = v * spec.unit_to_canonical;
    if out.is_finite() {
        normalize_zero(out)
    } else {
        f64::NAN
    }
}

#[inline]
fn decode_f32(raw: f32, spec: &VarDecodeSpec) -> f64 {
    if !raw.is_finite() {
        return f64::NAN;
    }
    if matches!(spec.fill, FillValue::F32(fv) if fv.is_finite() && raw == fv) {
        return f64::NAN;
    }
    let v = (f64::from(raw)) * spec.scale_factor + spec.add_offset;
    let out = v * spec.unit_to_canonical;
    if out.is_finite() {
        normalize_zero(out)
    } else {
        f64::NAN
    }
}

#[inline]
fn decode_f64(raw: f64, spec: &VarDecodeSpec) -> f64 {
    if !raw.is_finite() {
        return f64::NAN;
    }
    if matches!(spec.fill, FillValue::F64(fv) if fv.is_finite() && raw == fv) {
        return f64::NAN;
    }
    let v = raw * spec.scale_factor + spec.add_offset;
    let out = v * spec.unit_to_canonical;
    if out.is_finite() {
        normalize_zero(out)
    } else {
        f64::NAN
    }
}

fn read_1d_f64_bounded(
    ds: &Dataset,
    name: &str,
    max_elems: usize,
) -> Result<Vec<f64>, CfGridError> {
    let shape = ds.shape();
    if shape.len() != 1 {
        return Err(CfGridError::new(
            "CF_GRID_INVALID_SHAPE",
            format!("coordinate/1D variable '{name}' must be 1D, got {shape:?}"),
        ));
    }
    let len = shape[0];
    if len > max_elems {
        return Err(CfGridError::new(
            "CF_GRID_BUDGET_EXCEEDED",
            format!("1D variable '{name}' length ({len}) exceeds budget ({max_elems})"),
        ));
    }
    let desc = ds
        .dtype()
        .map_err(|_| {
            CfGridError::new(
                "CF_GRID_UNSUPPORTED_DTYPE",
                format!("bad dtype on '{name}'"),
            )
        })?
        .to_descriptor()
        .map_err(|_| {
            CfGridError::new(
                "CF_GRID_UNSUPPORTED_DTYPE",
                format!("bad descriptor on '{name}'"),
            )
        })?;
    match desc {
        TypeDescriptor::Float(FloatSize::U8) => {
            ds.read_1d::<f64>().map(|a| a.to_vec()).map_err(|e| {
                CfGridError::new("CF_GRID_READ_FAILED", format!("read '{name}' failed: {e}"))
            })
        }
        TypeDescriptor::Float(FloatSize::U4) => ds
            .read_1d::<f32>()
            .map(|a| a.iter().map(|&v| f64::from(v)).collect())
            .map_err(|e| {
                CfGridError::new("CF_GRID_READ_FAILED", format!("read '{name}' failed: {e}"))
            }),
        _ => Err(CfGridError::new(
            "CF_GRID_UNSUPPORTED_DTYPE",
            format!("1D variable '{name}' must be float32 or float64"),
        )),
    }
}

fn read_pixel_column_3d(
    ds: &Dataset,
    spec: &VarDecodeSpec,
    n_time: usize,
    row: usize,
    col: usize,
) -> Result<Vec<f64>, CfGridError> {
    if n_time > MAX_TIME_EPOCHS {
        return Err(CfGridError::new(
            "CF_GRID_BUDGET_EXCEEDED",
            "time axis exceeds per-pixel read budget",
        ));
    }
    match spec.kind {
        NumericKind::I16 => ds
            .read_slice_1d::<i16, _>(s![0..n_time, row, col])
            .map(|a| a.iter().map(|&v| decode_i16(v, spec)).collect())
            .map_err(|e| {
                CfGridError::new("CF_GRID_READ_FAILED", format!("slice read failed: {e}"))
            }),
        NumericKind::I32 => ds
            .read_slice_1d::<i32, _>(s![0..n_time, row, col])
            .map(|a| a.iter().map(|&v| decode_i32(v, spec)).collect())
            .map_err(|e| {
                CfGridError::new("CF_GRID_READ_FAILED", format!("slice read failed: {e}"))
            }),
        NumericKind::F32 => ds
            .read_slice_1d::<f32, _>(s![0..n_time, row, col])
            .map(|a| a.iter().map(|&v| decode_f32(v, spec)).collect())
            .map_err(|e| {
                CfGridError::new("CF_GRID_READ_FAILED", format!("slice read failed: {e}"))
            }),
        NumericKind::F64 | NumericKind::U8 => Err(CfGridError::new(
            "CF_GRID_UNSUPPORTED_DTYPE",
            "f64/u8 are not permitted for 3D cum_disp",
        )),
    }
}

fn read_scalar_at_3d(
    ds: &Dataset,
    spec: &VarDecodeSpec,
    t: usize,
    row: usize,
    col: usize,
) -> Result<f64, CfGridError> {
    match spec.kind {
        NumericKind::I16 => ds
            .read_slice_1d::<i16, _>(s![t..=t, row, col])
            .map(|a| a.first().copied().map_or(f64::NAN, |v| decode_i16(v, spec)))
            .map_err(|e| {
                CfGridError::new("CF_GRID_READ_FAILED", format!("scalar read failed: {e}"))
            }),
        NumericKind::I32 => ds
            .read_slice_1d::<i32, _>(s![t..=t, row, col])
            .map(|a| a.first().copied().map_or(f64::NAN, |v| decode_i32(v, spec)))
            .map_err(|e| {
                CfGridError::new("CF_GRID_READ_FAILED", format!("scalar read failed: {e}"))
            }),
        NumericKind::F32 => ds
            .read_slice_1d::<f32, _>(s![t..=t, row, col])
            .map(|a| a.first().copied().map_or(f64::NAN, |v| decode_f32(v, spec)))
            .map_err(|e| {
                CfGridError::new("CF_GRID_READ_FAILED", format!("scalar read failed: {e}"))
            }),
        NumericKind::F64 | NumericKind::U8 => Err(CfGridError::new(
            "CF_GRID_UNSUPPORTED_DTYPE",
            "f64/u8 are not permitted for 3D cum_disp",
        )),
    }
}

fn read_scalar_at_2d(
    ds: &Dataset,
    spec: &VarDecodeSpec,
    row: usize,
    col: usize,
) -> Result<f64, CfGridError> {
    match spec.kind {
        NumericKind::I16 => ds
            .read_slice_1d::<i16, _>(s![row, col..=col])
            .map(|a| a.first().copied().map_or(f64::NAN, |v| decode_i16(v, spec)))
            .map_err(|e| {
                CfGridError::new("CF_GRID_READ_FAILED", format!("2D scalar read failed: {e}"))
            }),
        NumericKind::I32 => ds
            .read_slice_1d::<i32, _>(s![row, col..=col])
            .map(|a| a.first().copied().map_or(f64::NAN, |v| decode_i32(v, spec)))
            .map_err(|e| {
                CfGridError::new("CF_GRID_READ_FAILED", format!("2D scalar read failed: {e}"))
            }),
        NumericKind::F32 => ds
            .read_slice_1d::<f32, _>(s![row, col..=col])
            .map(|a| a.first().copied().map_or(f64::NAN, |v| decode_f32(v, spec)))
            .map_err(|e| {
                CfGridError::new("CF_GRID_READ_FAILED", format!("2D scalar read failed: {e}"))
            }),
        NumericKind::F64 | NumericKind::U8 => Err(CfGridError::new(
            "CF_GRID_UNSUPPORTED_DTYPE",
            "f64/u8 are not permitted for 2D raster layers",
        )),
    }
}

fn read_scalar_at_2d_raw_mask(
    ds: &Dataset,
    spec: &VarDecodeSpec,
    row: usize,
    col: usize,
) -> Result<bool, CfGridError> {
    let raw = ds
        .read_slice_1d::<u8, _>(s![row, col..=col])
        .map_err(|e| CfGridError::new("CF_GRID_READ_FAILED", format!("mask read failed: {e}")))?;
    let Some(&val) = raw.first() else {
        return Ok(false);
    };
    if matches!(spec.fill, FillValue::U8(fv) if val == fv) {
        return Ok(false);
    }
    match val {
        0 => Ok(false),
        1 => Ok(true),
        other => Err(CfGridError::new(
            "CF_GRID_INVALID_MASK",
            format!("valid_mask value {other} outside allowed domain {{0, 1, 255}}"),
        )),
    }
}

fn read_strip_2d(
    ds: &Dataset,
    spec: &VarDecodeSpec,
    r0: usize,
    r1: usize,
    n_cols: usize,
) -> Result<Vec<f64>, CfGridError> {
    let rows = r1.saturating_sub(r0);
    let cells = rows
        .checked_mul(n_cols)
        .filter(|&c| c <= MAX_WINDOW_CELLS)
        .ok_or_else(|| CfGridError::new("CF_GRID_BUDGET_EXCEEDED", "2D strip exceeds budget"))?;
    let _ = cells;
    match spec.kind {
        NumericKind::I16 => ds
            .read_slice_2d::<i16, _>(s![r0..r1, 0..n_cols])
            .map(|a| a.iter().map(|&v| decode_i16(v, spec)).collect())
            .map_err(|e| {
                CfGridError::new("CF_GRID_READ_FAILED", format!("strip read failed: {e}"))
            }),
        NumericKind::I32 => ds
            .read_slice_2d::<i32, _>(s![r0..r1, 0..n_cols])
            .map(|a| a.iter().map(|&v| decode_i32(v, spec)).collect())
            .map_err(|e| {
                CfGridError::new("CF_GRID_READ_FAILED", format!("strip read failed: {e}"))
            }),
        NumericKind::F32 => ds
            .read_slice_2d::<f32, _>(s![r0..r1, 0..n_cols])
            .map(|a| a.iter().map(|&v| decode_f32(v, spec)).collect())
            .map_err(|e| {
                CfGridError::new("CF_GRID_READ_FAILED", format!("strip read failed: {e}"))
            }),
        NumericKind::F64 | NumericKind::U8 => Err(CfGridError::new(
            "CF_GRID_UNSUPPORTED_DTYPE",
            "f64/u8 are not permitted for 2D raster strips",
        )),
    }
}

fn read_strip_2d_mask(
    ds: &Dataset,
    spec: &VarDecodeSpec,
    r0: usize,
    r1: usize,
    n_cols: usize,
) -> Result<Vec<bool>, CfGridError> {
    let arr = ds
        .read_slice_2d::<u8, _>(s![r0..r1, 0..n_cols])
        .map_err(|e| CfGridError::new("CF_GRID_READ_FAILED", format!("mask strip failed: {e}")))?;
    let mut out = Vec::with_capacity(arr.len());
    for &v in arr.iter() {
        if matches!(spec.fill, FillValue::U8(fv) if v == fv) || v == 0 {
            out.push(false);
        } else if v == 1 {
            out.push(true);
        } else {
            return Err(CfGridError::new(
                "CF_GRID_INVALID_MASK",
                format!("valid_mask value {v} outside allowed domain {{0, 1, 255}}"),
            ));
        }
    }
    Ok(out)
}

fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

fn days_in_month(year: i32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 0,
    }
}

/// Howard Hinnant civil-from-days conversion from Unix epoch day (`1970-01-01 == 0`)
/// to strict Gregorian `YYYYMMDD`.
pub fn epoch_days_to_yyyymmdd(epoch_day: i64) -> Result<String, CfGridError> {
    let z = epoch_day
        .checked_add(719_468)
        .ok_or_else(|| CfGridError::new("CF_GRID_INVALID_TIME_AXIS", "epoch day overflow"))?;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    if !(1900..=2100).contains(&year) {
        return Err(CfGridError::new(
            "CF_GRID_INVALID_TIME_AXIS",
            format!("decoded year {year} is outside supported range 1900..=2100"),
        ));
    }
    Ok(format!("{year:04}{m:02}{d:02}"))
}

fn normalize_iso_or_compact_date(raw: &str) -> Result<String, CfGridError> {
    let s = raw.trim();
    let compact = if s.len() == 10 && s.as_bytes()[4] == b'-' && s.as_bytes()[7] == b'-' {
        format!("{}{}{}", &s[0..4], &s[5..7], &s[8..10])
    } else if s.len() == 8 {
        s.to_owned()
    } else {
        return Err(CfGridError::new(
            "CF_GRID_INVALID_METADATA",
            format!("reference_date '{raw}' must be YYYY-MM-DD or YYYYMMDD"),
        ));
    };
    if !compact.bytes().all(|b| b.is_ascii_digit()) {
        return Err(CfGridError::new(
            "CF_GRID_INVALID_METADATA",
            format!("reference_date '{raw}' contains non-digit characters"),
        ));
    }
    let year: i32 = compact[0..4]
        .parse()
        .map_err(|_| CfGridError::new("CF_GRID_INVALID_METADATA", "invalid reference_date year"))?;
    let month: u32 = compact[4..6].parse().map_err(|_| {
        CfGridError::new("CF_GRID_INVALID_METADATA", "invalid reference_date month")
    })?;
    let day: u32 = compact[6..8]
        .parse()
        .map_err(|_| CfGridError::new("CF_GRID_INVALID_METADATA", "invalid reference_date day"))?;
    if !(1900..=2100).contains(&year)
        || !(1..=12).contains(&month)
        || day == 0
        || day > days_in_month(year, month)
    {
        return Err(CfGridError::new(
            "CF_GRID_INVALID_METADATA",
            format!("reference_date '{raw}' is not a valid Gregorian calendar date"),
        ));
    }
    Ok(compact)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    use hdf5::types::VarLenUnicode;
    use ndarray::{Array1, Array2, Array3};

    fn fixture_path(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join("insarcube")
            .join(name)
    }

    fn write_varlen_attr(loc: &hdf5::Location, key: &str, value: &str) {
        let s: VarLenUnicode = value.parse().unwrap();
        loc.new_attr::<VarLenUnicode>()
            .create(key)
            .unwrap()
            .write_scalar(&s)
            .unwrap();
    }

    fn write_minimal_valid_cube(path: &Path, cum_units: &str, scale_factor: f64, add_offset: f64) {
        let file = File::create(path).unwrap();
        write_varlen_attr(&file, "Conventions", "CF-1.8");
        write_varlen_attr(&file, "schema_version", "insarcube-cf18-1.0");
        write_varlen_attr(&file, "los_sign", "positive_toward_satellite");
        file.new_attr::<f64>()
            .create("wavelength_m")
            .unwrap()
            .write_scalar(&0.055_465_76_f64)
            .unwrap();
        write_varlen_attr(&file, "orbit_direction", "ascending");
        write_varlen_attr(&file, "look_direction", "right");
        write_varlen_attr(&file, "reference_date", "2024-01-01");
        write_varlen_attr(&file, "reference_method", "single_pixel");
        file.new_attr::<i64>()
            .create("reference_row")
            .unwrap()
            .write_scalar(&0_i64)
            .unwrap();
        file.new_attr::<i64>()
            .create("reference_col")
            .unwrap()
            .write_scalar(&0_i64)
            .unwrap();

        let t = file
            .new_dataset_builder()
            .with_data(&Array1::from_vec(vec![19723.0_f64, 19735.0_f64]))
            .create("time")
            .unwrap();
        write_varlen_attr(&t, "units", CF_GRID_TIME_UNITS);
        write_varlen_attr(&t, "calendar", "standard");

        file.new_dataset_builder()
            .with_data(&Array1::from_vec(vec![31.0_f64, 30.999_f64]))
            .create("lat")
            .unwrap();
        file.new_dataset_builder()
            .with_data(&Array1::from_vec(vec![109.0_f64, 109.001_f64]))
            .create("lon")
            .unwrap();

        let crs = file.new_dataset::<i32>().shape(()).create("crs").unwrap();
        crs.write_scalar(&0_i32).unwrap();
        crs.new_attr::<i32>()
            .create("epsg_code")
            .unwrap()
            .write_scalar(&4326_i32)
            .unwrap();
        write_varlen_attr(&crs, "grid_mapping_name", "latitude_longitude");
        write_varlen_attr(
            &crs,
            "crs_wkt",
            "GEOGCS[\"WGS 84\",DATUM[\"WGS_1984\",SPHEROID[\"WGS 84\",6378137,298.257223563]],PRIMEM[\"Greenwich\",0],UNIT[\"degree\",0.0174532925199433]]",
        );
        write_varlen_attr(
            &crs,
            "spatial_ref",
            "GEOGCS[\"WGS 84\",DATUM[\"WGS_1984\",SPHEROID[\"WGS 84\",6378137,298.257223563]],PRIMEM[\"Greenwich\",0],UNIT[\"degree\",0.0174532925199433]]",
        );
        write_varlen_attr(&crs, "GeoTransform", "108.9995 0.001 0 31.0005 0 -0.001");

        let data =
            Array3::from_shape_vec((2, 2, 2), vec![0_i16, -32768, 100, -50, 0, 200, -32768, 10])
                .unwrap();
        let cum = file
            .new_dataset_builder()
            .with_data(&data)
            .create("cum_disp")
            .unwrap();
        if !cum_units.is_empty() {
            write_varlen_attr(&cum, "units", cum_units);
        }
        write_varlen_attr(&cum, "grid_mapping", "crs");
        cum.new_attr::<i16>()
            .create("_FillValue")
            .unwrap()
            .write_scalar(&-32768_i16)
            .unwrap();
        cum.new_attr::<f64>()
            .create("scale_factor")
            .unwrap()
            .write_scalar(&scale_factor)
            .unwrap();
        cum.new_attr::<f64>()
            .create("add_offset")
            .unwrap()
            .write_scalar(&add_offset)
            .unwrap();
    }

    #[test]
    fn golden_wgs84_i16_opens_with_exact_registration_and_decoding() {
        let _guard = crate::hdf5_plugin_isolation::HDF5_TEST_LOCK.lock().unwrap();
        crate::establish_hdf5_plugin_isolation().unwrap();

        let path = fixture_path("golden_wgs84_i16.nc");
        let cube = open_cf_grid(&path).expect("golden WGS84 cube must open");
        let meta = cube.metadata();
        assert_eq!(meta.axes.n_time, 6);
        assert_eq!(meta.axes.n_rows, 8);
        assert_eq!(meta.axes.n_cols, 10);
        assert!(meta.axes.crs.is_geographic);
        assert_eq!(meta.axes.crs.epsg_code, Some(4326));
        assert_eq!(
            meta.axes.crs.geotransform,
            [108.9995, 0.001, 0.0, 31.0005, 0.0, -0.001]
        );
        assert_eq!(meta.root.orbit_direction, "ASCENDING");
        assert_eq!(meta.root.look_direction, "RIGHT");
        assert_eq!(meta.root.reference_date_yyyymmdd, "20240101");
        assert_eq!(
            meta.axes.dates_yyyymmdd,
            vec!["20240101", "20240113", "20240125", "20240206", "20240218", "20240301"]
        );
        assert_eq!(meta.layers.velocity_var.as_deref(), Some("vel_sbas"));
        assert!(meta.layers.temp_coh && meta.layers.valid_mask && meta.layers.dem_height);
        eprintln!(
            "[cf_grid_reader] macOS/OS open_report wgs84 = {:?}",
            cube.open_report()
        );

        // Reference pixel (2, 3): exact 0.0 m across all epochs, never NaN.
        let ref_series = cube.read_point_series(2, 3).unwrap();
        assert!(ref_series.valid);
        assert!(ref_series
            .values_m
            .iter()
            .all(|&v| v == 0.0 && v.is_sign_positive()));
        assert_eq!(ref_series.ref_ts_value_m, Some(0.0));
        assert_eq!(ref_series.ref_row, Some(2));
        assert_eq!(ref_series.ref_col, Some(3));

        // Masked pixel (0, 0): valid_mask == 0 and NaN fill.
        let masked = cube.read_point_series(0, 0).unwrap();
        assert!(!masked.valid);
        assert!(masked.masked);

        // Regular pixel (0, 5): vel_sbas = -25 + 4.5*5 = -2.5 mm/yr -> -0.0025 m/yr
        let p = cube.read_point_series(0, 5).unwrap();
        assert!(p.valid);
        assert!((p.velocity_m_yr.unwrap() - (-0.0025)).abs() < 1e-6);

        let summ = cube.read_summary().unwrap();
        assert!(summ.ref_valid);
        assert_eq!(summ.velocity_stats_mm_yr.valid_pixels, 79);
        assert_eq!(summ.velocity_stats_mm_yr.total_pixels, 80);
        assert_eq!(summ.velocity_stats_mm_yr.percentile_method, "exact");
    }

    #[test]
    fn golden_utm_i32_decodes_extreme_displacement_and_missing_companions() {
        let _guard = crate::hdf5_plugin_isolation::HDF5_TEST_LOCK.lock().unwrap();
        crate::establish_hdf5_plugin_isolation().unwrap();

        let path = fixture_path("golden_utm_i32.nc");
        let cube = open_cf_grid(&path).expect("golden UTM int32 cube must open");
        let meta = cube.metadata();
        assert!(!meta.axes.crs.is_geographic);
        assert_eq!(meta.axes.crs.epsg_code, Some(32648));
        assert_eq!(
            meta.axes.crs.geotransform,
            [500000.0, 30.0, 0.0, 3450000.0, 0.0, -30.0]
        );
        assert_eq!(meta.layers.velocity_var.as_deref(), Some("vel_ols"));
        assert!(!meta.layers.temp_coh);
        assert!(!meta.layers.valid_mask);
        assert!(!meta.layers.velocity_std);
        assert_eq!(meta.root.reference_row, Some(1));
        assert_eq!(meta.root.reference_col, Some(1));

        // Extreme -12,000 mm (-12.0 m) and +12,000 mm (+12.0 m) without clipping/overflow.
        let sub = cube.read_point_series(2, 3).unwrap();
        assert!(sub.valid);
        assert!((*sub.values_m.last().unwrap() - (-12.0)).abs() < 1e-6);
        assert!((sub.velocity_m_yr.unwrap() - (-12.0)).abs() < 1e-6);

        let upl = cube.read_point_series(4, 5).unwrap();
        assert!(upl.valid);
        assert!((*upl.values_m.last().unwrap() - 12.0).abs() < 1e-6);

        // Exact outer boundary accepted, strictly outside rejected (no clamp).
        let (xmin, ymin, xmax, ymax) = meta.axes.outer_bounds();
        assert_eq!(meta.axes.native_xy_to_row_col(xmin, ymax), Some((0, 0)));
        assert_eq!(meta.axes.native_xy_to_row_col(xmax, ymin), Some((5, 7)));
        assert_eq!(meta.axes.native_xy_to_row_col(xmax + 0.01, ymax), None);
        assert_eq!(meta.axes.native_xy_to_row_col(xmin - 0.01, ymax), None);
    }

    #[test]
    fn unit_conversion_and_scale_guards_fail_closed() {
        let _guard = crate::hdf5_plugin_isolation::HDF5_TEST_LOCK.lock().unwrap();
        crate::establish_hdf5_plugin_isolation().unwrap();
        let tmp = tempfile::tempdir().unwrap();

        // Missing units -> fail closed.
        let p_missing = tmp.path().join("missing_units.nc");
        write_minimal_valid_cube(&p_missing, "", 0.1, 0.0);
        assert_eq!(
            open_cf_grid(&p_missing).err().unwrap().code,
            "CF_GRID_MISSING_UNITS"
        );

        // Unsupported units -> fail closed.
        let p_cm = tmp.path().join("cm_units.nc");
        write_minimal_valid_cube(&p_cm, "cm", 0.1, 0.0);
        assert_eq!(
            open_cf_grid(&p_cm).err().unwrap().code,
            "CF_GRID_UNSUPPORTED_UNITS"
        );

        // Zero scale_factor -> fail closed.
        let p_zero_sf = tmp.path().join("zero_sf.nc");
        write_minimal_valid_cube(&p_zero_sf, "mm", 0.0, 0.0);
        assert_eq!(
            open_cf_grid(&p_zero_sf).err().unwrap().code,
            "CF_GRID_INVALID_SCALE"
        );

        // NaN add_offset -> fail closed.
        let p_nan_ao = tmp.path().join("nan_ao.nc");
        write_minimal_valid_cube(&p_nan_ao, "mm", 0.1, f64::NAN);
        assert_eq!(
            open_cf_grid(&p_nan_ao).err().unwrap().code,
            "CF_GRID_INVALID_SCALE"
        );

        // Valid meter units -> scale factor * 1.0 (no extra 1e-3!).
        let p_m = tmp.path().join("meter_units.nc");
        write_minimal_valid_cube(&p_m, "m", 0.001, 0.0);
        let cube_m = open_cf_grid(&p_m).unwrap();
        let s = cube_m.read_point_series(0, 0).unwrap();
        assert!(s.valid);
        assert!((s.values_m[0] - 0.0).abs() < 1e-12);
        let s2 = cube_m.read_point_series(1, 1).unwrap();
        assert!((s2.values_m[0] - (-0.05)).abs() < 1e-12);
        assert!((s2.values_m[1] - 0.01).abs() < 1e-12);
    }

    #[test]
    fn rejects_soft_link_external_link_vds_external_storage_and_forbidden_filters() {
        let _guard = crate::hdf5_plugin_isolation::HDF5_TEST_LOCK.lock().unwrap();
        crate::establish_hdf5_plugin_isolation().unwrap();
        let tmp = tempfile::tempdir().unwrap();

        // 1. Soft link inside cube
        let p_soft = tmp.path().join("soft.nc");
        write_minimal_valid_cube(&p_soft, "mm", 0.1, 0.0);
        {
            let f = File::open_rw(&p_soft).unwrap();
            let target = CString::new("/cum_disp").unwrap();
            let name = CString::new("alias_disp").unwrap();
            unsafe {
                assert!(
                    hdf5_sys::h5l::H5Lcreate_soft(
                        target.as_ptr(),
                        f.id(),
                        name.as_ptr(),
                        H5P_DEFAULT,
                        H5P_DEFAULT
                    ) >= 0
                );
            }
        }
        assert_eq!(
            open_cf_grid(&p_soft).err().unwrap().code,
            "CF_GRID_FORBIDDEN_LINK"
        );

        // 2. External link inside cube
        let p_ext_link = tmp.path().join("ext_link.nc");
        write_minimal_valid_cube(&p_ext_link, "mm", 0.1, 0.0);
        {
            let f = File::open_rw(&p_ext_link).unwrap();
            let ext_file = CString::new("evil.h5").unwrap();
            let ext_obj = CString::new("/secret").unwrap();
            let name = CString::new("ext_ref").unwrap();
            unsafe {
                assert!(
                    hdf5_sys::h5l::H5Lcreate_external(
                        ext_file.as_ptr(),
                        ext_obj.as_ptr(),
                        f.id(),
                        name.as_ptr(),
                        H5P_DEFAULT,
                        H5P_DEFAULT
                    ) >= 0
                );
            }
        }
        assert_eq!(
            open_cf_grid(&p_ext_link).err().unwrap().code,
            "CF_GRID_FORBIDDEN_LINK"
        );

        // 3. External raw storage dataset
        let p_ext_store = tmp.path().join("ext_store.nc");
        write_minimal_valid_cube(&p_ext_store, "mm", 0.1, 0.0);
        {
            let f = File::open_rw(&p_ext_store).unwrap();
            let raw_name = CString::new("ext.bin").unwrap();
            let dcpl = hdf5_sys::h5p::H5P_CLS_DATASET_CREATE;
            let plist = unsafe { hdf5_sys::h5p::H5Pcreate(*dcpl) };
            let dims = [4_u64];
            let space = unsafe { hdf5_sys::h5s::H5Screate_simple(1, dims.as_ptr(), ptr::null()) };
            unsafe {
                assert!(hdf5_sys::h5p::H5Pset_external(plist, raw_name.as_ptr(), 0, 16) >= 0);
                let ds_name = CString::new("ext_ds").unwrap();
                let ds = hdf5_sys::h5d::H5Dcreate2(
                    f.id(),
                    ds_name.as_ptr(),
                    *hdf5_sys::h5t::H5T_NATIVE_FLOAT,
                    space,
                    H5P_DEFAULT,
                    plist,
                    H5P_DEFAULT,
                );
                assert!(ds >= 0);
                hdf5_sys::h5d::H5Dclose(ds);
                hdf5_sys::h5s::H5Sclose(space);
                hdf5_sys::h5p::H5Pclose(plist);
            }
        }
        assert_eq!(
            open_cf_grid(&p_ext_store).err().unwrap().code,
            "CF_GRID_EXTERNAL_STORAGE"
        );

        // 4. Virtual dataset (VDS)
        let p_vds = tmp.path().join("vds.nc");
        write_minimal_valid_cube(&p_vds, "mm", 0.1, 0.0);
        {
            let f = File::open_rw(&p_vds).unwrap();
            let dims = [2_u64];
            unsafe {
                let dcpl = hdf5_sys::h5p::H5Pcreate(*hdf5_sys::h5p::H5P_CLS_DATASET_CREATE);
                let vspace = hdf5_sys::h5s::H5Screate_simple(1, dims.as_ptr(), ptr::null());
                let sspace = hdf5_sys::h5s::H5Screate_simple(1, dims.as_ptr(), ptr::null());
                let src_file = CString::new("src.h5").unwrap();
                let src_dset = CString::new("/x").unwrap();
                assert!(
                    hdf5_sys::h5p::H5Pset_virtual(
                        dcpl,
                        vspace,
                        src_file.as_ptr(),
                        src_dset.as_ptr(),
                        sspace
                    ) >= 0
                );
                let vname = CString::new("virt_ds").unwrap();
                let ds = hdf5_sys::h5d::H5Dcreate2(
                    f.id(),
                    vname.as_ptr(),
                    *hdf5_sys::h5t::H5T_NATIVE_FLOAT,
                    vspace,
                    H5P_DEFAULT,
                    dcpl,
                    H5P_DEFAULT,
                );
                assert!(ds >= 0);
                hdf5_sys::h5d::H5Dclose(ds);
                hdf5_sys::h5s::H5Sclose(sspace);
                hdf5_sys::h5s::H5Sclose(vspace);
                hdf5_sys::h5p::H5Pclose(dcpl);
            }
        }
        assert_eq!(
            open_cf_grid(&p_vds).err().unwrap().code,
            "CF_GRID_VIRTUAL_DATASET"
        );

        // 5. Forbidden NBit/user filter pipeline
        let p_filter = tmp.path().join("bad_filter.nc");
        write_minimal_valid_cube(&p_filter, "mm", 0.1, 0.0);
        {
            let f = File::open_rw(&p_filter).unwrap();
            let arr = Array2::from_elem((2, 2), 1.0_f32);
            f.new_dataset_builder()
                .with_data(&arr)
                .chunk((2, 2))
                .nbit()
                .create("nbit_ds")
                .unwrap();
        }
        assert_eq!(
            open_cf_grid(&p_filter).err().unwrap().code,
            "CF_GRID_FORBIDDEN_FILTER"
        );

        // 6. Rotated GeoTransform rejected
        let p_rot = tmp.path().join("rotated.nc");
        write_minimal_valid_cube(&p_rot, "mm", 0.1, 0.0);
        {
            let f = File::open_rw(&p_rot).unwrap();
            let crs = f.dataset("crs").unwrap();
            crs.delete_attr("GeoTransform").unwrap();
            write_varlen_attr(
                &crs,
                "GeoTransform",
                "108.9995 0.001 0.0001 31.0005 0 -0.001",
            );
        }
        assert_eq!(
            open_cf_grid(&p_rot).err().unwrap().code,
            "CF_GRID_INVALID_GEOTRANSFORM"
        );

        // 7. Truncated/non-HDF5 magic rejected
        let p_trunc = tmp.path().join("bad_magic.nc");
        std::fs::write(&p_trunc, b"NOTHDF5!").unwrap();
        assert_eq!(
            open_cf_grid(&p_trunc).err().unwrap().code,
            "CF_GRID_INVALID_SIGNATURE"
        );

        // 8. Half-pixel drift between 1D pixel centers and GeoTransform rejected
        let p_drift = tmp.path().join("drift.nc");
        write_minimal_valid_cube(&p_drift, "mm", 0.1, 0.0);
        {
            let f = File::open_rw(&p_drift).unwrap();
            let crs = f.dataset("crs").unwrap();
            crs.delete_attr("GeoTransform").unwrap();
            // Wrongly written as pixel center instead of outer upper-left corner
            write_varlen_attr(&crs, "GeoTransform", "109.0 0.001 0 31.0 0 -0.001");
        }
        assert_eq!(
            open_cf_grid(&p_drift).err().unwrap().code,
            "CF_GRID_INVALID_GEOTRANSFORM"
        );
    }

    #[test]
    fn rejects_non_monotonic_time_and_missing_plugin_isolation() {
        let _guard = crate::hdf5_plugin_isolation::HDF5_TEST_LOCK.lock().unwrap();
        crate::establish_hdf5_plugin_isolation().unwrap();
        let tmp = tempfile::tempdir().unwrap();

        let p_dup_t = tmp.path().join("dup_time.nc");
        write_minimal_valid_cube(&p_dup_t, "mm", 0.1, 0.0);
        {
            let f = File::open_rw(&p_dup_t).unwrap();
            let t = f.dataset("time").unwrap();
            t.write(&Array1::from_vec(vec![19723.0_f64, 19723.0_f64]))
                .unwrap();
        }
        assert_eq!(
            open_cf_grid(&p_dup_t).err().unwrap().code,
            "CF_GRID_INVALID_TIME_AXIS"
        );

        // Plugin isolation re-enable negative control (skipped if HDF5_PLUGIN_PRELOAD=:: locks it off)
        crate::hdf5_plugin_isolation::reenable_hdf5_plugin_loading_for_test();
        if !hdf5_plugin_loading_disabled() {
            let err = open_cf_grid(&fixture_path("golden_wgs84_i16.nc"))
                .err()
                .unwrap();
            assert_eq!(err.code, "CF_GRID_PLUGIN_ISOLATION_UNAVAILABLE");
        }
        crate::establish_hdf5_plugin_isolation().unwrap();
    }

    #[test]
    fn round1_audit_rejects_string_array_fifo_companion_errors_same_day_cycle_and_ref_mismatch() {
        let _guard = crate::hdf5_plugin_isolation::HDF5_TEST_LOCK.lock().unwrap();
        crate::establish_hdf5_plugin_isolation().unwrap();
        let tmp = tempfile::tempdir().unwrap();

        // 1. Fixed-length string ARRAY attribute rejected BEFORE H5Aread FFI.
        let p_str_arr = tmp.path().join("str_array_attr.nc");
        write_minimal_valid_cube(&p_str_arr, "mm", 0.1, 0.0);
        {
            let f = File::open_rw(&p_str_arr).unwrap();
            let cum = f.dataset("cum_disp").unwrap();
            cum.delete_attr("units").unwrap();
            let mm = hdf5::types::FixedAscii::<4>::from_ascii(b"mm").unwrap();
            let arr = [mm, mm, mm, mm];
            cum.new_attr::<hdf5::types::FixedAscii<4>>()
                .shape([4])
                .create("units")
                .unwrap()
                .write(&arr)
                .unwrap();
        }
        assert_eq!(
            open_cf_grid(&p_str_arr).err().unwrap().code,
            "CF_GRID_INVALID_METADATA"
        );

        // 2. Unix FIFO rejected immediately without blocking.
        #[cfg(unix)]
        {
            let fifo_path = tmp.path().join("pipe.nc");
            let fifo_c = CString::new(fifo_path.to_str().unwrap()).unwrap();
            assert_eq!(unsafe { libc::mkfifo(fifo_c.as_ptr(), 0o600) }, 0);
            let err = open_cf_grid_from_workspace(tmp.path(), "pipe.nc")
                .err()
                .unwrap();
            assert_eq!(err.code, "INV-BOUNDS-007");
        }

        // 3. Companion bad units (`dem_err`, `los_e`, secondary `vel_ols`), missing `cum_disp.grid_mapping`, bad shape.
        let p_dem_err = tmp.path().join("bad_dem_err.nc");
        write_minimal_valid_cube(&p_dem_err, "mm", 0.1, 0.0);
        {
            let f = File::open_rw(&p_dem_err).unwrap();
            let de = f
                .new_dataset_builder()
                .with_data(&Array2::from_elem((2, 2), 1.0_f32))
                .create("dem_err")
                .unwrap();
            write_varlen_attr(&de, "grid_mapping", "crs");
            write_varlen_attr(&de, "units", "cm");
        }
        assert_eq!(
            open_cf_grid(&p_dem_err).err().unwrap().code,
            "CF_GRID_UNSUPPORTED_UNITS"
        );

        let p_bad_los = tmp.path().join("bad_los_e.nc");
        write_minimal_valid_cube(&p_bad_los, "mm", 0.1, 0.0);
        {
            let f = File::open_rw(&p_bad_los).unwrap();
            let le = f
                .new_dataset_builder()
                .with_data(&Array2::from_elem((2, 2), 100_i16))
                .create("los_e")
                .unwrap();
            write_varlen_attr(&le, "grid_mapping", "crs");
            write_varlen_attr(&le, "units", "degrees");
        }
        assert_eq!(
            open_cf_grid(&p_bad_los).err().unwrap().code,
            "CF_GRID_UNSUPPORTED_UNITS"
        );

        let p_sec_vel = tmp.path().join("bad_secondary_vel.nc");
        write_minimal_valid_cube(&p_sec_vel, "mm", 0.1, 0.0);
        {
            let f = File::open_rw(&p_sec_vel).unwrap();
            let v1 = f
                .new_dataset_builder()
                .with_data(&Array2::from_elem((2, 2), 1.0_f32))
                .create("vel_sbas")
                .unwrap();
            write_varlen_attr(&v1, "grid_mapping", "crs");
            write_varlen_attr(&v1, "units", "mm/yr");
            let v2 = f
                .new_dataset_builder()
                .with_data(&Array2::from_elem((2, 2), 1.0_f32))
                .create("vel_ols")
                .unwrap();
            write_varlen_attr(&v2, "grid_mapping", "crs");
            write_varlen_attr(&v2, "units", "cm/yr");
        }
        assert_eq!(
            open_cf_grid(&p_sec_vel).err().unwrap().code,
            "CF_GRID_UNSUPPORTED_UNITS"
        );

        let p_bad_shape = tmp.path().join("bad_comp_shape.nc");
        write_minimal_valid_cube(&p_bad_shape, "mm", 0.1, 0.0);
        {
            let f = File::open_rw(&p_bad_shape).unwrap();
            let tc = f
                .new_dataset_builder()
                .with_data(&Array2::from_elem((3, 3), 0.9_f32))
                .create("temp_coh")
                .unwrap();
            write_varlen_attr(&tc, "grid_mapping", "crs");
            write_varlen_attr(&tc, "units", "1");
        }
        assert_eq!(
            open_cf_grid(&p_bad_shape).err().unwrap().code,
            "CF_GRID_INVALID_SHAPE"
        );

        let p_no_gm = tmp.path().join("no_cum_gm.nc");
        write_minimal_valid_cube(&p_no_gm, "mm", 0.1, 0.0);
        {
            let f = File::open_rw(&p_no_gm).unwrap();
            f.dataset("cum_disp")
                .unwrap()
                .delete_attr("grid_mapping")
                .unwrap();
        }
        assert_eq!(
            open_cf_grid(&p_no_gm).err().unwrap().code,
            "CF_GRID_INVALID_METADATA"
        );

        // 4. bperp with finite _FillValue decodes to NaN (excluded from min/max).
        let p_bp = tmp.path().join("bperp_fill.nc");
        write_minimal_valid_cube(&p_bp, "mm", 0.1, 0.0);
        {
            let f = File::open_rw(&p_bp).unwrap();
            let bp = f
                .new_dataset_builder()
                .with_data(&Array1::from_vec(vec![-9999.0_f32, 12.5_f32]))
                .create("bperp")
                .unwrap();
            write_varlen_attr(&bp, "units", "m");
            bp.new_attr::<f32>()
                .create("_FillValue")
                .unwrap()
                .write_scalar(&-9999.0_f32)
                .unwrap();
        }
        let cube_bp = open_cf_grid(&p_bp).unwrap();
        let bperp = cube_bp.metadata().bperp_m.as_ref().unwrap();
        assert!(bperp[0].is_nan());
        assert!((bperp[1] - 12.5).abs() < 1e-6);

        // 5. Sub-daily same-day duplicate time rejected.
        let p_subday = tmp.path().join("same_day.nc");
        write_minimal_valid_cube(&p_subday, "mm", 0.1, 0.0);
        {
            let f = File::open_rw(&p_subday).unwrap();
            let t = f.dataset("time").unwrap();
            t.write(&Array1::from_vec(vec![19723.25_f64, 19723.75_f64]))
                .unwrap();
        }
        assert_eq!(
            open_cf_grid(&p_subday).err().unwrap().code,
            "CF_GRID_INVALID_TIME_AXIS"
        );

        // 6. Half-specified reference_row without reference_col rejected.
        let p_half_ref = tmp.path().join("half_ref.nc");
        write_minimal_valid_cube(&p_half_ref, "mm", 0.1, 0.0);
        {
            let f = File::open_rw(&p_half_ref).unwrap();
            f.delete_attr("reference_col").unwrap();
        }
        assert_eq!(
            open_cf_grid(&p_half_ref).err().unwrap().code,
            "CF_GRID_INVALID_METADATA"
        );

        // 7. Contradicting reference_row/col vs reference_lat/lon rejected.
        let p_contra_ref = tmp.path().join("contra_ref.nc");
        write_minimal_valid_cube(&p_contra_ref, "mm", 0.1, 0.0);
        {
            let f = File::open_rw(&p_contra_ref).unwrap();
            f.new_attr::<f64>()
                .create("reference_lat")
                .unwrap()
                .write_scalar(&30.999_f64)
                .unwrap();
            f.new_attr::<f64>()
                .create("reference_lon")
                .unwrap()
                .write_scalar(&109.001_f64)
                .unwrap();
        }
        assert_eq!(
            open_cf_grid(&p_contra_ref).err().unwrap().code,
            "CF_GRID_INVALID_METADATA"
        );

        // 8. Geographic datum conflict (epsg_code != 4326) rejected.
        let p_crs_bad = tmp.path().join("crs_conflict.nc");
        write_minimal_valid_cube(&p_crs_bad, "mm", 0.1, 0.0);
        {
            let f = File::open_rw(&p_crs_bad).unwrap();
            let crs = f.dataset("crs").unwrap();
            crs.delete_attr("epsg_code").unwrap();
            crs.new_attr::<i32>()
                .create("epsg_code")
                .unwrap()
                .write_scalar(&4490_i32)
                .unwrap();
        }
        assert_eq!(
            open_cf_grid(&p_crs_bad).err().unwrap().code,
            "CF_GRID_CRS_CONFLICT"
        );

        // 9. Active-ancestor hard-link cycle rejected with CF_GRID_GROUP_CYCLE.
        let p_cycle = tmp.path().join("cycle.nc");
        write_minimal_valid_cube(&p_cycle, "mm", 0.1, 0.0);
        {
            let f = File::open_rw(&p_cycle).unwrap();
            let g = f.create_group("g").unwrap();
            let src = CString::new("/").unwrap();
            let dst = CString::new("back").unwrap();
            unsafe {
                assert!(
                    hdf5_sys::h5l::H5Lcreate_hard(
                        f.id(),
                        src.as_ptr(),
                        g.id(),
                        dst.as_ptr(),
                        H5P_DEFAULT,
                        H5P_DEFAULT
                    ) >= 0
                );
            }
        }
        assert_eq!(
            open_cf_grid(&p_cycle).err().unwrap().code,
            "CF_GRID_GROUP_CYCLE"
        );

        // 10. Negative dx symmetric pixel-space boundary check.
        let neg_axes = CfGridAxisMeta {
            n_time: 1,
            n_rows: 2,
            n_cols: 2,
            x_centers: vec![10.0, 9.0],
            y_centers: vec![20.0, 19.0],
            dx: -1.0,
            dy: -1.0,
            time_days: vec![19723.0],
            dates_yyyymmdd: vec!["20240101".to_owned()],
            crs: CfGridCrs {
                is_geographic: true,
                epsg_code: Some(4326),
                crs_wkt: None,
                spatial_ref: None,
                geotransform: [10.5, -1.0, 0.0, 20.5, 0.0, -1.0],
            },
        };
        assert_eq!(neg_axes.native_xy_to_row_col(10.5, 20.5), Some((0, 0)));
        assert_eq!(neg_axes.native_xy_to_row_col(8.5, 18.5), Some((1, 1)));
        assert_eq!(neg_axes.native_xy_to_row_col(10.51, 20.5), None);
        assert_eq!(neg_axes.native_xy_to_row_col(8.49, 18.5), None);
    }

    #[test]
    fn round1_audit_budget_ref_masked_ref_oob_and_los_sign() {
        let _guard = crate::HDF5_TEST_LOCK.lock().unwrap();
        crate::establish_hdf5_plugin_isolation().unwrap();
        let tmp = tempfile::tempdir().unwrap();

        // 1. Grid pixel count > MAX_GRID_PIXELS (8001 * 8001 = 64,016,001 > 64,000,000).
        let p_big = tmp.path().join("too_many_pixels.nc");
        {
            let n = 8_001usize;
            let lat_v: Vec<f64> = (0..n).map(|i| 31.0 - (i as f64) * 0.001).collect();
            let lon_v: Vec<f64> = (0..n).map(|i| 109.0 + (i as f64) * 0.001).collect();
            let f = File::create(&p_big).unwrap();
            write_varlen_attr(&f, "Conventions", "CF-1.8");
            write_varlen_attr(&f, "schema_version", "insarcube-cf18-1.0");
            write_varlen_attr(&f, "los_sign", "positive_toward_satellite");
            f.new_attr::<f64>()
                .create("wavelength_m")
                .unwrap()
                .write_scalar(&0.055_465_76_f64)
                .unwrap();
            write_varlen_attr(&f, "orbit_direction", "ascending");
            write_varlen_attr(&f, "look_direction", "right");
            write_varlen_attr(&f, "reference_date", "2024-01-01");
            write_varlen_attr(&f, "reference_method", "single_pixel");
            let t = f
                .new_dataset_builder()
                .with_data(&Array1::from_vec(vec![19723.0_f64, 19735.0_f64]))
                .create("time")
                .unwrap();
            write_varlen_attr(&t, "units", CF_GRID_TIME_UNITS);
            write_varlen_attr(&t, "calendar", "standard");
            let lat = f
                .new_dataset_builder()
                .with_data(&Array1::from_vec(lat_v))
                .create("lat")
                .unwrap();
            write_varlen_attr(&lat, "units", "degrees_north");
            let lon = f
                .new_dataset_builder()
                .with_data(&Array1::from_vec(lon_v))
                .create("lon")
                .unwrap();
            write_varlen_attr(&lon, "units", "degrees_east");
            let crs = f.new_dataset::<i32>().shape(()).create("crs").unwrap();
            crs.write_scalar(&0_i32).unwrap();
            crs.new_attr::<i32>()
                .create("epsg_code")
                .unwrap()
                .write_scalar(&4326_i32)
                .unwrap();
            write_varlen_attr(&crs, "grid_mapping_name", "latitude_longitude");
            write_varlen_attr(
                &crs,
                "crs_wkt",
                "GEOGCS[\"WGS 84\",DATUM[\"WGS_1984\",SPHEROID[\"WGS 84\",6378137,298.257223563]],PRIMEM[\"Greenwich\",0],UNIT[\"degree\",0.0174532925199433]]",
            );
            write_varlen_attr(&crs, "GeoTransform", "108.9995 0.001 0 31.0005 0 -0.001");
            // Create tiny unallocated chunked dataset matching shape [2, n, n] — HDF5 writes 0 bytes of data!
            let cum = f
                .new_dataset::<i16>()
                .shape((2, n, n))
                .chunk((1, 256, 256))
                .create("cum_disp")
                .unwrap();
            write_varlen_attr(&cum, "units", "mm");
            write_varlen_attr(&cum, "grid_mapping", "crs");
        }
        assert_eq!(
            open_cf_grid(&p_big).err().unwrap().code,
            "CF_GRID_BUDGET_EXCEEDED"
        );

        // 2. Masked reference pixel sets ref_masked = true in read_point_series.
        let p_masked_ref = tmp.path().join("masked_ref.nc");
        write_minimal_valid_cube(&p_masked_ref, "mm", 0.1, 0.0);
        {
            let f = File::open_rw(&p_masked_ref).unwrap();
            let vm = f
                .new_dataset_builder()
                .with_data(&Array2::from_shape_vec((2, 2), vec![0_u8, 1, 1, 1]).unwrap())
                .create("valid_mask")
                .unwrap();
            write_varlen_attr(&vm, "units", "1");
            write_varlen_attr(&vm, "grid_mapping", "crs");
            vm.new_attr::<u8>()
                .create("_FillValue")
                .unwrap()
                .write_scalar(&255_u8)
                .unwrap();
        }
        let cube_mr = open_cf_grid(&p_masked_ref).unwrap();
        let series_mr = cube_mr.read_point_series(1, 1).unwrap();
        assert!(series_mr.ref_masked);
        assert!(!series_mr.ref_missing_or_oob);

        // 3. OOB reference pixel sets ref_missing_or_oob = true.
        let p_oob_ref = tmp.path().join("oob_ref.nc");
        write_minimal_valid_cube(&p_oob_ref, "mm", 0.1, 0.0);
        {
            let f = File::open_rw(&p_oob_ref).unwrap();
            f.delete_attr("reference_row").unwrap();
            f.new_attr::<i64>()
                .create("reference_row")
                .unwrap()
                .write_scalar(&99_i64)
                .unwrap();
        }
        let cube_or = open_cf_grid(&p_oob_ref).unwrap();
        let series_or = cube_or.read_point_series(1, 1).unwrap();
        assert!(series_or.ref_missing_or_oob);

        // 4. Chunk decompression budget rejects excessive per-point decompression estimate.
        let mut cube_budget = cube_or;
        cube_budget.cum_chunk_dims = Some(vec![1, 8192, 8192]); // 128 MiB per chunk * 2 epochs = 256 MiB...
        cube_budget.cum_dtype_size = 4; // 256 MiB * 2 = 512 MiB > 256 MiB limit
        assert_eq!(
            cube_budget.read_point_series(0, 0).err().unwrap().code,
            "CF_GRID_BUDGET_EXCEEDED"
        );

        // 5. positive_away_from_satellite still opens so audit_invariants can diagnose INV-SIGN-001.
        let p_away = tmp.path().join("away_sign.nc");
        write_minimal_valid_cube(&p_away, "mm", 0.1, 0.0);
        {
            let f = File::open_rw(&p_away).unwrap();
            f.delete_attr("los_sign").unwrap();
            write_varlen_attr(&f, "los_sign", "positive_away_from_satellite");
        }
        let cube_away = open_cf_grid(&p_away).unwrap();
        assert_eq!(
            cube_away.metadata().root.los_sign,
            "positive_away_from_satellite"
        );
    }

    #[test]
    fn round2_audit_top_level_epsg_f64_bperp_real_chunk_budget_and_nonfinite_ref() {
        let _guard = crate::HDF5_TEST_LOCK.lock().unwrap();
        crate::establish_hdf5_plugin_isolation().unwrap();
        let tmp = tempfile::tempdir().unwrap();

        // 1. Valid WKT2 with whitespace ID["EPSG", 32648] and optional version ID["EPSG", 32648, 9.9] pass cleanly.
        let wkt2_ws = r#"PROJCRS["WGS 84 / UTM zone 48N",BASEGEOGCRS["WGS 84",DATUM["World Geodetic System 1984",ELLIPSOID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0,ANGLEUNIT["degree",0.0174532925199433]],ID["EPSG", 4326]],CONVERSION["UTM zone 48N",METHOD["Transverse Mercator"],PARAMETER["Latitude of natural origin",0],PARAMETER["Longitude of natural origin",105],PARAMETER["Scale factor at natural origin",0.9996],PARAMETER["False easting",500000],PARAMETER["False northing",0]],CS[Cartesian,2],LENGTHUNIT["metre",1],ID["EPSG", 32648]]"#;
        assert_eq!(parse_top_level_epsg_from_wkt(wkt2_ws).unwrap(), Some(32648));
        let wkt2_ver = r#"PROJCRS["WGS 84 / UTM zone 48N",CS[Cartesian,2],ID["EPSG", 32648, 9.9]]"#;
        assert_eq!(
            parse_top_level_epsg_from_wkt(wkt2_ver).unwrap(),
            Some(32648)
        );

        // 2. Projected cube tagged epsg_code = 4326 MUST be rejected with CF_GRID_CRS_CONFLICT.
        let p_proj_4326 = tmp.path().join("proj_4326.nc");
        {
            let f = File::create(&p_proj_4326).unwrap();
            write_varlen_attr(&f, "Conventions", "CF-1.8");
            write_varlen_attr(&f, "schema_version", "insarcube-cf18-1.0");
            write_varlen_attr(&f, "los_sign", "positive_toward_satellite");
            f.new_attr::<f64>()
                .create("wavelength_m")
                .unwrap()
                .write_scalar(&0.055_465_76_f64)
                .unwrap();
            write_varlen_attr(&f, "orbit_direction", "ascending");
            write_varlen_attr(&f, "look_direction", "right");
            write_varlen_attr(&f, "reference_date", "2024-01-01");
            write_varlen_attr(&f, "reference_method", "single_pixel");
            let t = f
                .new_dataset_builder()
                .with_data(&Array1::from_vec(vec![19723.0_f64, 19735.0_f64]))
                .create("time")
                .unwrap();
            write_varlen_attr(&t, "units", CF_GRID_TIME_UNITS);
            write_varlen_attr(&t, "calendar", "standard");
            let y = f
                .new_dataset_builder()
                .with_data(&Array1::from_vec(vec![3_400_000.0_f64, 3_399_900.0_f64]))
                .create("y")
                .unwrap();
            write_varlen_attr(&y, "units", "m");
            let x = f
                .new_dataset_builder()
                .with_data(&Array1::from_vec(vec![500_000.0_f64, 500_100.0_f64]))
                .create("x")
                .unwrap();
            write_varlen_attr(&x, "units", "m");
            let crs = f.new_dataset::<i32>().shape(()).create("crs").unwrap();
            crs.write_scalar(&0_i32).unwrap();
            crs.new_attr::<i32>()
                .create("epsg_code")
                .unwrap()
                .write_scalar(&4326_i32)
                .unwrap();
            write_varlen_attr(&crs, "grid_mapping_name", "transverse_mercator");
            write_varlen_attr(&crs, "crs_wkt", wkt2_ws);
            write_varlen_attr(&crs, "spatial_ref", wkt2_ws);
            write_varlen_attr(&crs, "GeoTransform", "499950 100 0 3400050 0 -100");
            let cum = f
                .new_dataset::<i16>()
                .shape((2, 2, 2))
                .create("cum_disp")
                .unwrap();
            write_varlen_attr(&cum, "units", "mm");
            write_varlen_attr(&cum, "grid_mapping", "crs");
        }
        assert_eq!(
            open_cf_grid(&p_proj_4326).err().unwrap().code,
            "CF_GRID_CRS_CONFLICT"
        );

        // 3. Conflicting crs_wkt vs spatial_ref top-level EPSG rejected.
        let p_sref_conflict = tmp.path().join("sref_conflict.nc");
        write_minimal_valid_cube(&p_sref_conflict, "mm", 0.1, 0.0);
        {
            let f = File::open_rw(&p_sref_conflict).unwrap();
            let crs = f.dataset("crs").unwrap();
            crs.delete_attr("spatial_ref").unwrap();
            write_varlen_attr(
                &crs,
                "spatial_ref",
                r#"GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433],AUTHORITY["EPSG","4490"]]"#,
            );
        }
        assert_eq!(
            open_cf_grid(&p_sref_conflict).err().unwrap().code,
            "CF_GRID_CRS_CONFLICT"
        );

        // 4. Non-finite reference_lat fails closed instead of silently becoming None.
        let p_nan_ref = tmp.path().join("nan_ref.nc");
        write_minimal_valid_cube(&p_nan_ref, "mm", 0.1, 0.0);
        {
            let f = File::open_rw(&p_nan_ref).unwrap();
            f.new_attr::<f64>()
                .create("reference_lat")
                .unwrap()
                .write_scalar(&f64::NAN)
                .unwrap();
            f.new_attr::<f64>()
                .create("reference_lon")
                .unwrap()
                .write_scalar(&109.0_f64)
                .unwrap();
        }
        assert_eq!(
            open_cf_grid(&p_nan_ref).err().unwrap().code,
            "CF_GRID_INVALID_METADATA"
        );

        // 5. f64 bperp array with finite _FillValue decodes cleanly.
        let p_bp64 = tmp.path().join("bperp_f64.nc");
        write_minimal_valid_cube(&p_bp64, "mm", 0.1, 0.0);
        {
            let f = File::open_rw(&p_bp64).unwrap();
            let bp = f
                .new_dataset_builder()
                .with_data(&Array1::from_vec(vec![-9999.0_f64, 42.5_f64]))
                .create("bperp")
                .unwrap();
            write_varlen_attr(&bp, "units", "m");
            bp.new_attr::<f64>()
                .create("_FillValue")
                .unwrap()
                .write_scalar(&-9999.0_f64)
                .unwrap();
        }
        let cube_bp64 = open_cf_grid(&p_bp64).unwrap();
        let bp_vals = cube_bp64.metadata().bperp_m.as_ref().unwrap();
        assert!(bp_vals[0].is_nan());
        assert!((bp_vals[1] - 42.5).abs() < 1e-12);

        // 6. Real HDF5 chunk-layout budget enforcement (zero manual struct mutation):
        //    5 epochs, chunk (1, 4096, 4096) f32 = 64 MiB/chunk -> 320 MiB > 256 MiB limit.
        let p_real_budget = tmp.path().join("real_chunk_budget.nc");
        {
            let f = File::create(&p_real_budget).unwrap();
            write_varlen_attr(&f, "Conventions", "CF-1.8");
            write_varlen_attr(&f, "schema_version", "insarcube-cf18-1.0");
            write_varlen_attr(&f, "los_sign", "positive_toward_satellite");
            f.new_attr::<f64>()
                .create("wavelength_m")
                .unwrap()
                .write_scalar(&0.055_465_76_f64)
                .unwrap();
            write_varlen_attr(&f, "orbit_direction", "ascending");
            write_varlen_attr(&f, "look_direction", "right");
            write_varlen_attr(&f, "reference_date", "2024-01-01");
            write_varlen_attr(&f, "reference_method", "single_pixel");
            let t = f
                .new_dataset_builder()
                .with_data(&Array1::from_vec(vec![
                    19723.0_f64,
                    19735.0,
                    19747.0,
                    19759.0,
                    19771.0,
                ]))
                .create("time")
                .unwrap();
            write_varlen_attr(&t, "units", CF_GRID_TIME_UNITS);
            write_varlen_attr(&t, "calendar", "standard");
            let n = 4_096usize;
            let lat_v: Vec<f64> = (0..n).map(|i| 31.0 - (i as f64) * 0.001).collect();
            let lon_v: Vec<f64> = (0..n).map(|i| 109.0 + (i as f64) * 0.001).collect();
            let lat = f
                .new_dataset_builder()
                .with_data(&Array1::from_vec(lat_v))
                .create("lat")
                .unwrap();
            write_varlen_attr(&lat, "units", "degrees_north");
            let lon = f
                .new_dataset_builder()
                .with_data(&Array1::from_vec(lon_v))
                .create("lon")
                .unwrap();
            write_varlen_attr(&lon, "units", "degrees_east");
            let crs = f.new_dataset::<i32>().shape(()).create("crs").unwrap();
            crs.write_scalar(&0_i32).unwrap();
            crs.new_attr::<i32>()
                .create("epsg_code")
                .unwrap()
                .write_scalar(&4326_i32)
                .unwrap();
            write_varlen_attr(&crs, "grid_mapping_name", "latitude_longitude");
            write_varlen_attr(
                &crs,
                "crs_wkt",
                "GEOGCS[\"WGS 84\",DATUM[\"WGS_1984\",SPHEROID[\"WGS 84\",6378137,298.257223563]],PRIMEM[\"Greenwich\",0],UNIT[\"degree\",0.0174532925199433]]",
            );
            write_varlen_attr(
                &crs,
                "spatial_ref",
                "GEOGCS[\"WGS 84\",DATUM[\"WGS_1984\",SPHEROID[\"WGS 84\",6378137,298.257223563]],PRIMEM[\"Greenwich\",0],UNIT[\"degree\",0.0174532925199433]]",
            );
            write_varlen_attr(&crs, "GeoTransform", "108.9995 0.001 0 31.0005 0 -0.001");
            let cum = f
                .new_dataset::<f32>()
                .shape((5, 4_096, 4_096))
                .chunk((1, 4_096, 4_096))
                .create("cum_disp")
                .unwrap();
            write_varlen_attr(&cum, "units", "m");
            write_varlen_attr(&cum, "grid_mapping", "crs");
        }
        let cube_real = open_cf_grid(&p_real_budget).unwrap();
        assert_eq!(
            cube_real.read_point_series(0, 0).err().unwrap().code,
            "CF_GRID_BUDGET_EXCEEDED"
        );
    }

    #[test]
    fn contiguous_row_strip_batch_reads_and_enforces_budget_and_oob() {
        let _guard = crate::hdf5_plugin_isolation::HDF5_TEST_LOCK.lock().unwrap();
        crate::establish_hdf5_plugin_isolation().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("contig.nc");
        {
            let f = File::create(&path).unwrap();
            write_varlen_attr(&f, "Conventions", "CF-1.8");
            write_varlen_attr(&f, "schema_version", "insarcube-cf18-1.0");
            write_varlen_attr(&f, "los_sign", "positive_toward_satellite");
            f.new_attr::<f64>()
                .create("wavelength_m")
                .unwrap()
                .write_scalar(&0.055465)
                .unwrap();
            write_varlen_attr(&f, "orbit_direction", "ASCENDING");
            write_varlen_attr(&f, "look_direction", "RIGHT");
            write_varlen_attr(&f, "reference_date", "2024-01-01");
            write_varlen_attr(&f, "reference_method", "single_pixel");
            f.new_attr::<i64>()
                .create("reference_row")
                .unwrap()
                .write_scalar(&0_i64)
                .unwrap();
            f.new_attr::<i64>()
                .create("reference_col")
                .unwrap()
                .write_scalar(&0_i64)
                .unwrap();
            let t = f
                .new_dataset_builder()
                .with_data(&Array1::from_vec(vec![19723.0_f64]))
                .create("time")
                .unwrap();
            write_varlen_attr(&t, "units", CF_GRID_TIME_UNITS);
            write_varlen_attr(&t, "calendar", "standard");
            let lat = f
                .new_dataset_builder()
                .with_data(&Array1::from_vec(
                    (0..10).map(|r| 31.0 - r as f64 * 0.001).collect::<Vec<_>>(),
                ))
                .create("lat")
                .unwrap();
            write_varlen_attr(&lat, "units", "degrees_north");
            let lon = f
                .new_dataset_builder()
                .with_data(&Array1::from_vec(
                    (0..8).map(|c| 109.0 + c as f64 * 0.001).collect::<Vec<_>>(),
                ))
                .create("lon")
                .unwrap();
            write_varlen_attr(&lon, "units", "degrees_east");
            let crs = f.new_dataset::<i32>().shape(()).create("crs").unwrap();
            crs.write_scalar(&0_i32).unwrap();
            write_varlen_attr(&crs, "grid_mapping_name", "latitude_longitude");
            write_varlen_attr(
                &crs,
                "crs_wkt",
                "GEOGCS[\"WGS 84\",DATUM[\"WGS_1984\",SPHEROID[\"WGS 84\",6378137,298.257223563]],PRIMEM[\"Greenwich\",0],UNIT[\"degree\",0.0174532925199433]]",
            );
            write_varlen_attr(
                &crs,
                "spatial_ref",
                "GEOGCS[\"WGS 84\",DATUM[\"WGS_1984\",SPHEROID[\"WGS 84\",6378137,298.257223563]],PRIMEM[\"Greenwich\",0],UNIT[\"degree\",0.0174532925199433]]",
            );
            write_varlen_attr(&crs, "GeoTransform", "108.9995 0.001 0 31.0005 0 -0.001");
            // Explicitly contiguous layout (no .chunk()) for cum_disp and vel_ols.
            let cum_data = vec![0.0_f32; 80];
            let cum = f
                .new_dataset::<f32>()
                .shape((1, 10, 8))
                .create("cum_disp")
                .unwrap();
            cum.write_raw(&cum_data).unwrap();
            write_varlen_attr(&cum, "units", "m");
            write_varlen_attr(&cum, "grid_mapping", "crs");

            let vel_data: Vec<f32> = (0..80).map(|i| i as f32 * 0.001).collect();
            let vel = f
                .new_dataset::<f32>()
                .shape((10, 8))
                .create("vel_ols")
                .unwrap();
            vel.write_raw(&vel_data).unwrap();
            write_varlen_attr(&vel, "units", "m/yr");
            write_varlen_attr(&vel, "grid_mapping", "crs");
        }

        let cube = open_cf_grid(&path).unwrap();
        let deadline = Deadline::new_query().unwrap();
        let mut budget = QueryBudget::new();
        // Touch rows 0..=1 and 8..=9 (leaving a gap across rows 2..=7 -> 2 strips!).
        let strips = group_contiguous_row_strips(&[(0, 0), (1, 3), (8, 2), (9, 7)], 8);
        assert_eq!(strips, vec![(0, 2), (8, 10)]);

        let res = cube
            .read_layer_2d_with_budget(
                CfGridOverlayLayerKind::Velocity,
                &[(0, 0), (1, 3), (8, 2), (9, 7)],
                false,
                false,
                &deadline,
                &mut budget,
            )
            .unwrap();
        assert_eq!(res.values[0], Some(0.0));
        assert!((res.values[1].unwrap() - 0.011).abs() < 1e-6);
        assert!((res.values[2].unwrap() - 0.066).abs() < 1e-6);
        assert!((res.values[3].unwrap() - 0.079).abs() < 1e-6);
        // 2 strips * 2 rows/strip * 8 cols * 4 bytes = 128 bytes, 2 ops.
        assert_eq!(budget.bytes_used(), 128);

        // Out-of-bounds pixel must fail closed before reading.
        let mut b2 = QueryBudget::new();
        assert_eq!(
            cube.read_layer_2d_with_budget(
                CfGridOverlayLayerKind::Velocity,
                &[(10, 0)],
                false,
                false,
                &deadline,
                &mut b2,
            )
            .unwrap_err()
            .code,
            "CF_GRID_OUT_OF_BOUNDS"
        );
    }
}

/// Pure-Rust HDF5 fixture writers compiled strictly under tests or the
/// existing `offline-nisar-subset-test-support` dev feature (zero release API).
#[cfg(any(test, feature = "offline-nisar-subset-test-support"))]
#[doc(hidden)]
pub mod test_support {
    use super::*;
    use ndarray::{Array1, Array3};

    fn write_vlen(loc: &hdf5::Location, name: &str, val: &str) {
        let s: hdf5::types::VarLenUnicode = val.parse().expect("valid vlen unicode");
        loc.new_attr::<hdf5::types::VarLenUnicode>()
            .create(name)
            .expect("create vlen attr")
            .write_scalar(&s)
            .expect("write vlen attr");
    }

    pub fn write_away_los_wgs84_cube(path: &Path) {
        let file = File::create(path).expect("create away cube");
        write_vlen(&file, "Conventions", "CF-1.8");
        write_vlen(&file, "schema_version", "insarcube-cf18-1.0");
        write_vlen(&file, "los_sign", "positive_away_from_satellite");
        file.new_attr::<f64>()
            .create("wavelength_m")
            .expect("create wavelength")
            .write_scalar(&0.055_465_76_f64)
            .expect("write wavelength");
        write_vlen(&file, "orbit_direction", "ascending");
        write_vlen(&file, "look_direction", "right");
        write_vlen(&file, "reference_date", "2024-01-01");
        write_vlen(&file, "reference_method", "single_pixel");
        file.new_attr::<i64>()
            .create("reference_row")
            .expect("create ref row")
            .write_scalar(&0_i64)
            .expect("write ref row");
        file.new_attr::<i64>()
            .create("reference_col")
            .expect("create ref col")
            .write_scalar(&0_i64)
            .expect("write ref col");
        let t = file
            .new_dataset_builder()
            .with_data(&Array1::from_vec(vec![19723.0_f64, 19735.0_f64]))
            .create("time")
            .expect("create time");
        write_vlen(&t, "units", CF_GRID_TIME_UNITS);
        write_vlen(&t, "calendar", "standard");
        let lat = file
            .new_dataset_builder()
            .with_data(&Array1::from_vec(vec![31.0_f64, 30.999_f64]))
            .create("lat")
            .expect("create lat");
        write_vlen(&lat, "units", "degrees_north");
        let lon = file
            .new_dataset_builder()
            .with_data(&Array1::from_vec(vec![109.0_f64, 109.001_f64]))
            .create("lon")
            .expect("create lon");
        write_vlen(&lon, "units", "degrees_east");
        let crs = file
            .new_dataset::<i32>()
            .shape(())
            .create("crs")
            .expect("create crs");
        crs.write_scalar(&0_i32).expect("write crs");
        crs.new_attr::<i32>()
            .create("epsg_code")
            .expect("create epsg")
            .write_scalar(&4326_i32)
            .expect("write epsg");
        write_vlen(&crs, "grid_mapping_name", "latitude_longitude");
        let wkt = r#"GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]]"#;
        write_vlen(&crs, "crs_wkt", wkt);
        write_vlen(&crs, "spatial_ref", wkt);
        write_vlen(&crs, "GeoTransform", "108.9995 0.001 0 31.0005 0 -0.001");
        let cum = file
            .new_dataset_builder()
            .with_data(
                &Array3::from_shape_vec((2, 2, 2), vec![0_i16, 10, 20, 30, 0, -10, -20, -30])
                    .expect("cum shape"),
            )
            .create("cum_disp")
            .expect("create cum_disp");
        write_vlen(&cum, "units", "mm");
        write_vlen(&cum, "grid_mapping", "crs");
    }

    pub fn write_albers_epsg5070_cube(path: &Path) {
        let wkt = r#"PROJCS["NAD83 / Conus Albers",GEOGCS["NAD83",DATUM["North_American_Datum_1983",SPHEROID["GRS 1980",6378137,298.257222101]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]],PROJECTION["Albers_Conic_Equal_Area"],PARAMETER["standard_parallel_1",29.5],PARAMETER["standard_parallel_2",45.5],PARAMETER["latitude_of_center",23],PARAMETER["longitude_of_center",-96],PARAMETER["false_easting",0],PARAMETER["false_northing",0],UNIT["metre",1]]"#;
        write_projected_albers_cube(path, 5070, wkt, "albers_conical_equal_area");
    }

    pub fn write_albers_km_axis_cube(path: &Path) {
        let wkt = r#"PROJCRS["Albers km",BASEGEOGCRS["WGS 84",DATUM["World Geodetic System 1984",ELLIPSOID["WGS 84",6378137,298.257223563,LENGTHUNIT["metre",1]]],PRIMEM["Greenwich",0,ANGLEUNIT["degree",0.0174532925199433]]],CONVERSION["AEA",METHOD["Albers Equal Area"],PARAMETER["Latitude of false origin",23,ANGLEUNIT["degree",0.0174532925199433]],PARAMETER["Longitude of false origin",-96,ANGLEUNIT["degree",0.0174532925199433]],PARAMETER["Latitude of 1st standard parallel",29.5,ANGLEUNIT["degree",0.0174532925199433]],PARAMETER["Latitude of 2nd standard parallel",45.5,ANGLEUNIT["degree",0.0174532925199433]],PARAMETER["Easting at false origin",0,LENGTHUNIT["metre",1]],PARAMETER["Northing at false origin",0,LENGTHUNIT["metre",1]]],CS[Cartesian,2],AXIS["easting (X)",east,ORDER[1],LENGTHUNIT["kilometre",1000]],AXIS["northing (Y)",north,ORDER[2],LENGTHUNIT["kilometre",1000]]]"#;
        write_projected_albers_cube(path, 0, wkt, "albers_conical_equal_area");
    }

    fn write_projected_albers_cube(
        path: &Path,
        epsg_code: i32,
        wkt: &str,
        grid_mapping_name: &str,
    ) {
        let file = File::create(path).expect("create projected cube");
        write_vlen(&file, "Conventions", "CF-1.8");
        write_vlen(&file, "schema_version", "insarcube-cf18-1.0");
        write_vlen(&file, "los_sign", "positive_toward_satellite");
        file.new_attr::<f64>()
            .create("wavelength_m")
            .expect("create wavelength")
            .write_scalar(&0.055_465_76_f64)
            .expect("write wavelength");
        write_vlen(&file, "orbit_direction", "ascending");
        write_vlen(&file, "look_direction", "right");
        write_vlen(&file, "reference_date", "2024-01-01");
        write_vlen(&file, "reference_method", "single_pixel");
        file.new_attr::<i64>()
            .create("reference_row")
            .expect("create ref row")
            .write_scalar(&0_i64)
            .expect("write ref row");
        file.new_attr::<i64>()
            .create("reference_col")
            .expect("create ref col")
            .write_scalar(&0_i64)
            .expect("write ref col");
        let t = file
            .new_dataset_builder()
            .with_data(&Array1::from_vec(vec![19723.0_f64, 19735.0_f64]))
            .create("time")
            .expect("create time");
        write_vlen(&t, "units", CF_GRID_TIME_UNITS);
        write_vlen(&t, "calendar", "standard");
        let y = file
            .new_dataset_builder()
            .with_data(&Array1::from_vec(vec![1_600_000.0_f64, 1_599_900.0_f64]))
            .create("y")
            .expect("create y");
        write_vlen(&y, "units", "m");
        let x = file
            .new_dataset_builder()
            .with_data(&Array1::from_vec(vec![0.0_f64, 100.0_f64]))
            .create("x")
            .expect("create x");
        write_vlen(&x, "units", "m");
        let crs = file
            .new_dataset::<i32>()
            .shape(())
            .create("crs")
            .expect("create crs");
        crs.write_scalar(&0_i32).expect("write crs");
        if epsg_code > 0 {
            crs.new_attr::<i32>()
                .create("epsg_code")
                .expect("create epsg")
                .write_scalar(&epsg_code)
                .expect("write epsg");
        }
        write_vlen(&crs, "grid_mapping_name", grid_mapping_name);
        write_vlen(&crs, "crs_wkt", wkt);
        write_vlen(&crs, "spatial_ref", wkt);
        write_vlen(&crs, "GeoTransform", "-50.0 100.0 0 1600050.0 0 -100.0");
        let cum = file
            .new_dataset_builder()
            .with_data(
                &Array3::from_shape_vec((2, 2, 2), vec![0_i16, 10, 20, 30, 0, -10, -20, -30])
                    .expect("cum shape"),
            )
            .create("cum_disp")
            .expect("create cum_disp");
        write_vlen(&cum, "units", "mm");
        write_vlen(&cum, "grid_mapping", "crs");
    }

    /// Writes a 2x2 cube whose original reference pixel (0, 0) has low temporal
    /// coherence (0.30), pixel (0, 1) has high temporal coherence (0.95), and
    /// pixel (1, 0) has low temporal coherence (0.40) for compare-reference
    /// invariant audit testing.
    pub fn write_compare_ref_audit_cube(path: &Path) {
        let file = File::create(path).expect("create compare_ref cube");
        write_vlen(&file, "Conventions", "CF-1.8");
        write_vlen(&file, "schema_version", "insarcube-cf18-1.0");
        write_vlen(&file, "los_sign", "positive_toward_satellite");
        file.new_attr::<f64>()
            .create("wavelength_m")
            .expect("create wavelength")
            .write_scalar(&0.055_465_76_f64)
            .expect("write wavelength");
        write_vlen(&file, "orbit_direction", "ascending");
        write_vlen(&file, "look_direction", "right");
        write_vlen(&file, "reference_date", "2024-01-01");
        write_vlen(&file, "reference_method", "single_pixel");
        file.new_attr::<i64>()
            .create("reference_row")
            .expect("create ref row")
            .write_scalar(&0_i64)
            .expect("write ref row");
        file.new_attr::<i64>()
            .create("reference_col")
            .expect("create ref col")
            .write_scalar(&0_i64)
            .expect("write ref col");
        let t = file
            .new_dataset_builder()
            .with_data(&Array1::from_vec(vec![
                19723.0_f64,
                19735.0_f64,
                19747.0_f64,
                19759.0_f64,
            ]))
            .create("time")
            .expect("create time");
        write_vlen(&t, "units", CF_GRID_TIME_UNITS);
        write_vlen(&t, "calendar", "standard");
        let lat = file
            .new_dataset_builder()
            .with_data(&Array1::from_vec(vec![31.0_f64, 30.999_f64]))
            .create("lat")
            .expect("create lat");
        write_vlen(&lat, "units", "degrees_north");
        let lon = file
            .new_dataset_builder()
            .with_data(&Array1::from_vec(vec![109.0_f64, 109.001_f64]))
            .create("lon")
            .expect("create lon");
        write_vlen(&lon, "units", "degrees_east");
        let crs = file
            .new_dataset::<i32>()
            .shape(())
            .create("crs")
            .expect("create crs");
        crs.write_scalar(&0_i32).expect("write crs");
        crs.new_attr::<i32>()
            .create("epsg_code")
            .expect("create epsg")
            .write_scalar(&4326_i32)
            .expect("write epsg");
        write_vlen(&crs, "grid_mapping_name", "latitude_longitude");
        let wkt = r#"GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]]"#;
        write_vlen(&crs, "crs_wkt", wkt);
        write_vlen(&crs, "spatial_ref", wkt);
        write_vlen(&crs, "GeoTransform", "108.9995 0.001 0 31.0005 0 -0.001");
        let cum_data = vec![5_i16, 0, 0, 10, 5, 1, 2, 12, 5, 2, 4, 14, 5, 3, 6, 16];
        let cum = file
            .new_dataset_builder()
            .with_data(&Array3::from_shape_vec((4, 2, 2), cum_data).expect("cum shape"))
            .create("cum_disp")
            .expect("create cum_disp");
        write_vlen(&cum, "units", "mm");
        write_vlen(&cum, "grid_mapping", "crs");
        let tc = file
            .new_dataset_builder()
            .with_data(
                &ndarray::Array2::from_shape_vec((2, 2), vec![0.30_f32, 0.95, 0.40, 0.92])
                    .expect("tc shape"),
            )
            .create("temp_coh")
            .expect("create temp_coh");
        write_vlen(&tc, "units", "1");
        write_vlen(&tc, "grid_mapping", "crs");
    }

    /// Writes a minimal valid CF-1.8 `.nc` cube strictly north of EPSG:3857 max
    /// latitude (`87.5..=88.5` deg N) with untrusted raw enum metadata strings
    /// so discovery tests verify runtime Mercator rejection and strict enum allowlisting.
    pub fn write_polar_wgs84_cube(path: &Path) {
        let file = File::create(path).expect("create polar cube");
        write_vlen(&file, "Conventions", "CF-1.8");
        write_vlen(&file, "schema_version", "insarcube-cf18-1.0");
        write_vlen(&file, "los_sign", "custom_untrusted_sign");
        file.new_attr::<f64>()
            .create("wavelength_m")
            .expect("create wavelength")
            .write_scalar(&0.055_465_76_f64)
            .expect("write wavelength");
        write_vlen(&file, "orbit_direction", "ARBITRARY/HOST/STR");
        write_vlen(&file, "look_direction", "SIDEWAYS_INVALID");
        write_vlen(&file, "reference_date", "2024-01-01");
        write_vlen(&file, "reference_method", "single_pixel");
        file.new_attr::<i64>()
            .create("reference_row")
            .expect("create ref row")
            .write_scalar(&0_i64)
            .expect("write ref row");
        file.new_attr::<i64>()
            .create("reference_col")
            .expect("create ref col")
            .write_scalar(&0_i64)
            .expect("write ref col");

        let time = file
            .new_dataset_builder()
            .with_data(&Array1::from_vec(vec![19723.0_f64, 19735.0_f64]))
            .create("time")
            .expect("create time");
        write_vlen(&time, "units", CF_GRID_TIME_UNITS);
        write_vlen(&time, "calendar", "standard");
        let lat = file
            .new_dataset_builder()
            .with_data(&Array1::from_vec(vec![88.5_f64, 88.0, 87.5]))
            .create("lat")
            .expect("create lat");
        write_vlen(&lat, "units", "degrees_north");
        let lon = file
            .new_dataset_builder()
            .with_data(&Array1::from_vec(vec![10.0_f64, 10.5]))
            .create("lon")
            .expect("create lon");
        write_vlen(&lon, "units", "degrees_east");
        let crs = file
            .new_dataset::<i32>()
            .shape(())
            .create("crs")
            .expect("create crs");
        crs.write_scalar(&0_i32).expect("write crs");
        crs.new_attr::<i32>()
            .create("epsg_code")
            .expect("create epsg")
            .write_scalar(&4326_i32)
            .expect("write epsg");
        write_vlen(&crs, "grid_mapping_name", "latitude_longitude");
        let wkt = r#"GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]]"#;
        write_vlen(&crs, "crs_wkt", wkt);
        write_vlen(&crs, "spatial_ref", wkt);
        write_vlen(&crs, "GeoTransform", "9.75 0.5 0 88.75 0 -0.5");

        let cum = file
            .new_dataset_builder()
            .with_data(&Array3::from_shape_vec((2, 3, 2), vec![0.0_f32; 12]).expect("cum shape"))
            .create("cum_disp")
            .expect("create cum_disp");
        write_vlen(&cum, "units", "mm");
        write_vlen(&cum, "grid_mapping", "crs");

        let tc = file
            .new_dataset_builder()
            .with_data(
                &ndarray::Array2::from_shape_vec((3, 2), vec![0.9_f32; 6]).expect("tc shape"),
            )
            .create("temp_coh")
            .expect("create temp_coh");
        write_vlen(&tc, "units", "1");
        write_vlen(&tc, "grid_mapping", "crs");
    }
}
