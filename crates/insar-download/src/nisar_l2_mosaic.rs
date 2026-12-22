//! Seamless geogrid HDF5 mosaic engine for NISAR L2 products (`GSLC`, `GCOV`, `GUNW`, `GOFF`).
//!
//! Combines two or more same-pass adjacent-frame subset HDF5 files into ONE self-contained
//! NISAR-compliant HDF5 file on their exact aligned union coordinate grid:
//! - Selects the primary anchor frame deterministically by `(aoi_overlap_area_desc,
//!   valid_pixel_count_desc, frame_number_asc, granule_id_asc)` so the largest portion of
//!   the study area keeps its untouched native datum/phase.
//! - Serializes all raw `hdf5_sys` FFI calls with `hdf5_sys::LOCK` for thread safety.
//! - Traverses nested polarization/layer subgroups inheriting parent `xCoordinates`/`yCoordinates`.
//! - Preserves exact `complex32`/`complex64`/`complex128`, float, and integer values (never
//!   dropping valid `0.0`/`0` when no explicit `_FillValue` is declared), failing closed on
//!   unsupported 2D/3D raster dtypes.
//! - Strictly gates `GUNW` unwrapped-phase tie points on finite phase, high coherence
//!   (`coherenceMagnitude >= 0.5`), valid `connectedComponents > 0`, and minimum overlap count.
//! - Verifies every mosaicked dataset and coordinate axis before atomic rename from an
//!   exclusively created unique temp file (symlink & parent-escape safe).

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::f64::consts::PI;
use std::ffi::CString;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::raw::c_void;
use std::path::{Component, Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};

use hdf5::types::{FixedAscii, VarLenAscii, VarLenUnicode};
use hdf5::{File as H5File, Group as H5Group};
use hdf5_sys::h5a::{
    H5Aclose, H5Acreate2, H5Adelete, H5Aexists, H5Aget_space, H5Aget_type, H5Aopen, H5Aread,
    H5Awrite,
};
use hdf5_sys::h5d::{
    H5D_fill_value_t, H5Dclose, H5Dcreate2, H5Dget_create_plist, H5Dget_type, H5Dread, H5Dwrite,
};
use hdf5_sys::h5i::hid_t;
use hdf5_sys::h5p::{
    H5Pclose, H5Pcreate, H5Pfill_value_defined, H5Pget_fill_value, H5Pset_chunk, H5Pset_deflate,
    H5Pset_fill_value, H5P_CLS_DATASET_CREATE, H5P_DEFAULT,
};
use hdf5_sys::h5s::{
    H5S_class_t, H5Sclose, H5Screate, H5Screate_simple, H5Sget_simple_extent_npoints,
    H5Sget_simple_extent_type, H5S_ALL,
};
use hdf5_sys::h5t::{
    H5T_class_t, H5T_cset_t, H5T_str_t, H5Tclose, H5Tcopy, H5Tget_class, H5Tget_member_offset,
    H5Tget_member_type, H5Tget_nmembers, H5Tget_sign, H5Tget_size, H5Tis_variable_str, H5Treclaim,
    H5Tset_cset, H5Tset_size, H5Tset_strpad, H5T_C_S1, H5T_NATIVE_UCHAR, H5T_SGN_NONE,
    H5T_VARIABLE,
};
use insar_core::{
    canonical_nisar_mosaic_filename, canonical_nisar_mosaic_stem, format_nisar_frame_span_token,
    order_nisar_mosaic_anchors, NisarFrameAnchorMetrics,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::nisar_multilevel_subset::{
    copy_dataset_hyperslab_raw, copy_metadata_group_recursive, copy_object_attributes,
    detect_science_band, ensure_group_path, read_scalar_string, rebuild_dimension_scales,
    resolve_ancestor_projection_epsg, try_promote_no_clobber_once, unproject_xy_to_lonlat,
    write_fixed_ascii_list_with_source, write_scalar_string_preserving_kind,
    NoClobberPromoteOutcome,
};

const MAX_UNION_GRID_PIXELS: usize = 250_000_000;
const SPACING_REL_TOL: f64 = 1e-4;
const UNIFORM_AXIS_REL_TOL: f64 = 1e-3;
const PHASE_ALIGNMENT_PX_TOL: f64 = 0.01;
const GUNW_HIGH_COH_THRESHOLD: f64 = 0.5;
const GUNW_MIN_HIGH_COH_OVERLAP: usize = 10;
const GUNW_INTEGER_2PI_SNAP_TOL_RAD: f64 = 0.05;
const EXACT_AOI_CONTAINMENT_MAX_CELLS: usize = 250_000;

static TEMP_FILE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Typed errors returned when L2 mosaic inputs cannot be stitched safely.
#[derive(Clone, Debug, Error, PartialEq)]
pub enum NisarL2MosaicError {
    #[error("NISAR_MOSAIC_INSUFFICIENT_INPUTS: need at least 2 constituent subset HDF5 files, got {count}")]
    InsufficientInputs { count: usize },
    #[error("NISAR_MOSAIC_UNSUPPORTED_LEVEL: level '{level}' is not a geocoded L2 product")]
    UnsupportedLevel { level: String },
    #[error("NISAR_MOSAIC_MIXED_BAND_OR_LEVEL: expected {expected_band}/{expected_level}, got {actual_band}/{actual_level} in {path}")]
    MixedBandOrLevel {
        expected_band: String,
        expected_level: String,
        actual_band: String,
        actual_level: String,
        path: String,
    },
    #[error("NISAR_MOSAIC_INCOMPATIBLE_CRS: grid '{grid}' has EPSG:{primary_epsg} vs EPSG:{secondary_epsg}")]
    IncompatibleCrs {
        grid: String,
        primary_epsg: i64,
        secondary_epsg: i64,
    },
    #[error("NISAR_MOSAIC_INCOMPATIBLE_SPACING: grid '{grid}' axis '{axis}' spacing {primary_step} vs {secondary_step}")]
    IncompatibleGridSpacing {
        grid: String,
        axis: String,
        primary_step: f64,
        secondary_step: f64,
    },
    #[error("NISAR_MOSAIC_INCOMPATIBLE_GRID_PHASE: grid '{grid}' axis '{axis}' offset {offset_pixels:.4} px exceeds sub-pixel tolerance {tol}")]
    IncompatibleGridPhase {
        grid: String,
        axis: String,
        offset_pixels: f64,
        tol: f64,
    },
    #[error("NISAR_MOSAIC_INVALID_AXIS: grid '{grid}' axis '{axis}': {reason}")]
    InvalidAxis {
        grid: String,
        axis: String,
        reason: String,
    },
    #[error("NISAR_MOSAIC_GRID_TOO_LARGE: grid '{grid}' union shape ({ny}, {nx}) exceeds pixel cap {cap}")]
    GridTooLarge {
        grid: String,
        ny: usize,
        nx: usize,
        cap: usize,
    },
    #[error("NISAR_MOSAIC_UNSUPPORTED_DTYPE: dataset '{dataset}' has unsupported raster dtype ({reason})")]
    UnsupportedDatasetType { dataset: String, reason: String },
    #[error("NISAR_MOSAIC_INSUFFICIENT_GUNW_TIE_POINTS: dataset '{dataset}' found {found} valid high-coherence tie pixels, need >= {required}")]
    InsufficientGunwTiePoints {
        dataset: String,
        found: usize,
        required: usize,
    },
    #[error("NISAR_MOSAIC_MISSING_GUNW_QUALITY_LAYER: dataset '{dataset}' missing required quality layer '{missing_layer}'")]
    MissingGunwQualityLayer {
        dataset: String,
        missing_layer: String,
    },
    #[error("NISAR_MOSAIC_DISCONNECTED_FRAME: grid '{grid}' frame {frame_number} has no valid overlap with the anchor component")]
    DisconnectedFrame { grid: String, frame_number: u32 },
    #[error("NISAR_MOSAIC_INCONSISTENT_RASTER_SCHEMA: dataset '{dataset}': {reason}")]
    InconsistentRasterSchema { dataset: String, reason: String },
    #[error("NISAR_MOSAIC_NO_COMMON_GRIDS: no geocoded grid containers with xCoordinates/yCoordinates found")]
    NoCommonGrids,
    #[error("NISAR_MOSAIC_UNSAFE_PATH: {0}")]
    UnsafePath(String),
    #[error("NISAR_MOSAIC_IO_FAILED: {0}")]
    Io(String),
}

impl NisarL2MosaicError {
    /// Returns true for geogrid or phase-tie failures where keeping separate
    /// per-frame `_SUBSET.h5` files is the safe scientific fallback.
    pub const fn is_geogrid_incompatibility(&self) -> bool {
        matches!(
            self,
            Self::IncompatibleCrs { .. }
                | Self::IncompatibleGridSpacing { .. }
                | Self::IncompatibleGridPhase { .. }
                | Self::GridTooLarge { .. }
                | Self::InsufficientGunwTiePoints { .. }
                | Self::MissingGunwQualityLayer { .. }
                | Self::DisconnectedFrame { .. }
                | Self::InconsistentRasterSchema { .. }
                | Self::UnsupportedDatasetType { .. }
        )
    }
}

/// Request describing one same-pass adjacent-frame L2 mosaic operation.
#[derive(Clone, Debug)]
pub struct NisarL2MosaicRequest {
    /// Ordered constituent subset HDF5 paths (ascending frame order).
    pub input_paths: Vec<PathBuf>,
    /// Product level (`GSLC`, `GCOV`, `GUNW`, `GOFF`).
    pub product_level: String,
    /// Band hint (`L` or `S`).
    pub band: String,
    /// Frame numbers corresponding to `input_paths` (if empty, inferred from HDF5 `frameNumber`).
    pub frame_numbers: Vec<u32>,
    /// Source granule IDs corresponding to `input_paths` (if empty, inferred from HDF5 `granuleId`).
    pub source_granule_ids: Vec<String>,
    /// Optional WGS84 AOI bbox `[west, south, east, north]` used to choose the primary anchor frame.
    pub aoi_bbox_wgs84: Option<[f64; 4]>,
    /// Directory where the canonical mosaic HDF5 will be written.
    pub output_dir: PathBuf,
    /// Optional explicit output filename (if None, derived via `canonical_nisar_mosaic_filename`).
    pub output_filename: Option<String>,
}

/// Recorded overlap diagnostics for one mosaicked layer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MosaicOverlapStats {
    pub dataset_path: String,
    pub overlap_pixels: usize,
    pub valid_pixels_written: usize,
    pub max_abs_diff: f64,
}

/// Recorded unwrapped-phase alignment applied to one secondary `GUNW` frame.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GunwPhaseOffsetRecord {
    pub dataset_path: String,
    pub secondary_frame_index: usize,
    pub applied_offset_rad: f64,
    pub integer_cycles: i64,
    pub overlap_pixel_count: usize,
    pub high_coherence_used: bool,
    pub median_residual_rad: f64,
    /// `"integer_2pi"`, `"continuous_constant"`, or `"none"`.
    pub offset_mode: String,
}

/// Successful output summary of a seamless L2 HDF5 mosaic.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NisarL2MosaicResult {
    pub output_path: PathBuf,
    pub output_filename: String,
    pub output_bytes: u64,
    pub band: String,
    pub product_level: String,
    pub frame_numbers: Vec<u32>,
    pub frame_span_token: String,
    pub primary_anchor_frame: u32,
    pub primary_anchor_granule_id: String,
    pub anchor_selection_reason: String,
    pub merged_epsg: i64,
    pub primary_grid_shape: [usize; 2],
    pub bounding_polygon_wkt: Option<String>,
    pub datasets_mosaicked: Vec<String>,
    pub overlap_stats: Vec<MosaicOverlapStats>,
    pub gunw_phase_offsets: Vec<GunwPhaseOffsetRecord>,
}

#[derive(Clone, Debug)]
struct FrameGridInfo {
    frame_idx: usize,
    x: Vec<f64>,
    y: Vec<f64>,
    dx: f64,
    dy: f64,
    epsg: i64,
}

#[derive(Clone, Debug)]
struct FramePlacement {
    frame_idx: usize,
    row_offset: usize,
    col_offset: usize,
    ny: usize,
    nx: usize,
}

#[derive(Clone, Debug)]
struct MergedGridPlan {
    /// Relative path inside `/science/{BAND}/{LEVEL}/grids/{freq}` (empty string for freq root).
    rel_container: String,
    epsg: i64,
    projection_rel: String,
    merged_x: Vec<f64>,
    merged_y: Vec<f64>,
    dx: f64,
    dy: f64,
    /// Per-frame placement ordered with primary anchor frame at index 0.
    placements: Vec<FramePlacement>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScalarKind {
    Complex32,
    Complex64,
    Complex128,
    F32,
    F64,
    U8,
    I8,
    U16,
    I16,
    U32,
    I32,
    U64,
    I64,
}

impl ScalarKind {
    pub(crate) fn elem_size(self) -> usize {
        match self {
            Self::U8 | Self::I8 => 1,
            Self::U16 | Self::I16 => 2,
            Self::Complex32 | Self::F32 | Self::U32 | Self::I32 => 4,
            Self::Complex64 | Self::F64 | Self::U64 | Self::I64 => 8,
            Self::Complex128 => 16,
        }
    }

    pub(crate) fn is_integer(self) -> bool {
        matches!(
            self,
            Self::U8
                | Self::I8
                | Self::U16
                | Self::I16
                | Self::U32
                | Self::I32
                | Self::U64
                | Self::I64
        )
    }

    pub(crate) fn is_complex(self) -> bool {
        matches!(self, Self::Complex32 | Self::Complex64 | Self::Complex128)
    }
}

pub(crate) struct PartGuard {
    path: PathBuf,
    armed: bool,
}

impl PartGuard {
    pub(crate) fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    pub(crate) fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for PartGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

pub(crate) fn validate_safe_filename(name: &str) -> Result<(), String> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err("empty or NUL-containing filename".to_owned());
    }
    let p = Path::new(trimmed);
    let mut comps = p.components();
    match (comps.next(), comps.next()) {
        (Some(Component::Normal(_)), None) => Ok(()),
        _ => Err(format!("unsafe filename '{trimmed}'")),
    }
}

pub(crate) fn validate_safe_output_dir(dir: &Path) -> Result<(), String> {
    if dir.as_os_str().is_empty() {
        return Err("output_dir is empty".to_owned());
    }
    if dir.to_string_lossy().contains('\0') {
        return Err("output_dir contains NUL byte".to_owned());
    }
    if dir.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err("output_dir must not contain '..' parent traversal".to_owned());
    }
    if let Ok(meta) = fs::symlink_metadata(dir) {
        if meta.file_type().is_symlink() {
            return Err(format!(
                "output_dir '{}' must not be a symlink",
                dir.display()
            ));
        }
        if !meta.is_dir() {
            return Err(format!("output_dir '{}' is not a directory", dir.display()));
        }
    }
    Ok(())
}

pub(crate) fn ensure_real_dir(dir: &Path) -> Result<(), String> {
    validate_safe_output_dir(dir)?;
    if !dir.exists() {
        fs::create_dir_all(dir)
            .map_err(|err| format!("create output_dir '{}' failed: {err}", dir.display()))?;
    }
    let meta = fs::symlink_metadata(dir)
        .map_err(|err| format!("stat output_dir '{}' failed: {err}", dir.display()))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(format!(
            "output_dir '{}' is not a real directory",
            dir.display()
        ));
    }
    Ok(())
}

pub(crate) fn unique_nonce_hex(label: &str, seq: u64) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut hasher = Sha256::new();
    hasher.update(label.as_bytes());
    hasher.update(std::process::id().to_le_bytes());
    hasher.update(seq.to_le_bytes());
    hasher.update(nanos.to_le_bytes());
    let digest = hasher.finalize();
    digest[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>()
}

fn create_exclusive_temp_file(dir: &Path, label: &str) -> Result<(PathBuf, File), String> {
    ensure_real_dir(dir)?;
    let pid = std::process::id();
    for _ in 0..64 {
        let seq = TEMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
        let nonce = unique_nonce_hex(label, seq);
        let name = format!(".eostage_{label}_{pid}_{seq}_{nonce}.part");
        validate_safe_filename(&name)?;
        let candidate = dir.join(name);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((candidate, file)),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(format!(
                    "exclusive temp file create failed ({}): {err}",
                    candidate.display()
                ))
            }
        }
    }
    Err("exhausted unique temporary file names".to_owned())
}

pub(crate) fn verify_regular_non_symlink(path: &Path) -> Result<fs::Metadata, String> {
    let meta = fs::symlink_metadata(path)
        .map_err(|err| format!("stat '{}' failed: {err}", path.display()))?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(format!(
            "'{}' is not a regular non-symlink file",
            path.display()
        ));
    }
    Ok(meta)
}

fn placements_overlap(a: &FramePlacement, b: &FramePlacement) -> bool {
    let a_r_end = a.row_offset.saturating_add(a.ny);
    let b_r_end = b.row_offset.saturating_add(b.ny);
    let a_c_end = a.col_offset.saturating_add(a.nx);
    let b_c_end = b.col_offset.saturating_add(b.nx);
    a.row_offset < b_r_end
        && b.row_offset < a_r_end
        && a.col_offset < b_c_end
        && b.col_offset < a_c_end
}

/// Orders placements in connected-overlap BFS order starting from the highest-ranked
/// anchor frame. Frontier ties are broken by the same strict deterministic anchor rank.
/// Fails closed with `DisconnectedFrame` if any frame has no overlap path to the anchor.
fn order_placements_bfs(
    placements: &[FramePlacement],
    rank_of_frame: &BTreeMap<usize, usize>,
    frame_numbers: &[u32],
    grid_label: &str,
) -> Result<Vec<FramePlacement>, NisarL2MosaicError> {
    if placements.len() <= 1 {
        return Ok(placements.to_vec());
    }
    let rank = |p: &FramePlacement| -> usize {
        rank_of_frame
            .get(&p.frame_idx)
            .copied()
            .unwrap_or(usize::MAX)
    };
    let mut remaining: Vec<FramePlacement> = placements.to_vec();
    remaining.sort_by_key(|p| rank(p));

    let mut ordered: Vec<FramePlacement> = Vec::with_capacity(remaining.len());
    ordered.push(remaining.remove(0));

    while !remaining.is_empty() {
        let next_pos = remaining.iter().position(|cand| {
            ordered
                .iter()
                .any(|placed| placements_overlap(placed, cand))
        });
        let Some(idx) = next_pos else {
            let disc = &remaining[0];
            return Err(NisarL2MosaicError::DisconnectedFrame {
                grid: grid_label.to_owned(),
                frame_number: frame_numbers.get(disc.frame_idx).copied().unwrap_or(0),
            });
        };
        ordered.push(remaining.remove(idx));
    }

    Ok(ordered)
}

pub(crate) fn check_target_not_symlink(target: &Path) -> Result<(), String> {
    match fs::symlink_metadata(target) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                Err(format!(
                    "target '{}' is a symlink; refusing to replace",
                    target.display()
                ))
            } else if !meta.is_file() {
                Err(format!(
                    "target '{}' is not a regular file; refusing to replace",
                    target.display()
                ))
            } else {
                Ok(())
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("stat target '{}' failed: {err}", target.display())),
    }
}

fn is_l2_geocoded_level(level: &str) -> bool {
    matches!(
        level.trim().to_ascii_uppercase().as_str(),
        "GSLC" | "GCOV" | "GUNW" | "GOFF"
    )
}

/// Decodes IEEE-754 binary16 (half float) to `f32` strictly for validity and overlap diagnostics.
pub(crate) fn f16_bits_to_f32(bits: u16) -> f32 {
    let sign = ((bits & 0x8000) as u32) << 16;
    let exp = (bits >> 10) & 0x1f;
    let frac = bits & 0x03ff;
    let out_bits = if exp == 0 {
        if frac == 0 {
            sign
        } else {
            let mut m = frac as u32;
            let mut e: i32 = -14;
            while (m & 0x0400) == 0 {
                m <<= 1;
                e -= 1;
            }
            m &= 0x03ff;
            sign | (((e + 127) as u32) << 23) | (m << 13)
        }
    } else if exp == 0x1f {
        if frac == 0 {
            sign | 0x7f80_0000
        } else {
            sign | 0x7fc0_0000 | ((frac as u32) << 13)
        }
    } else {
        sign | (((exp as i32 - 15 + 127) as u32) << 23) | ((frac as u32) << 13)
    };
    f32::from_bits(out_bits)
}

pub(crate) fn classify_dataset_scalar_kind(ds: &hdf5::Dataset) -> Option<ScalarKind> {
    let _h5_lock = hdf5_sys::LOCK.lock();
    unsafe {
        let tid = H5Dget_type(ds.id());
        if tid < 0 {
            return None;
        }
        let class = H5Tget_class(tid);
        let size = H5Tget_size(tid);
        let result = match class {
            H5T_class_t::H5T_FLOAT => match size {
                4 => Some(ScalarKind::F32),
                8 => Some(ScalarKind::F64),
                _ => None,
            },
            H5T_class_t::H5T_INTEGER => {
                let signed = H5Tget_sign(tid) != H5T_SGN_NONE;
                match (size, signed) {
                    (1, false) => Some(ScalarKind::U8),
                    (1, true) => Some(ScalarKind::I8),
                    (2, false) => Some(ScalarKind::U16),
                    (2, true) => Some(ScalarKind::I16),
                    (4, false) => Some(ScalarKind::U32),
                    (4, true) => Some(ScalarKind::I32),
                    (8, false) => Some(ScalarKind::U64),
                    (8, true) => Some(ScalarKind::I64),
                    _ => None,
                }
            }
            H5T_class_t::H5T_COMPOUND => {
                let nmembers = H5Tget_nmembers(tid);
                if nmembers == 2 {
                    let t0 = H5Tget_member_type(tid, 0);
                    let t1 = H5Tget_member_type(tid, 1);
                    let ok = if t0 >= 0 && t1 >= 0 {
                        let c0 = H5Tget_class(t0);
                        let c1 = H5Tget_class(t1);
                        let s0 = H5Tget_size(t0);
                        let s1 = H5Tget_size(t1);
                        let o0 = H5Tget_member_offset(tid, 0);
                        let o1 = H5Tget_member_offset(tid, 1);
                        if c0 == H5T_class_t::H5T_FLOAT
                            && c1 == H5T_class_t::H5T_FLOAT
                            && s0 == s1
                            && o0 == 0
                            && o1 == s0
                            && size == 2 * s0
                        {
                            match s0 {
                                2 => Some(ScalarKind::Complex32),
                                4 => Some(ScalarKind::Complex64),
                                8 => Some(ScalarKind::Complex128),
                                _ => None,
                            }
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    if t0 >= 0 {
                        H5Tclose(t0);
                    }
                    if t1 >= 0 {
                        H5Tclose(t1);
                    }
                    ok
                } else {
                    None
                }
            }
            _ => None,
        };
        H5Tclose(tid);
        result
    }
}

pub(crate) fn read_dataset_raw_bytes(
    ds: &hdf5::Dataset,
) -> Result<(Vec<usize>, Vec<u8>, ScalarKind), String> {
    let shape = ds.shape();
    let kind = classify_dataset_scalar_kind(ds)
        .ok_or_else(|| format!("NISAR_MOSAIC_UNSUPPORTED_DTYPE: {}", ds.name()))?;
    let npoints = shape
        .iter()
        .try_fold(1usize, |acc, &d| acc.checked_mul(d))
        .ok_or_else(|| "NISAR_MOSAIC_SHAPE_OVERFLOW".to_owned())?;
    let byte_len = npoints
        .checked_mul(kind.elem_size())
        .ok_or_else(|| "NISAR_MOSAIC_BYTE_OVERFLOW".to_owned())?;
    let mut buf = vec![0u8; byte_len];
    let _h5_lock = hdf5_sys::LOCK.lock();
    unsafe {
        let tid = H5Dget_type(ds.id());
        if tid < 0 {
            return Err("NISAR_MOSAIC_H5DGET_TYPE_FAILED".to_owned());
        }
        let native = H5Tcopy(tid);
        H5Tclose(tid);
        if native < 0 {
            return Err("NISAR_MOSAIC_H5TCOPY_FAILED".to_owned());
        }
        let status = H5Dread(
            ds.id(),
            native,
            H5S_ALL,
            H5S_ALL,
            H5P_DEFAULT,
            buf.as_mut_ptr() as *mut c_void,
        );
        H5Tclose(native);
        if status < 0 {
            return Err("NISAR_MOSAIC_H5DREAD_FAILED".to_owned());
        }
    }
    Ok((shape, buf, kind))
}

fn narrow_f64_fill_to_f32(val: f64) -> Option<f32> {
    if val.is_finite() && val.abs() > f64::from(f32::MAX) {
        return None;
    }
    let narrowed = val as f32;
    if val.is_finite() && !narrowed.is_finite() {
        return None;
    }
    if val != 0.0 && narrowed == 0.0 {
        return None;
    }
    Some(narrowed)
}

fn encode_integer_fill_checked(value: i128, kind: ScalarKind) -> Option<Vec<u8>> {
    match kind {
        ScalarKind::U8 => u8::try_from(value).ok().map(|v| v.to_ne_bytes().to_vec()),
        ScalarKind::I8 => i8::try_from(value).ok().map(|v| v.to_ne_bytes().to_vec()),
        ScalarKind::U16 => u16::try_from(value).ok().map(|v| v.to_ne_bytes().to_vec()),
        ScalarKind::I16 => i16::try_from(value).ok().map(|v| v.to_ne_bytes().to_vec()),
        ScalarKind::U32 => u32::try_from(value).ok().map(|v| v.to_ne_bytes().to_vec()),
        ScalarKind::I32 => i32::try_from(value).ok().map(|v| v.to_ne_bytes().to_vec()),
        ScalarKind::U64 => u64::try_from(value).ok().map(|v| v.to_ne_bytes().to_vec()),
        ScalarKind::I64 => i64::try_from(value).ok().map(|v| v.to_ne_bytes().to_vec()),
        _ => None,
    }
}

/// Reads an EXPLICIT scalar/1-element fill value from either the `_FillValue` attribute
/// or `H5D_FILL_VALUE_USER_DEFINED`. Validates dataspace extent == 1 before calling `H5Aread`
/// so multi-element attributes can never overflow. For integer and float datasets, converts
/// scalar attributes of any compatible width (e.g. NASA `GUNW` `connectedComponents` `uint16`
/// carrying an `int64` `_FillValue = 65535`) with strict range checks preventing truncation
/// or wraparound.
pub(crate) fn read_explicit_fill_bytes(
    src_ds: &hdf5::Dataset,
    kind: ScalarKind,
) -> Option<Vec<u8>> {
    let elem_size = kind.elem_size();
    let cname = CString::new("_FillValue").ok()?;
    let _h5_lock = hdf5_sys::LOCK.lock();
    unsafe {
        if H5Aexists(src_ds.id(), cname.as_ptr()) > 0 {
            let aid = hdf5_sys::h5a::H5Aopen(src_ds.id(), cname.as_ptr(), H5P_DEFAULT);
            if aid >= 0 {
                let space_id = H5Aget_space(aid);
                let is_single_elem = if space_id >= 0 {
                    let sclass = H5Sget_simple_extent_type(space_id);
                    let ok = match sclass {
                        H5S_class_t::H5S_SCALAR => true,
                        H5S_class_t::H5S_SIMPLE => H5Sget_simple_extent_npoints(space_id) == 1,
                        _ => false,
                    };
                    H5Sclose(space_id);
                    ok
                } else {
                    false
                };
                let attr_tid = H5Aget_type(aid);
                let ds_tid = H5Dget_type(src_ds.id());
                let converted_fill: Option<Vec<u8>> =
                    if is_single_elem && attr_tid >= 0 && ds_tid >= 0 {
                        let attr_class = H5Tget_class(attr_tid);
                        let ds_class = H5Tget_class(ds_tid);
                        let attr_size = H5Tget_size(attr_tid);
                        if kind.is_integer()
                            && attr_class == H5T_class_t::H5T_INTEGER
                            && (1..=8).contains(&attr_size)
                        {
                            if H5Tget_sign(attr_tid) == H5T_SGN_NONE {
                                let mut val = 0u64;
                                let rc = H5Aread(
                                    aid,
                                    *hdf5_sys::h5t::H5T_NATIVE_UINT64,
                                    (&mut val as *mut u64) as *mut c_void,
                                );
                                if rc >= 0 {
                                    encode_integer_fill_checked(i128::from(val), kind)
                                } else {
                                    None
                                }
                            } else {
                                let mut val = 0i64;
                                let rc = H5Aread(
                                    aid,
                                    *hdf5_sys::h5t::H5T_NATIVE_INT64,
                                    (&mut val as *mut i64) as *mut c_void,
                                );
                                if rc >= 0 {
                                    encode_integer_fill_checked(i128::from(val), kind)
                                } else {
                                    None
                                }
                            }
                        } else if matches!(kind, ScalarKind::F32 | ScalarKind::F64)
                            && attr_class == H5T_class_t::H5T_FLOAT
                            && (1..=8).contains(&attr_size)
                        {
                            let mut val = 0.0f64;
                            let rc = H5Aread(
                                aid,
                                *hdf5_sys::h5t::H5T_NATIVE_DOUBLE,
                                (&mut val as *mut f64) as *mut c_void,
                            );
                            if rc >= 0 {
                                match kind {
                                    ScalarKind::F64 => Some(val.to_ne_bytes().to_vec()),
                                    ScalarKind::F32 => narrow_f64_fill_to_f32(val)
                                        .map(|f| f.to_ne_bytes().to_vec()),
                                    _ => None,
                                }
                            } else {
                                None
                            }
                        } else if attr_class == ds_class
                            && attr_size == elem_size
                            && H5Tget_size(ds_tid) == elem_size
                        {
                            let mut fill = vec![0u8; elem_size];
                            let rc = H5Aread(aid, ds_tid, fill.as_mut_ptr() as *mut c_void);
                            if rc >= 0 {
                                Some(fill)
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                if attr_tid >= 0 {
                    H5Tclose(attr_tid);
                }
                if ds_tid >= 0 {
                    H5Tclose(ds_tid);
                }
                H5Aclose(aid);
                if converted_fill.is_some() {
                    return converted_fill;
                }
            }
        }

        let dcpl = H5Dget_create_plist(src_ds.id());
        if dcpl < 0 {
            return None;
        }
        let mut status = H5D_fill_value_t::H5D_FILL_VALUE_UNDEFINED;
        let def_rc = H5Pfill_value_defined(dcpl, &mut status);
        let result = if def_rc >= 0 && status == H5D_fill_value_t::H5D_FILL_VALUE_USER_DEFINED {
            let tid = H5Dget_type(src_ds.id());
            if tid >= 0 {
                let mut fill = vec![0u8; elem_size];
                let get_rc = H5Pget_fill_value(dcpl, tid, fill.as_mut_ptr() as *mut c_void);
                H5Tclose(tid);
                if get_rc >= 0 {
                    Some(fill)
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };
        H5Pclose(dcpl);
        result
    }
}

pub(crate) fn default_buffer_init_bytes(kind: ScalarKind, explicit_fill: Option<&[u8]>) -> Vec<u8> {
    if let Some(fill) = explicit_fill {
        if fill.len() == kind.elem_size() {
            return fill.to_vec();
        }
    }
    match kind {
        ScalarKind::Complex32 => {
            // IEEE-754 binary16 quiet NaN pair (0x7e00, 0x7e00).
            let qnan: u16 = 0x7e00;
            let mut v = Vec::with_capacity(4);
            v.extend_from_slice(&qnan.to_ne_bytes());
            v.extend_from_slice(&qnan.to_ne_bytes());
            v
        }
        ScalarKind::Complex64 => {
            let mut v = Vec::with_capacity(8);
            v.extend_from_slice(&f32::NAN.to_ne_bytes());
            v.extend_from_slice(&f32::NAN.to_ne_bytes());
            v
        }
        ScalarKind::Complex128 => {
            let mut v = Vec::with_capacity(16);
            v.extend_from_slice(&f64::NAN.to_ne_bytes());
            v.extend_from_slice(&f64::NAN.to_ne_bytes());
            v
        }
        ScalarKind::F32 => f32::NAN.to_ne_bytes().to_vec(),
        ScalarKind::F64 => f64::NAN.to_ne_bytes().to_vec(),
        ScalarKind::U8 | ScalarKind::I8 => vec![0u8; 1],
        ScalarKind::U16 | ScalarKind::I16 => vec![0u8; 2],
        ScalarKind::U32 | ScalarKind::I32 => vec![0u8; 4],
        ScalarKind::U64 | ScalarKind::I64 => vec![0u8; 8],
    }
}

pub(crate) fn write_dataset_raw_bytes(
    src_ds: &hdf5::Dataset,
    dst_parent: &H5Group,
    name: &str,
    shape: &[usize],
    data: &[u8],
    explicit_fill: Option<&[u8]>,
) -> Result<(), String> {
    let cname = CString::new(name).map_err(|_| "NISAR_MOSAIC_INVALID_NAME".to_owned())?;
    let dims: Vec<u64> = shape.iter().map(|&d| d as u64).collect();
    let max_dims = dims.clone();
    let attrs = src_ds.attr_names().unwrap_or_default();

    let dset_id = {
        let _h5_lock = hdf5_sys::LOCK.lock();
        unsafe {
            let src_tid = H5Dget_type(src_ds.id());
            if src_tid < 0 {
                return Err(format!("NISAR_MOSAIC_H5DGET_TYPE_FAILED ({name})"));
            }
            let dst_tid = H5Tcopy(src_tid);
            H5Tclose(src_tid);
            if dst_tid < 0 {
                return Err(format!("NISAR_MOSAIC_H5TCOPY_FAILED ({name})"));
            }

            let space_id = H5Screate_simple(dims.len() as i32, dims.as_ptr(), max_dims.as_ptr());
            if space_id < 0 {
                H5Tclose(dst_tid);
                return Err(format!("NISAR_MOSAIC_H5SCREATE_FAILED ({name})"));
            }

            let dcpl = H5Pcreate(*H5P_CLS_DATASET_CREATE);
            if dcpl >= 0 {
                if dims.len() >= 2 && dims.iter().all(|&d| d > 0) {
                    let mut chunk: Vec<u64> = dims.iter().map(|&d| d.min(512)).collect();
                    if dims.len() == 3 {
                        chunk[0] = 1;
                    }
                    let _ = H5Pset_chunk(dcpl, chunk.len() as i32, chunk.as_ptr());
                    let _ = H5Pset_deflate(dcpl, 4);
                }
                if let Some(fill) = explicit_fill {
                    let _ = H5Pset_fill_value(dcpl, dst_tid, fill.as_ptr() as *const c_void);
                }
            }

            let did: hid_t = H5Dcreate2(
                dst_parent.id(),
                cname.as_ptr(),
                dst_tid,
                space_id,
                H5P_DEFAULT,
                if dcpl >= 0 { dcpl } else { H5P_DEFAULT },
                H5P_DEFAULT,
            );
            if did < 0 {
                if dcpl >= 0 {
                    H5Pclose(dcpl);
                }
                H5Sclose(space_id);
                H5Tclose(dst_tid);
                return Err(format!("NISAR_MOSAIC_H5DCREATE_FAILED ({name})"));
            }

            let write_rc = H5Dwrite(
                did,
                dst_tid,
                H5S_ALL,
                H5S_ALL,
                H5P_DEFAULT,
                data.as_ptr() as *const c_void,
            );
            if dcpl >= 0 {
                H5Pclose(dcpl);
            }
            H5Sclose(space_id);
            H5Tclose(dst_tid);
            if write_rc < 0 {
                H5Dclose(did);
                return Err(format!("NISAR_MOSAIC_H5DWRITE_FAILED ({name})"));
            }
            did
        }
    };

    // Copy attributes outside hdf5_sys::LOCK so high-level helper calls cannot self-deadlock.
    if !attrs.is_empty() {
        let _ = copy_object_attributes(src_ds.id(), dset_id, &attrs, true);
    }
    let _h5_lock = hdf5_sys::LOCK.lock();
    unsafe {
        H5Dclose(dset_id);
    }
    Ok(())
}

pub(crate) fn read_f64_1d(group: &H5Group, name: &str) -> Result<Vec<f64>, String> {
    let ds = group
        .dataset(name)
        .map_err(|err| format!("NISAR_MOSAIC_AXIS_MISSING ({name}): {err}"))?;
    let shape = ds.shape();
    if shape.len() != 1 || shape[0] == 0 {
        return Err(format!("NISAR_MOSAIC_AXIS_BAD_SHAPE ({name}): {shape:?}"));
    }
    ds.read_raw::<f64>()
        .map_err(|err| format!("NISAR_MOSAIC_AXIS_READ_FAILED ({name}): {err}"))
}

pub(crate) fn write_f64_1d_with_source(
    src_ds: &hdf5::Dataset,
    dst_group: &H5Group,
    name: &str,
    values: &[f64],
) -> Result<(), String> {
    let ds = dst_group
        .new_dataset::<f64>()
        .shape([values.len()])
        .create(name)
        .map_err(|err| format!("NISAR_MOSAIC_AXIS_CREATE_FAILED ({name}): {err}"))?;
    ds.write_raw(values)
        .map_err(|err| format!("NISAR_MOSAIC_AXIS_WRITE_FAILED ({name}): {err}"))?;
    if let Ok(attrs) = src_ds.attr_names() {
        copy_object_attributes(src_ds.id(), ds.id(), &attrs, true)?;
    }
    Ok(())
}

fn write_u32_1d(dst_group: &H5Group, name: &str, values: &[u32]) -> Result<(), String> {
    let ds = dst_group
        .new_dataset::<u32>()
        .shape([values.len()])
        .create(name)
        .map_err(|err| format!("NISAR_MOSAIC_DS_CREATE_FAILED ({name}): {err}"))?;
    ds.write_raw(values)
        .map_err(|err| format!("NISAR_MOSAIC_DS_WRITE_FAILED ({name}): {err}"))?;
    Ok(())
}

pub(crate) fn write_str_attr(obj_id: hid_t, name: &str, value: &str) -> Result<(), String> {
    let cname = CString::new(name).map_err(|_| "INVALID_ATTR_NAME".to_owned())?;
    let cval = CString::new(value.replace('\0', " ")).unwrap_or_default();
    let _h5_lock = hdf5_sys::LOCK.lock();
    unsafe {
        if H5Aexists(obj_id, cname.as_ptr()) > 0 {
            let _ = H5Adelete(obj_id, cname.as_ptr());
        }
        let tid = H5Tcopy(*H5T_C_S1);
        if tid < 0 {
            return Err(format!("H5TCOPY_ATTR_FAILED ({name})"));
        }
        let len = cval.as_bytes().len().max(1);
        let _ = H5Tset_size(tid, len);
        let _ = H5Tset_strpad(tid, H5T_str_t::H5T_STR_NULLPAD);
        let _ = H5Tset_cset(tid, H5T_cset_t::H5T_CSET_UTF8);
        let sid = H5Screate(H5S_class_t::H5S_SCALAR);
        let aid = H5Acreate2(obj_id, cname.as_ptr(), tid, sid, H5P_DEFAULT, H5P_DEFAULT);
        if aid >= 0 {
            let mut bytes = cval.as_bytes().to_vec();
            if bytes.is_empty() {
                bytes.push(b' ');
            }
            let _ = H5Awrite(aid, tid, bytes.as_ptr() as *const c_void);
            H5Aclose(aid);
        }
        H5Sclose(sid);
        H5Tclose(tid);
    }
    Ok(())
}

fn read_str_attr(obj_id: hid_t, name: &str) -> Option<String> {
    let cname = CString::new(name).ok()?;
    let _h5_lock = hdf5_sys::LOCK.lock();
    unsafe {
        if H5Aexists(obj_id, cname.as_ptr()) <= 0 {
            return None;
        }
        let aid = H5Aopen(obj_id, cname.as_ptr(), H5P_DEFAULT);
        if aid < 0 {
            return None;
        }
        let tid = H5Aget_type(aid);
        if tid < 0 {
            H5Aclose(aid);
            return None;
        }
        let result = if H5Tget_class(tid) == H5T_class_t::H5T_STRING {
            if H5Tis_variable_str(tid) > 0 {
                let mut ptr: *mut std::os::raw::c_char = std::ptr::null_mut();
                let mem_tid = H5Tcopy(*H5T_C_S1);
                if mem_tid >= 0 {
                    let _ = H5Tset_size(mem_tid, H5T_VARIABLE);
                    let _ = H5Tset_cset(mem_tid, H5T_cset_t::H5T_CSET_UTF8);
                    let rc = H5Aread(
                        aid,
                        mem_tid,
                        (&mut ptr as *mut *mut std::os::raw::c_char) as *mut c_void,
                    );
                    let parsed = if rc >= 0 && !ptr.is_null() {
                        std::ffi::CStr::from_ptr(ptr)
                            .to_str()
                            .ok()
                            .map(|v| v.trim_end_matches('\0').trim().to_owned())
                    } else {
                        None
                    };
                    if rc >= 0 && !ptr.is_null() {
                        let sid = H5Aget_space(aid);
                        if sid >= 0 {
                            let _ = H5Treclaim(
                                mem_tid,
                                sid,
                                H5P_DEFAULT,
                                (&mut ptr as *mut *mut std::os::raw::c_char) as *mut c_void,
                            );
                            H5Sclose(sid);
                        }
                    }
                    H5Tclose(mem_tid);
                    parsed
                } else {
                    None
                }
            } else {
                let size = H5Tget_size(tid);
                if size > 0 && size <= 65_536 {
                    let mut buf = vec![0u8; size];
                    let rc = H5Aread(aid, tid, buf.as_mut_ptr() as *mut c_void);
                    if rc >= 0 {
                        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
                        std::str::from_utf8(&buf[..end])
                            .ok()
                            .map(|v| v.trim().to_owned())
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
        } else {
            None
        };
        H5Tclose(tid);
        H5Aclose(aid);
        result
    }
}

fn canonicalize_bbox_for_identity(bbox: [f64; 4]) -> [String; 4] {
    let [west, south, east, north] = bbox;
    let norm = |v: f64| {
        if !v.is_finite() {
            "nan".to_owned()
        } else {
            let clean = if v == 0.0 { 0.0 } else { v };
            format!("{clean:.6}")
        }
    };
    [
        norm(west.min(east)),
        norm(south.min(north)),
        norm(west.max(east)),
        norm(south.max(north)),
    ]
}

struct MosaicIdentityInput<'a> {
    product_level: &'a str,
    band: &'a str,
    sorted_frames: &'a [u32],
    source_granule_ids: &'a [String],
    aoi_bbox_wgs84: Option<[f64; 4]>,
    merged_epsg: Option<i64>,
    datasets_mosaicked: &'a [String],
    axis_checks: &'a [(String, usize, f64, f64)],
}

fn compute_mosaic_identity_digest(input: &MosaicIdentityInput<'_>) -> String {
    let mut sorted_granules = input.source_granule_ids.to_vec();
    sorted_granules.sort();
    let mut sorted_datasets = input.datasets_mosaicked.to_vec();
    sorted_datasets.sort();
    sorted_datasets.dedup();
    let mut sorted_axes: Vec<(String, usize, String, String)> = input
        .axis_checks
        .iter()
        .map(|(path, len, first, last)| {
            let f = if *first == 0.0 { 0.0 } else { *first };
            let l = if *last == 0.0 { 0.0 } else { *last };
            (path.clone(), *len, format!("{f:.6}"), format!("{l:.6}"))
        })
        .collect();
    sorted_axes.sort();
    let payload = serde_json::json!({
        "schema_version": 1,
        "product_level": input.product_level,
        "band": input.band,
        "frames": input.sorted_frames,
        "source_granules": sorted_granules,
        "aoi_bbox_wgs84": input.aoi_bbox_wgs84.map(canonicalize_bbox_for_identity),
        "merged_epsg": input.merged_epsg,
        "datasets": sorted_datasets,
        "axes": sorted_axes,
    });
    let bytes = serde_json::to_vec(&payload).unwrap_or_default();
    format!("{:x}", Sha256::digest(bytes))
}

fn derive_mosaic_collision_filename(
    base_filename: &str,
    digest_hex: &str,
    attempt: Option<usize>,
) -> String {
    const MAX_MOSAIC_STEM_LEN: usize = 192;
    let suffix = &digest_hex[..digest_hex.len().min(8)];
    let lower = base_filename.to_ascii_lowercase();
    let (raw_stem, ext) = if lower.ends_with(".hdf5") {
        (&base_filename[..base_filename.len() - 5], ".hdf5")
    } else if lower.ends_with(".h5") {
        (&base_filename[..base_filename.len() - 3], ".h5")
    } else {
        (base_filename, ".h5")
    };
    let mut stem = raw_stem.to_owned();
    if stem.len() > MAX_MOSAIC_STEM_LEN {
        stem.truncate(MAX_MOSAIC_STEM_LEN);
        stem = stem.trim_end_matches(['.', '_', '-']).to_owned();
    }
    if stem.is_empty() {
        stem = "NISAR_MOSAIC_SUBSET".to_owned();
    }
    match attempt {
        Some(n) => format!("{stem}-{suffix}-{n}{ext}"),
        None => format!("{stem}-{suffix}{ext}"),
    }
}

fn read_existing_mosaic_identity(path: &Path) -> Option<String> {
    let file = H5File::open(path).ok()?;
    read_str_attr(file.id(), "eostage_mosaic_identity")
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn try_reuse_matching_mosaic(
    candidate_path: &Path,
    expected_identity: &str,
) -> Result<Option<u64>, String> {
    check_target_not_symlink(candidate_path)?;
    let meta = match fs::symlink_metadata(candidate_path) {
        Ok(m) => m,
        Err(_) => return Ok(None),
    };
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() == 0 {
        return Ok(None);
    }
    if read_existing_mosaic_identity(candidate_path).as_deref() == Some(expected_identity) {
        return Ok(Some(meta.len()));
    }
    Ok(None)
}

fn promote_mosaic_no_clobber(
    part_path: &Path,
    output_dir: &Path,
    preferred_filename: &str,
    identity_digest: &str,
    output_bytes: u64,
) -> Result<(PathBuf, String, u64, bool), NisarL2MosaicError> {
    let try_slot =
        |filename: String| -> Result<Option<(PathBuf, String, u64, bool)>, NisarL2MosaicError> {
            validate_safe_filename(&filename).map_err(NisarL2MosaicError::UnsafePath)?;
            let candidate_path = output_dir.join(&filename);
            check_target_not_symlink(&candidate_path).map_err(NisarL2MosaicError::UnsafePath)?;
            match try_promote_no_clobber_once(part_path, &candidate_path)
                .map_err(NisarL2MosaicError::Io)?
            {
                NoClobberPromoteOutcome::Promoted => {
                    Ok(Some((candidate_path, filename, output_bytes, true)))
                }
                NoClobberPromoteOutcome::TargetExists => {
                    if let Some(existing_bytes) =
                        try_reuse_matching_mosaic(&candidate_path, identity_digest)
                            .map_err(NisarL2MosaicError::UnsafePath)?
                    {
                        let _ = fs::remove_file(part_path);
                        return Ok(Some((candidate_path, filename, existing_bytes, false)));
                    }
                    Ok(None)
                }
            }
        };

    if let Some(res) = try_slot(preferred_filename.to_owned())? {
        return Ok(res);
    }
    let collision_first =
        derive_mosaic_collision_filename(preferred_filename, identity_digest, None);
    if collision_first != preferred_filename {
        if let Some(res) = try_slot(collision_first)? {
            return Ok(res);
        }
    }
    for attempt in 2..=200_usize {
        let collision_n =
            derive_mosaic_collision_filename(preferred_filename, identity_digest, Some(attempt));
        if let Some(res) = try_slot(collision_n)? {
            return Ok(res);
        }
    }
    Err(NisarL2MosaicError::Io(
        "exhausted non-clobbering mosaic output filenames".to_owned(),
    ))
}

pub(crate) fn write_u8_attr(obj_id: hid_t, name: &str, value: u8) -> Result<(), String> {
    let cname = CString::new(name).map_err(|_| "INVALID_ATTR_NAME".to_owned())?;
    let _h5_lock = hdf5_sys::LOCK.lock();
    unsafe {
        if H5Aexists(obj_id, cname.as_ptr()) > 0 {
            let _ = H5Adelete(obj_id, cname.as_ptr());
        }
        let sid = H5Screate(H5S_class_t::H5S_SCALAR);
        let aid = H5Acreate2(
            obj_id,
            cname.as_ptr(),
            *H5T_NATIVE_UCHAR,
            sid,
            H5P_DEFAULT,
            H5P_DEFAULT,
        );
        if aid >= 0 {
            let _ = H5Awrite(
                aid,
                *H5T_NATIVE_UCHAR,
                (&value as *const u8) as *const c_void,
            );
            H5Aclose(aid);
        }
        H5Sclose(sid);
    }
    Ok(())
}

pub(crate) fn write_u32_attr(obj_id: hid_t, name: &str, value: u32) -> Result<(), String> {
    let cname = CString::new(name).map_err(|_| "INVALID_ATTR_NAME".to_owned())?;
    let _h5_lock = hdf5_sys::LOCK.lock();
    unsafe {
        if H5Aexists(obj_id, cname.as_ptr()) > 0 {
            let _ = H5Adelete(obj_id, cname.as_ptr());
        }
        let sid = H5Screate(H5S_class_t::H5S_SCALAR);
        let aid = H5Acreate2(
            obj_id,
            cname.as_ptr(),
            *hdf5_sys::h5t::H5T_NATIVE_UINT32,
            sid,
            H5P_DEFAULT,
            H5P_DEFAULT,
        );
        if aid >= 0 {
            let _ = H5Awrite(
                aid,
                *hdf5_sys::h5t::H5T_NATIVE_UINT32,
                (&value as *const u32) as *const c_void,
            );
            H5Aclose(aid);
        }
        H5Sclose(sid);
    }
    Ok(())
}

fn discover_grid_containers_recursive(
    group: &H5Group,
    rel_prefix: &str,
    out: &mut BTreeSet<String>,
) {
    let has_x = group.dataset("xCoordinates").is_ok();
    let has_y = group.dataset("yCoordinates").is_ok();
    if has_x && has_y {
        out.insert(rel_prefix.to_owned());
    }
    let Ok(members) = group.member_names() else {
        return;
    };
    for name in members {
        if let Ok(sub) = group.group(&name) {
            let child = if rel_prefix.is_empty() {
                name
            } else {
                format!("{rel_prefix}/{name}")
            };
            discover_grid_containers_recursive(&sub, &child, out);
        }
    }
}

/// Recursively collects all non-reserved dataset paths belonging to `container_grp`,
/// stopping descent into any child subgroup that defines its own `xCoordinates` &
/// `yCoordinates` (owned by a separate `MergedGridPlan`). Also records intermediate
/// child subgroup relative paths so their HDF5 attributes are preserved.
fn collect_container_members_recursive(
    container_grp: &H5Group,
    sub_rel: &str,
    out_datasets: &mut BTreeSet<String>,
    out_subgroups: &mut BTreeSet<String>,
) {
    let Ok(members) = container_grp.member_names() else {
        return;
    };
    for name in members {
        let rel = if sub_rel.is_empty() {
            name.clone()
        } else {
            format!("{sub_rel}/{name}")
        };
        if let Ok(sub) = container_grp.group(&name) {
            // Stop descent if child defines its own grid axes.
            if sub.dataset("xCoordinates").is_ok() && sub.dataset("yCoordinates").is_ok() {
                continue;
            }
            out_subgroups.insert(rel.clone());
            collect_container_members_recursive(&sub, &rel, out_datasets, out_subgroups);
        } else if container_grp.dataset(&name).is_ok() && !is_reserved_non_raster_name(&name) {
            out_datasets.insert(rel);
        }
    }
}

fn validate_uniform_axis(
    coords: &[f64],
    spacing_hint: Option<f64>,
    grid: &str,
    axis: &str,
) -> Result<f64, NisarL2MosaicError> {
    if coords.is_empty() {
        return Err(NisarL2MosaicError::InvalidAxis {
            grid: grid.to_owned(),
            axis: axis.to_owned(),
            reason: "empty coordinate array".to_owned(),
        });
    }
    if coords.iter().any(|v| !v.is_finite()) {
        return Err(NisarL2MosaicError::InvalidAxis {
            grid: grid.to_owned(),
            axis: axis.to_owned(),
            reason: "non-finite coordinate value".to_owned(),
        });
    }
    if coords.len() == 1 {
        let step = spacing_hint.ok_or_else(|| NisarL2MosaicError::InvalidAxis {
            grid: grid.to_owned(),
            axis: axis.to_owned(),
            reason: "single-pixel axis missing spacing hint".to_owned(),
        })?;
        if !step.is_finite() || step == 0.0 {
            return Err(NisarL2MosaicError::InvalidAxis {
                grid: grid.to_owned(),
                axis: axis.to_owned(),
                reason: "invalid spacing hint".to_owned(),
            });
        }
        return Ok(step);
    }
    let step = coords[1] - coords[0];
    if !step.is_finite() || step == 0.0 {
        return Err(NisarL2MosaicError::InvalidAxis {
            grid: grid.to_owned(),
            axis: axis.to_owned(),
            reason: "zero or non-finite coordinate step".to_owned(),
        });
    }
    for pair in coords.windows(2) {
        let d = pair[1] - pair[0];
        if d.signum() != step.signum() || ((d - step).abs() / step.abs()) > UNIFORM_AXIS_REL_TOL {
            return Err(NisarL2MosaicError::InvalidAxis {
                grid: grid.to_owned(),
                axis: axis.to_owned(),
                reason: format!("non-uniform spacing: expected {step}, got {d}"),
            });
        }
    }
    Ok(step)
}

fn read_spacing_hint(group: &H5Group, name: &str) -> Option<f64> {
    let ds = group.dataset(name).ok()?;
    ds.read_scalar::<f64>().ok()
}

type MergedAxisResult = (Vec<f64>, Vec<(usize, usize)>, f64);

fn build_merged_axis(
    frames: &[(usize, &[f64], f64)],
    grid: &str,
    axis: &str,
) -> Result<MergedAxisResult, NisarL2MosaicError> {
    let primary_step = frames[0].2;
    let primary_origin = frames[0].1[0];
    let ascending = primary_step > 0.0;

    for &(_, coords, step) in &frames[1..] {
        if step.signum() != primary_step.signum()
            || ((step - primary_step).abs() / primary_step.abs()) > SPACING_REL_TOL
        {
            return Err(NisarL2MosaicError::IncompatibleGridSpacing {
                grid: grid.to_owned(),
                axis: axis.to_owned(),
                primary_step,
                secondary_step: step,
            });
        }
        let ratio = (coords[0] - primary_origin) / primary_step;
        let offset_px = (ratio - ratio.round()).abs();
        if offset_px > PHASE_ALIGNMENT_PX_TOL {
            return Err(NisarL2MosaicError::IncompatibleGridPhase {
                grid: grid.to_owned(),
                axis: axis.to_owned(),
                offset_pixels: offset_px,
                tol: PHASE_ALIGNMENT_PX_TOL,
            });
        }
    }

    let (union_start, union_end) = if ascending {
        let s = frames
            .iter()
            .map(|(_, c, _)| c[0])
            .fold(f64::INFINITY, f64::min);
        let e = frames
            .iter()
            .map(|(_, c, _)| *c.last().unwrap_or(&c[0]))
            .fold(f64::NEG_INFINITY, f64::max);
        (s, e)
    } else {
        let s = frames
            .iter()
            .map(|(_, c, _)| c[0])
            .fold(f64::NEG_INFINITY, f64::max);
        let e = frames
            .iter()
            .map(|(_, c, _)| *c.last().unwrap_or(&c[0]))
            .fold(f64::INFINITY, f64::min);
        (s, e)
    };

    let span_steps = ((union_end - union_start) / primary_step).round();
    if !span_steps.is_finite() || span_steps < 0.0 || span_steps > (MAX_UNION_GRID_PIXELS as f64) {
        return Err(NisarL2MosaicError::InvalidAxis {
            grid: grid.to_owned(),
            axis: axis.to_owned(),
            reason: format!("computed union span is invalid ({span_steps})"),
        });
    }
    let union_len =
        (span_steps as usize)
            .checked_add(1)
            .ok_or_else(|| NisarL2MosaicError::InvalidAxis {
                grid: grid.to_owned(),
                axis: axis.to_owned(),
                reason: "union length overflow".to_owned(),
            })?;

    let mut merged: Vec<f64> = (0..union_len)
        .map(|i| union_start + (i as f64) * primary_step)
        .collect();
    let mut offsets = Vec::with_capacity(frames.len());
    for &(frame_idx, coords, _) in frames {
        let off_f = ((coords[0] - union_start) / primary_step).round();
        if off_f < 0.0 || (off_f as usize) + coords.len() > union_len {
            return Err(NisarL2MosaicError::InvalidAxis {
                grid: grid.to_owned(),
                axis: axis.to_owned(),
                reason: "frame offset outside union bounds".to_owned(),
            });
        }
        let off = off_f as usize;
        merged[off..off + coords.len()].copy_from_slice(coords);
        offsets.push((frame_idx, off));
    }

    Ok((merged, offsets, primary_step))
}

pub(crate) fn read_f32_elem(buf: &[u8], idx: usize) -> f32 {
    let start = idx * 4;
    f32::from_ne_bytes([buf[start], buf[start + 1], buf[start + 2], buf[start + 3]])
}

pub(crate) fn read_f64_elem(buf: &[u8], idx: usize) -> f64 {
    let start = idx * 8;
    f64::from_ne_bytes([
        buf[start],
        buf[start + 1],
        buf[start + 2],
        buf[start + 3],
        buf[start + 4],
        buf[start + 5],
        buf[start + 6],
        buf[start + 7],
    ])
}

pub(crate) fn write_f32_elem(buf: &mut [u8], idx: usize, val: f32) {
    let start = idx * 4;
    buf[start..start + 4].copy_from_slice(&val.to_ne_bytes());
}

pub(crate) fn write_f64_elem(buf: &mut [u8], idx: usize, val: f64) {
    let start = idx * 8;
    buf[start..start + 8].copy_from_slice(&val.to_ne_bytes());
}

fn read_as_f64_scalar(buf: &[u8], idx: usize, kind: ScalarKind) -> Option<f64> {
    match kind {
        ScalarKind::F32 => Some(read_f32_elem(buf, idx) as f64),
        ScalarKind::F64 => Some(read_f64_elem(buf, idx)),
        ScalarKind::U8 => Some(buf[idx] as f64),
        ScalarKind::I8 => Some((buf[idx] as i8) as f64),
        ScalarKind::U16 => Some(u16::from_ne_bytes([buf[idx * 2], buf[idx * 2 + 1]]) as f64),
        ScalarKind::I16 => Some(i16::from_ne_bytes([buf[idx * 2], buf[idx * 2 + 1]]) as f64),
        ScalarKind::U32 => {
            let s = idx * 4;
            Some(u32::from_ne_bytes([buf[s], buf[s + 1], buf[s + 2], buf[s + 3]]) as f64)
        }
        ScalarKind::I32 => {
            let s = idx * 4;
            Some(i32::from_ne_bytes([buf[s], buf[s + 1], buf[s + 2], buf[s + 3]]) as f64)
        }
        ScalarKind::U64 => {
            let s = idx * 8;
            Some(u64::from_ne_bytes([
                buf[s],
                buf[s + 1],
                buf[s + 2],
                buf[s + 3],
                buf[s + 4],
                buf[s + 5],
                buf[s + 6],
                buf[s + 7],
            ]) as f64)
        }
        ScalarKind::I64 => {
            let s = idx * 8;
            Some(i64::from_ne_bytes([
                buf[s],
                buf[s + 1],
                buf[s + 2],
                buf[s + 3],
                buf[s + 4],
                buf[s + 5],
                buf[s + 6],
                buf[s + 7],
            ]) as f64)
        }
        ScalarKind::Complex32 | ScalarKind::Complex64 | ScalarKind::Complex128 => None,
    }
}

fn write_from_f64_scalar(buf: &mut [u8], idx: usize, kind: ScalarKind, val: f64) {
    match kind {
        ScalarKind::F32 => write_f32_elem(buf, idx, val as f32),
        ScalarKind::F64 => write_f64_elem(buf, idx, val),
        _ => {}
    }
}

fn is_valid_complex_elem(buf: &[u8], idx: usize, kind: ScalarKind) -> (bool, bool, f64, f64) {
    match kind {
        ScalarKind::Complex32 => {
            let s = idx * 4;
            let re_bits = u16::from_ne_bytes([buf[s], buf[s + 1]]);
            let im_bits = u16::from_ne_bytes([buf[s + 2], buf[s + 3]]);
            let re = f16_bits_to_f32(re_bits) as f64;
            let im = f16_bits_to_f32(im_bits) as f64;
            let finite = re.is_finite() && im.is_finite();
            let nonzero = finite && !(re == 0.0 && im == 0.0);
            (nonzero, finite, re, im)
        }
        ScalarKind::Complex64 => {
            let s = idx * 8;
            let re = f32::from_ne_bytes([buf[s], buf[s + 1], buf[s + 2], buf[s + 3]]) as f64;
            let im = f32::from_ne_bytes([buf[s + 4], buf[s + 5], buf[s + 6], buf[s + 7]]) as f64;
            let finite = re.is_finite() && im.is_finite();
            let nonzero = finite && !(re == 0.0 && im == 0.0);
            (nonzero, finite, re, im)
        }
        ScalarKind::Complex128 => {
            let s = idx * 16;
            let re = f64::from_ne_bytes([
                buf[s],
                buf[s + 1],
                buf[s + 2],
                buf[s + 3],
                buf[s + 4],
                buf[s + 5],
                buf[s + 6],
                buf[s + 7],
            ]);
            let im = f64::from_ne_bytes([
                buf[s + 8],
                buf[s + 9],
                buf[s + 10],
                buf[s + 11],
                buf[s + 12],
                buf[s + 13],
                buf[s + 14],
                buf[s + 15],
            ]);
            let finite = re.is_finite() && im.is_finite();
            let nonzero = finite && !(re == 0.0 && im == 0.0);
            (nonzero, finite, re, im)
        }
        _ => (false, false, 0.0, 0.0),
    }
}

fn median_in_place(values: &mut [f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(|a, b| a.total_cmp(b));
    let mid = values.len() / 2;
    if values.len() % 2 == 1 {
        Some(values[mid])
    } else {
        Some(0.5 * (values[mid - 1] + values[mid]))
    }
}

type ScalarLayerWithFill = (Vec<u8>, ScalarKind, Option<Vec<u8>>);

fn read_frame_scalar_layer_with_fill(
    group: &H5Group,
    name: &str,
    expected_ny: usize,
    expected_nx: usize,
) -> Option<ScalarLayerWithFill> {
    let ds = group.dataset(name).ok()?;
    let (shape, buf, kind) = read_dataset_raw_bytes(&ds).ok()?;
    if shape.len() == 2 && shape[0] == expected_ny && shape[1] == expected_nx {
        let explicit_fill = read_explicit_fill_bytes(&ds, kind);
        Some((buf, kind, explicit_fill))
    } else {
        None
    }
}

struct PlacedDonorQuality<'a> {
    row_offset: usize,
    col_offset: usize,
    ny: usize,
    nx: usize,
    coh: &'a ScalarLayerWithFill,
    cc: &'a ScalarLayerWithFill,
}

struct GunwOverlapContext<'a> {
    dataset_path: &'a str,
    secondary_frame_idx: usize,
    merged_ny: usize,
    merged_nx: usize,
    merged_data: &'a [u8],
    merged_valid: &'a [bool],
    merged_donor: &'a [Option<usize>],
    merged_kind: ScalarKind,
    donor_qualities: &'a BTreeMap<usize, PlacedDonorQuality<'a>>,
    sec_r0: usize,
    sec_c0: usize,
    sec_ny: usize,
    sec_nx: usize,
    sec_data: &'a [u8],
    sec_explicit_fill: Option<&'a [u8]>,
    sec_coh: Option<&'a ScalarLayerWithFill>,
    sec_cc: Option<&'a ScalarLayerWithFill>,
}

/// Strictly computes unwrapped-phase tie offset binding quality layers ONLY to each
/// pixel's exact phase donor frame (never backfilled from a secondary frame!).
fn compute_gunw_phase_offset(
    ctx: &GunwOverlapContext<'_>,
) -> Result<GunwPhaseOffsetRecord, NisarL2MosaicError> {
    let Some((sc_buf, sc_kind, sc_fill)) = ctx.sec_coh else {
        return Err(NisarL2MosaicError::MissingGunwQualityLayer {
            dataset: ctx.dataset_path.to_owned(),
            missing_layer: "coherenceMagnitude".to_owned(),
        });
    };
    let Some((scc_buf, scc_kind, scc_fill)) = ctx.sec_cc else {
        return Err(NisarL2MosaicError::MissingGunwQualityLayer {
            dataset: ctx.dataset_path.to_owned(),
            missing_layer: "connectedComponents".to_owned(),
        });
    };

    let mut high_coh_diffs: Vec<f64> = Vec::new();
    let elem_size = ctx.merged_kind.elem_size();
    let coh_elem_size = sc_kind.elem_size();
    let cc_elem_size = scc_kind.elem_size();

    for ry in 0..ctx.sec_ny {
        let my = ctx.sec_r0 + ry;
        if my >= ctx.merged_ny {
            continue;
        }
        for rx in 0..ctx.sec_nx {
            let mx = ctx.sec_c0 + rx;
            if mx >= ctx.merged_nx {
                continue;
            }
            let midx = my * ctx.merged_nx + mx;
            if !ctx.merged_valid[midx] {
                continue;
            }
            let Some(donor_fidx) = ctx.merged_donor[midx] else {
                continue;
            };
            let Some(donor) = ctx.donor_qualities.get(&donor_fidx) else {
                continue;
            };
            if my < donor.row_offset || mx < donor.col_offset {
                continue;
            }
            let dry = my - donor.row_offset;
            let drx = mx - donor.col_offset;
            if dry >= donor.ny || drx >= donor.nx {
                continue;
            }
            let didx = dry * donor.nx + drx;

            let sidx = ry * ctx.sec_nx + rx;
            let ss = sidx * elem_size;
            if ctx
                .sec_explicit_fill
                .is_some_and(|fill| &ctx.sec_data[ss..ss + elem_size] == fill)
            {
                continue;
            }
            let (Some(p_val), Some(s_val)) = (
                read_as_f64_scalar(ctx.merged_data, midx, ctx.merged_kind),
                read_as_f64_scalar(ctx.sec_data, sidx, ctx.merged_kind),
            ) else {
                continue;
            };
            if !p_val.is_finite() || !s_val.is_finite() {
                continue;
            }

            // Donor frame's own coherence & connectedComponents check (NO cross-frame backfill!).
            let (dc_buf, dc_kind, dc_fill) = donor.coh;
            let dc_es = dc_kind.elem_size();
            let dcs = didx * dc_es;
            if dc_fill
                .as_deref()
                .is_some_and(|fill| &dc_buf[dcs..dcs + dc_es] == fill)
            {
                continue;
            }
            let pc = read_as_f64_scalar(dc_buf, didx, *dc_kind).unwrap_or(f64::NAN);

            let (dcc_buf, dcc_kind, dcc_fill) = donor.cc;
            let dcc_es = dcc_kind.elem_size();
            let dccs = didx * dcc_es;
            if dcc_fill
                .as_deref()
                .is_some_and(|fill| &dcc_buf[dccs..dccs + dcc_es] == fill)
            {
                continue;
            }
            let pc_cc = read_as_f64_scalar(dcc_buf, didx, *dcc_kind).unwrap_or(0.0) as i64;

            // Secondary frame's own coherence & connectedComponents check.
            let cs = sidx * coh_elem_size;
            if sc_fill
                .as_deref()
                .is_some_and(|fill| &sc_buf[cs..cs + coh_elem_size] == fill)
            {
                continue;
            }
            let sc = read_as_f64_scalar(sc_buf, sidx, *sc_kind).unwrap_or(f64::NAN);
            if !(pc.is_finite()
                && sc.is_finite()
                && pc >= GUNW_HIGH_COH_THRESHOLD
                && sc >= GUNW_HIGH_COH_THRESHOLD)
            {
                continue;
            }

            let ccs = sidx * cc_elem_size;
            if scc_fill
                .as_deref()
                .is_some_and(|fill| &scc_buf[ccs..ccs + cc_elem_size] == fill)
            {
                continue;
            }
            let sc_cc = read_as_f64_scalar(scc_buf, sidx, *scc_kind).unwrap_or(0.0) as i64;
            if pc_cc > 0 && sc_cc > 0 {
                high_coh_diffs.push(p_val - s_val);
            }
        }
    }

    if high_coh_diffs.len() < GUNW_MIN_HIGH_COH_OVERLAP {
        return Err(NisarL2MosaicError::InsufficientGunwTiePoints {
            dataset: ctx.dataset_path.to_owned(),
            found: high_coh_diffs.len(),
            required: GUNW_MIN_HIGH_COH_OVERLAP,
        });
    }

    let overlap_count = high_coh_diffs.len();
    let median_diff = median_in_place(&mut high_coh_diffs).unwrap_or(0.0);
    let k_cycles = (median_diff / (2.0 * PI)).round() as i64;
    let snapped = (k_cycles as f64) * 2.0 * PI;
    let (applied_offset_rad, offset_mode) =
        if (median_diff - snapped).abs() <= GUNW_INTEGER_2PI_SNAP_TOL_RAD {
            (snapped, "integer_2pi".to_owned())
        } else {
            (median_diff, "continuous_constant".to_owned())
        };

    let mut residuals: Vec<f64> = high_coh_diffs
        .iter()
        .map(|d| (*d - applied_offset_rad).abs())
        .collect();
    let median_residual_rad = median_in_place(&mut residuals).unwrap_or(0.0);

    Ok(GunwPhaseOffsetRecord {
        dataset_path: ctx.dataset_path.to_owned(),
        secondary_frame_index: ctx.secondary_frame_idx,
        applied_offset_rad,
        integer_cycles: k_cycles,
        overlap_pixel_count: overlap_count,
        high_coherence_used: true,
        median_residual_rad,
        offset_mode,
    })
}

pub(crate) fn read_frame_identification_frame_number(file: &H5File, band_dir: &str) -> Option<u32> {
    let path = format!("/science/{band_dir}/identification/frameNumber");
    let ds = file.dataset(&path).ok()?;
    if let Ok(v) = ds.read_scalar::<u32>() {
        return Some(v);
    }
    if let Ok(v) = ds.read_scalar::<u16>() {
        return Some(v as u32);
    }
    if let Ok(v) = ds.read_scalar::<u8>() {
        return Some(v as u32);
    }
    if let Ok(v) = ds.read_scalar::<i64>() {
        return u32::try_from(v).ok();
    }
    if let Ok(s) = read_scalar_string(&ds) {
        return s.trim().parse::<u32>().ok();
    }
    None
}

pub(crate) fn read_frame_identification_granule_id(
    file: &H5File,
    band_dir: &str,
) -> Option<String> {
    let path = format!("/science/{band_dir}/identification/granuleId");
    let ds = file.dataset(&path).ok()?;
    read_scalar_string(&ds)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

pub(crate) fn detect_product_level_in_file(file: &H5File, band_dir: &str, hint: &str) -> String {
    let hint_up = hint.trim().to_ascii_uppercase();
    if is_l2_geocoded_level(&hint_up)
        && file
            .group(&format!("/science/{band_dir}/{hint_up}/grids"))
            .is_ok()
    {
        return hint_up;
    }
    for cand in ["GSLC", "GCOV", "GUNW", "GOFF"] {
        if file
            .group(&format!("/science/{band_dir}/{cand}/grids"))
            .is_ok()
        {
            return cand.to_owned();
        }
    }
    hint_up
}

fn is_reserved_non_raster_name(name: &str) -> bool {
    matches!(
        name,
        "xCoordinates"
            | "yCoordinates"
            | "xCoordinateSpacing"
            | "yCoordinateSpacing"
            | "projection"
            | "listOfPolarizations"
            | "listOfCovarianceTerms"
            | "listOfLayers"
            | "listOfFrequencies"
    )
}

fn count_valid_elements(buf: &[u8], kind: ScalarKind, explicit_fill: Option<&[u8]>) -> usize {
    let elem_size = kind.elem_size();
    if elem_size == 0 {
        return 0;
    }
    let count = buf.len() / elem_size;
    let mut valid = 0usize;
    for i in 0..count {
        let s = i * elem_size;
        let slice = &buf[s..s + elem_size];
        if let Some(fill) = explicit_fill {
            if slice == fill {
                continue;
            }
        }
        if kind.is_complex() {
            let (nonzero, _, _, _) = is_valid_complex_elem(buf, i, kind);
            if nonzero {
                valid += 1;
            }
        } else if matches!(kind, ScalarKind::F32 | ScalarKind::F64) {
            if read_as_f64_scalar(buf, i, kind).is_some_and(f64::is_finite) {
                valid += 1;
            }
        } else {
            valid += 1;
        }
    }
    valid
}

/// Computes `(aoi_overlap_area, valid_pixel_count)` for primary anchor ranking.
fn compute_frame_anchor_metrics(
    file: &H5File,
    abs_container: &str,
    info: &FrameGridInfo,
    sample_datasets: &[String],
    aoi_bbox: Option<[f64; 4]>,
) -> (f64, usize) {
    let ny = info.y.len();
    let nx = info.x.len();
    let cell_area = (info.dx * info.dy).abs();

    let mut valid_pixel_count = 0usize;
    let mut first_raster_valid_mask: Option<(Vec<u8>, ScalarKind, Option<Vec<u8>>)> = None;
    if let Ok(cg) = file.group(abs_container) {
        for rel in sample_datasets {
            if let Ok(ds) = cg.dataset(rel) {
                let shape = ds.shape();
                if shape.len() == 2 && shape[0] == ny && shape[1] == nx {
                    if let Ok((_, buf, kind)) = read_dataset_raw_bytes(&ds) {
                        let explicit_fill = read_explicit_fill_bytes(&ds, kind);
                        valid_pixel_count = valid_pixel_count.max(count_valid_elements(
                            &buf,
                            kind,
                            explicit_fill.as_deref(),
                        ));
                        if first_raster_valid_mask.is_none() {
                            first_raster_valid_mask = Some((buf, kind, explicit_fill));
                        }
                    }
                }
            }
        }
    }

    let aoi_overlap_area = if let Some([west, south, east, north]) = aoi_bbox {
        let w = west.min(east);
        let e = west.max(east);
        let s = south.min(north);
        let n = south.max(north);
        if ny.saturating_mul(nx) <= EXACT_AOI_CONTAINMENT_MAX_CELLS {
            let mut inside = 0usize;
            for (ry, &yv) in info.y.iter().enumerate() {
                for (rx, &xv) in info.x.iter().enumerate() {
                    if let Some((lon, lat)) = unproject_xy_to_lonlat(xv, yv, info.epsg) {
                        if lon >= w && lon <= e && lat >= s && lat <= n {
                            let is_valid = match &first_raster_valid_mask {
                                Some((buf, kind, explicit_fill)) => {
                                    let idx = ry * nx + rx;
                                    let es = kind.elem_size();
                                    let slice = &buf[idx * es..idx * es + es];
                                    let matches_fill =
                                        explicit_fill.as_deref().is_some_and(|fill| slice == fill);
                                    if matches_fill {
                                        false
                                    } else if kind.is_complex() {
                                        is_valid_complex_elem(buf, idx, *kind).1
                                    } else if matches!(kind, ScalarKind::F32 | ScalarKind::F64) {
                                        read_as_f64_scalar(buf, idx, *kind)
                                            .is_some_and(f64::is_finite)
                                    } else {
                                        true
                                    }
                                }
                                None => true,
                            };
                            if is_valid {
                                inside += 1;
                            }
                        }
                    }
                }
            }
            (inside as f64) * cell_area
        } else {
            // Consistent projected square meters (m^2) for ALL grid sizes — never mixes m^2 and deg^2!
            let x0 = info.x[0].min(*info.x.last().unwrap_or(&info.x[0]));
            let x1 = info.x[0].max(*info.x.last().unwrap_or(&info.x[0]));
            let y0 = info.y[0].min(*info.y.last().unwrap_or(&info.y[0]));
            let y1 = info.y[0].max(*info.y.last().unwrap_or(&info.y[0]));
            let frame_area_m2 = ((nx as f64) * info.dx.abs()) * ((ny as f64) * info.dy.abs());
            let mut min_lon = f64::INFINITY;
            let mut max_lon = f64::NEG_INFINITY;
            let mut min_lat = f64::INFINITY;
            let mut max_lat = f64::NEG_INFINITY;
            for (px, py) in [(x0, y0), (x1, y0), (x1, y1), (x0, y1)] {
                if let Some((lon, lat)) = unproject_xy_to_lonlat(px, py, info.epsg) {
                    min_lon = min_lon.min(lon);
                    max_lon = max_lon.max(lon);
                    min_lat = min_lat.min(lat);
                    max_lat = max_lat.max(lat);
                }
            }
            let frame_lon_span = (max_lon - min_lon).max(0.0);
            let frame_lat_span = (max_lat - min_lat).max(0.0);
            if frame_lon_span > 0.0 && frame_lat_span > 0.0 {
                let iw = (max_lon.min(e) - min_lon.max(w)).max(0.0);
                let ih = (max_lat.min(n) - min_lat.max(s)).max(0.0);
                let frac = ((iw / frame_lon_span) * (ih / frame_lat_span)).clamp(0.0, 1.0);
                frac * frame_area_m2
            } else {
                0.0
            }
        }
    } else {
        (valid_pixel_count as f64) * cell_area
    };

    (aoi_overlap_area, valid_pixel_count)
}

/// Executes a seamless L2 geogrid HDF5 mosaic across same-pass adjacent frames.
///
/// Writes to an exclusively created unique `.part` file, flushes/closes HDF5, verifies
/// every mosaicked raster dataset and coordinate axis, and atomically promotes to the
/// canonical filename. On any incompatibility or verification error, no output file is
/// promoted so callers safely preserve constituent `_SUBSET.h5` files.
pub fn execute_nisar_l2_mosaic(
    req: &NisarL2MosaicRequest,
) -> Result<NisarL2MosaicResult, NisarL2MosaicError> {
    if req.input_paths.len() < 2 {
        return Err(NisarL2MosaicError::InsufficientInputs {
            count: req.input_paths.len(),
        });
    }
    let requested_level = req.product_level.trim().to_ascii_uppercase();
    if !is_l2_geocoded_level(&requested_level) {
        return Err(NisarL2MosaicError::UnsupportedLevel {
            level: requested_level,
        });
    }
    validate_safe_output_dir(&req.output_dir).map_err(NisarL2MosaicError::UnsafePath)?;
    if let Some(ref explicit_name) = req.output_filename {
        validate_safe_filename(explicit_name).map_err(NisarL2MosaicError::UnsafePath)?;
    }

    // Open all constituent HDF5 files read-only.
    let mut files = Vec::with_capacity(req.input_paths.len());
    for p in &req.input_paths {
        let f = H5File::open(p).map_err(|err| {
            NisarL2MosaicError::Io(format!("open failed for {}: {err}", p.display()))
        })?;
        files.push(f);
    }

    // Strict declared band & unique HDF5 science root check across all inputs.
    let declared_band_norm = match req.band.trim().to_ascii_uppercase().as_str() {
        "S" | "S-BAND" | "SSAR" => Some("SSAR"),
        "L" | "L-BAND" | "LSAR" => Some("LSAR"),
        "" => None,
        other => {
            return Err(NisarL2MosaicError::Io(format!(
                "NISAR_SCIENCE_ROOT_BAND_INVALID: 无效的波段声明 '{other}'，仅支持 L/LSAR 或 S/SSAR"
            )));
        }
    };
    let primary_band = match detect_science_band(&files[0], &req.band) {
        Ok(b) => b,
        Err(err) if err.starts_with("NISAR_SCIENCE_ROOT_BAND_MISMATCH") => {
            if let (Some(expected), Ok(actual)) =
                (declared_band_norm, detect_science_band(&files[0], ""))
            {
                return Err(NisarL2MosaicError::MixedBandOrLevel {
                    expected_band: expected.to_owned(),
                    expected_level: requested_level.clone(),
                    actual_band: actual,
                    actual_level: requested_level,
                    path: req.input_paths[0].display().to_string(),
                });
            }
            return Err(NisarL2MosaicError::Io(err));
        }
        Err(err) => return Err(NisarL2MosaicError::Io(err)),
    };
    let primary_level = detect_product_level_in_file(&files[0], &primary_band, &requested_level);
    if !is_l2_geocoded_level(&primary_level) {
        return Err(NisarL2MosaicError::UnsupportedLevel {
            level: primary_level,
        });
    }
    for (idx, file) in files.iter().enumerate().skip(1) {
        let band = detect_science_band(file, "").map_err(NisarL2MosaicError::Io)?;
        let level = detect_product_level_in_file(file, &band, &primary_level);
        if band != primary_band || level != primary_level {
            return Err(NisarL2MosaicError::MixedBandOrLevel {
                expected_band: primary_band,
                expected_level: primary_level,
                actual_band: band,
                actual_level: level,
                path: req.input_paths[idx].display().to_string(),
            });
        }
    }

    // Resolve frame numbers & source granule IDs for naming and provenance.
    let mut frame_numbers = Vec::with_capacity(files.len());
    let mut source_granule_ids = Vec::with_capacity(files.len());
    for (idx, file) in files.iter().enumerate() {
        let fnum = req
            .frame_numbers
            .get(idx)
            .copied()
            .or_else(|| read_frame_identification_frame_number(file, &primary_band))
            .unwrap_or((idx + 1) as u32);
        frame_numbers.push(fnum);
        let gid = req
            .source_granule_ids
            .get(idx)
            .cloned()
            .filter(|s| !s.is_empty())
            .or_else(|| read_frame_identification_granule_id(file, &primary_band))
            .unwrap_or_else(|| {
                req.input_paths[idx]
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("NISAR_FRAME")
                    .to_owned()
            });
        source_granule_ids.push(gid);
    }

    // Canonical mosaic filename always orders frame span ascending (e.g., _F073-074_).
    let mut sorted_frames_for_name = frame_numbers.clone();
    sorted_frames_for_name.sort_unstable();
    let frame_span_token = format_nisar_frame_span_token(&sorted_frames_for_name);
    let min_frame_idx = frame_numbers
        .iter()
        .enumerate()
        .min_by_key(|(_, f)| *f)
        .map(|(i, _)| i)
        .unwrap_or(0);
    let output_filename = req
        .output_filename
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            canonical_nisar_mosaic_filename(
                &source_granule_ids[min_frame_idx],
                &sorted_frames_for_name,
            )
        });
    validate_safe_filename(&output_filename).map_err(NisarL2MosaicError::UnsafePath)?;
    let canonical_stem =
        canonical_nisar_mosaic_stem(&source_granule_ids[min_frame_idx], &sorted_frames_for_name);

    // Discover union of frequencies across all frames.
    let mut frequencies_set: BTreeSet<String> = BTreeSet::new();
    for file in &files {
        let grids_path = format!("/science/{primary_band}/{primary_level}/grids");
        if let Ok(grids_grp) = file.group(&grids_path) {
            if let Ok(members) = grids_grp.member_names() {
                for m in members {
                    if m.starts_with("frequency") && grids_grp.group(&m).is_ok() {
                        frequencies_set.insert(m);
                    }
                }
            }
        }
    }
    if frequencies_set.is_empty() {
        return Err(NisarL2MosaicError::NoCommonGrids);
    }
    let frequencies: Vec<String> = frequencies_set.into_iter().collect();

    // Pre-validate ALL grid containers and raster dtypes BEFORE creating any directory/temp file.
    let mut raw_plans: Vec<(String, MergedGridPlan, BTreeSet<String>, BTreeSet<String>)> =
        Vec::new();
    let mut frame_infos_by_primary_grid: Option<(String, Vec<FrameGridInfo>, Vec<String>)> = None;
    let mut merged_epsg_opt: Option<i64> = None;
    let mut primary_grid_shape: Option<[usize; 2]> = None;

    for freq in &frequencies {
        let freq_path = format!("/science/{primary_band}/{primary_level}/grids/{freq}");
        let mut container_paths: BTreeSet<String> = BTreeSet::new();
        for file in &files {
            if let Ok(fg) = file.group(&freq_path) {
                discover_grid_containers_recursive(&fg, "", &mut container_paths);
            }
        }
        for rel_container in container_paths {
            let full_label = if rel_container.is_empty() {
                freq.clone()
            } else {
                format!("{freq}/{rel_container}")
            };
            let abs_container = if rel_container.is_empty() {
                freq_path.clone()
            } else {
                format!("{freq_path}/{rel_container}")
            };
            let mut frame_infos: Vec<FrameGridInfo> = Vec::new();
            let mut rel_datasets: BTreeSet<String> = BTreeSet::new();
            let mut rel_subgroups: BTreeSet<String> = BTreeSet::new();

            for (frame_idx, file) in files.iter().enumerate() {
                let fg = file.group(&freq_path).map_err(|err| {
                    NisarL2MosaicError::InconsistentRasterSchema {
                        dataset: full_label.clone(),
                        reason: format!(
                            "frame {} missing required frequency group '{freq_path}': {err}",
                            frame_numbers[frame_idx]
                        ),
                    }
                })?;
                let cg = if rel_container.is_empty() {
                    fg.clone()
                } else {
                    fg.group(&rel_container).map_err(|err| {
                        NisarL2MosaicError::InconsistentRasterSchema {
                            dataset: full_label.clone(),
                            reason: format!(
                                "frame {} missing required grid container '{rel_container}': {err}",
                                frame_numbers[frame_idx]
                            ),
                        }
                    })?
                };
                if cg.dataset("xCoordinates").is_err() || cg.dataset("yCoordinates").is_err() {
                    return Err(NisarL2MosaicError::InconsistentRasterSchema {
                        dataset: full_label.clone(),
                        reason: format!(
                            "frame {} missing required xCoordinates/yCoordinates",
                            frame_numbers[frame_idx]
                        ),
                    });
                }
                let (epsg, _projection_rel) = resolve_ancestor_projection_epsg(&fg, &rel_container)
                    .map_err(|err| NisarL2MosaicError::InvalidAxis {
                        grid: full_label.clone(),
                        axis: "projection".to_owned(),
                        reason: err,
                    })?;
                let x = read_f64_1d(&cg, "xCoordinates").map_err(|err| {
                    NisarL2MosaicError::InvalidAxis {
                        grid: full_label.clone(),
                        axis: "xCoordinates".to_owned(),
                        reason: err,
                    }
                })?;
                let y = read_f64_1d(&cg, "yCoordinates").map_err(|err| {
                    NisarL2MosaicError::InvalidAxis {
                        grid: full_label.clone(),
                        axis: "yCoordinates".to_owned(),
                        reason: err,
                    }
                })?;
                let dx = validate_uniform_axis(
                    &x,
                    read_spacing_hint(&cg, "xCoordinateSpacing"),
                    &full_label,
                    "xCoordinates",
                )?;
                let dy = validate_uniform_axis(
                    &y,
                    read_spacing_hint(&cg, "yCoordinateSpacing"),
                    &full_label,
                    "yCoordinates",
                )?;
                collect_container_members_recursive(&cg, "", &mut rel_datasets, &mut rel_subgroups);
                frame_infos.push(FrameGridInfo {
                    frame_idx,
                    x,
                    y,
                    dx,
                    dy,
                    epsg,
                });
            }
            if frame_infos.is_empty() {
                return Err(NisarL2MosaicError::NoCommonGrids);
            }
            let primary_epsg = frame_infos[0].epsg;
            for info in &frame_infos[1..] {
                if info.epsg != primary_epsg {
                    return Err(NisarL2MosaicError::IncompatibleCrs {
                        grid: full_label,
                        primary_epsg,
                        secondary_epsg: info.epsg,
                    });
                }
            }

            // Fail closed on any unsupported 2D/3D raster dtype before writing any output!
            for rel_ds in &rel_datasets {
                let abs_ds = format!("{abs_container}/{rel_ds}");
                for info in &frame_infos {
                    if let Ok(ds) = files[info.frame_idx].dataset(&abs_ds) {
                        let shape = ds.shape();
                        if shape.len() >= 2 && classify_dataset_scalar_kind(&ds).is_none() {
                            return Err(NisarL2MosaicError::UnsupportedDatasetType {
                                dataset: abs_ds,
                                reason: format!("shape={shape:?} cannot be mosaicked losslessly"),
                            });
                        }
                    }
                }
            }

            let x_inputs: Vec<(usize, &[f64], f64)> = frame_infos
                .iter()
                .map(|i| (i.frame_idx, i.x.as_slice(), i.dx))
                .collect();
            let y_inputs: Vec<(usize, &[f64], f64)> = frame_infos
                .iter()
                .map(|i| (i.frame_idx, i.y.as_slice(), i.dy))
                .collect();
            let (merged_x, x_offs, dx) = build_merged_axis(&x_inputs, &full_label, "xCoordinates")?;
            let (merged_y, y_offs, dy) = build_merged_axis(&y_inputs, &full_label, "yCoordinates")?;

            let total_px = merged_y.len().checked_mul(merged_x.len()).ok_or(
                NisarL2MosaicError::GridTooLarge {
                    grid: full_label.clone(),
                    ny: merged_y.len(),
                    nx: merged_x.len(),
                    cap: MAX_UNION_GRID_PIXELS,
                },
            )?;
            if total_px > MAX_UNION_GRID_PIXELS {
                return Err(NisarL2MosaicError::GridTooLarge {
                    grid: full_label.clone(),
                    ny: merged_y.len(),
                    nx: merged_x.len(),
                    cap: MAX_UNION_GRID_PIXELS,
                });
            }

            let mut placements = Vec::with_capacity(frame_infos.len());
            for (i, info) in frame_infos.iter().enumerate() {
                placements.push(FramePlacement {
                    frame_idx: info.frame_idx,
                    row_offset: y_offs[i].1,
                    col_offset: x_offs[i].1,
                    ny: info.y.len(),
                    nx: info.x.len(),
                });
            }
            if merged_epsg_opt.is_none() {
                merged_epsg_opt = Some(primary_epsg);
            }
            if primary_grid_shape.is_none() {
                primary_grid_shape = Some([merged_y.len(), merged_x.len()]);
            }
            if frame_infos_by_primary_grid.is_none() && !rel_datasets.is_empty() {
                let sample: Vec<String> = rel_datasets.iter().cloned().collect();
                frame_infos_by_primary_grid = Some((abs_container, frame_infos, sample));
            }
            raw_plans.push((
                freq.clone(),
                MergedGridPlan {
                    rel_container,
                    epsg: primary_epsg,
                    projection_rel: "projection".to_owned(),
                    merged_x,
                    merged_y,
                    dx,
                    dy,
                    placements,
                },
                rel_datasets,
                rel_subgroups,
            ));
        }
    }

    if raw_plans.is_empty() {
        return Err(NisarL2MosaicError::NoCommonGrids);
    }

    // Determine primary anchor frame using owner-mandated total order:
    // (aoi_overlap_area_desc, valid_pixel_count_desc, frame_number_asc, granule_id_asc).
    let mut anchor_metrics = Vec::with_capacity(files.len());
    if let Some((ref abs_container, ref fis, ref sample)) = frame_infos_by_primary_grid {
        for fi in fis {
            let (aoi_area, valid_px) = compute_frame_anchor_metrics(
                &files[fi.frame_idx],
                abs_container,
                fi,
                sample,
                req.aoi_bbox_wgs84,
            );
            anchor_metrics.push(NisarFrameAnchorMetrics {
                frame_index: fi.frame_idx,
                frame_number: frame_numbers[fi.frame_idx],
                granule_id: source_granule_ids[fi.frame_idx].clone(),
                aoi_overlap_area: aoi_area,
                valid_pixel_count: valid_px,
            });
        }
    } else {
        for idx in 0..files.len() {
            anchor_metrics.push(NisarFrameAnchorMetrics {
                frame_index: idx,
                frame_number: frame_numbers[idx],
                granule_id: source_granule_ids[idx].clone(),
                aoi_overlap_area: 0.0,
                valid_pixel_count: 0,
            });
        }
    }
    let anchor_order = order_nisar_mosaic_anchors(&anchor_metrics);
    let anchor_frame_idx = *anchor_order.ordered_indices.first().unwrap_or(&0);
    let mut rank_of_frame: BTreeMap<usize, usize> = BTreeMap::new();
    for (rank, &fidx) in anchor_order.ordered_indices.iter().enumerate() {
        rank_of_frame.insert(fidx, rank);
    }

    // Order every grid plan's placements via connected-overlap BFS starting from the
    // primary anchor frame (so bridging frame F74 is ALWAYS placed before F75 in a
    // F73 - F74 - F75 chain, even when F75 has larger AOI overlap than F74!).
    for (freq, plan, _, _) in &mut raw_plans {
        let grid_label = if plan.rel_container.is_empty() {
            freq.clone()
        } else {
            format!("{freq}/{}", plan.rel_container)
        };
        let ordered_bfs = order_placements_bfs(
            &plan.placements,
            &rank_of_frame,
            &frame_numbers,
            &grid_label,
        )?;
        plan.placements = ordered_bfs;
        let freq_path = format!("/science/{primary_band}/{primary_level}/grids/{freq}");
        if let Some(lead) = plan.placements.first() {
            if let Ok(fg) = files[lead.frame_idx].group(&freq_path) {
                if let Ok((_, proj_rel)) =
                    resolve_ancestor_projection_epsg(&fg, &plan.rel_container)
                {
                    plan.projection_rel = proj_rel;
                }
            }
        }
    }

    // Compute union boundingPolygon across all merged grids.
    let mut min_lon = f64::INFINITY;
    let mut max_lon = f64::NEG_INFINITY;
    let mut min_lat = f64::INFINITY;
    let mut max_lat = f64::NEG_INFINITY;
    for (_, plan, _, _) in &raw_plans {
        let x0 = plan.merged_x[0].min(*plan.merged_x.last().unwrap_or(&plan.merged_x[0]));
        let x1 = plan.merged_x[0].max(*plan.merged_x.last().unwrap_or(&plan.merged_x[0]));
        let y0 = plan.merged_y[0].min(*plan.merged_y.last().unwrap_or(&plan.merged_y[0]));
        let y1 = plan.merged_y[0].max(*plan.merged_y.last().unwrap_or(&plan.merged_y[0]));
        for (px, py) in [(x0, y0), (x1, y0), (x1, y1), (x0, y1)] {
            if let Some((lon, lat)) = unproject_xy_to_lonlat(px, py, plan.epsg) {
                if lon.is_finite() && lat.is_finite() {
                    min_lon = min_lon.min(lon);
                    max_lon = max_lon.max(lon);
                    min_lat = min_lat.min(lat);
                    max_lat = max_lat.max(lat);
                }
            }
        }
    }
    let bounding_polygon_wkt = if min_lon.is_finite()
        && max_lon.is_finite()
        && min_lat.is_finite()
        && max_lat.is_finite()
        && min_lon < max_lon
        && min_lat < max_lat
    {
        Some(format!(
            "POLYGON (({min_lon:.8} {min_lat:.8}, {max_lon:.8} {min_lat:.8}, {max_lon:.8} {max_lat:.8}, {min_lon:.8} {max_lat:.8}, {min_lon:.8} {min_lat:.8}))"
        ))
    } else {
        None
    };

    // Group plans by frequency for structured writing.
    type FreqPlanEntry = (MergedGridPlan, BTreeSet<String>, BTreeSet<String>);
    let mut plans_by_freq: BTreeMap<String, Vec<FreqPlanEntry>> = BTreeMap::new();
    for (freq, plan, rel_ds, rel_sub) in raw_plans {
        plans_by_freq
            .entry(freq)
            .or_default()
            .push((plan, rel_ds, rel_sub));
    }

    // Pre-validate EVERY dataset path in the all-frame union across ALL constituent frames
    // (existence, rank, scalar/non-scalar compatibility, raster dtype & shape) BEFORE creating
    // the output directory or staging `.part` HDF5 file!
    let mut expected_raster_paths: BTreeSet<String> = BTreeSet::new();
    for (freq, plans) in &plans_by_freq {
        let freq_path = format!("/science/{primary_band}/{primary_level}/grids/{freq}");
        for (plan, rel_datasets, _) in plans {
            let abs_container = if plan.rel_container.is_empty() {
                freq_path.clone()
            } else {
                format!("{freq_path}/{}", plan.rel_container)
            };
            for rel_ds in rel_datasets {
                let abs_ds = format!("{abs_container}/{rel_ds}");
                let mut ref_spec: Option<(usize, Option<ScalarKind>, Option<usize>)> = None;
                for p in &plan.placements {
                    let ds = files[p.frame_idx].dataset(&abs_ds).map_err(|err| {
                        NisarL2MosaicError::InconsistentRasterSchema {
                            dataset: abs_ds.clone(),
                            reason: format!(
                                "frame {} missing dataset '{abs_ds}': {err}",
                                frame_numbers[p.frame_idx]
                            ),
                        }
                    })?;
                    let shape = ds.shape();
                    let kind = classify_dataset_scalar_kind(&ds);
                    let rank = shape.len();
                    if rank >= 2 && kind.is_none() {
                        return Err(NisarL2MosaicError::UnsupportedDatasetType {
                            dataset: abs_ds.clone(),
                            reason: format!("shape={shape:?} unsupported"),
                        });
                    }
                    if rank == 2 && (shape[0] != p.ny || shape[1] != p.nx) {
                        return Err(NisarL2MosaicError::InconsistentRasterSchema {
                            dataset: abs_ds.clone(),
                            reason: format!(
                                "frame {} shape mismatch: expected [{}, {}], got {shape:?}",
                                frame_numbers[p.frame_idx], p.ny, p.nx
                            ),
                        });
                    }
                    if rank == 3 && (shape[1] != p.ny || shape[2] != p.nx) {
                        return Err(NisarL2MosaicError::InconsistentRasterSchema {
                            dataset: abs_ds.clone(),
                            reason: format!(
                                "frame {} 3D shape mismatch: expected [_, {}, {}], got {shape:?}",
                                frame_numbers[p.frame_idx], p.ny, p.nx
                            ),
                        });
                    }
                    let nbands_opt = if rank == 3 { Some(shape[0]) } else { None };
                    match ref_spec {
                        None => ref_spec = Some((rank, kind, nbands_opt)),
                        Some((ref_rank, ref_kind, ref_nbands)) => {
                            if rank != ref_rank {
                                return Err(NisarL2MosaicError::InconsistentRasterSchema {
                                    dataset: abs_ds.clone(),
                                    reason: format!(
                                        "frame {} rank mismatch: expected rank {ref_rank}, got {shape:?}",
                                        frame_numbers[p.frame_idx]
                                    ),
                                });
                            }
                            if kind != ref_kind {
                                return Err(NisarL2MosaicError::InconsistentRasterSchema {
                                    dataset: abs_ds.clone(),
                                    reason: format!(
                                        "frame {} dtype mismatch: expected {ref_kind:?}, got {kind:?}",
                                        frame_numbers[p.frame_idx]
                                    ),
                                });
                            }
                            if nbands_opt != ref_nbands {
                                return Err(NisarL2MosaicError::InconsistentRasterSchema {
                                    dataset: abs_ds.clone(),
                                    reason: format!(
                                        "frame {} band count mismatch: expected {ref_nbands:?}, got {nbands_opt:?}",
                                        frame_numbers[p.frame_idx]
                                    ),
                                });
                            }
                        }
                    }
                }
                if let Some((ref_rank, _, _)) = ref_spec {
                    if ref_rank >= 2 {
                        expected_raster_paths.insert(abs_ds);
                    }
                }
            }
        }
    }

    // All validation passed! Create staging `.part` HDF5 directly with H5F_ACC_EXCL
    // using a unique CSPRNG/SHA-256 nonce filename (zero create-close-reopen TOCTOU!).
    ensure_real_dir(&req.output_dir).map_err(NisarL2MosaicError::UnsafePath)?;
    let target_path = req.output_dir.join(&output_filename);
    check_target_not_symlink(&target_path).map_err(NisarL2MosaicError::UnsafePath)?;

    let mut datasets_mosaicked = Vec::new();
    let mut expected_dataset_checks: Vec<(String, Vec<usize>, ScalarKind, usize)> = Vec::new();
    let mut expected_axis_checks: Vec<(String, usize, f64, f64)> = Vec::new();
    let mut overlap_stats = Vec::new();
    let mut gunw_phase_offsets = Vec::new();
    let mut copied_abs_paths = Vec::new();
    let mut written_paths = HashSet::new();

    let (part_path, mut part_guard) = {
        let mut created: Option<(PathBuf, H5File)> = None;
        let pid = std::process::id();
        for _ in 0..64 {
            let seq = TEMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
            let nonce = unique_nonce_hex("nisar_mosaic", seq);
            let candidate = req
                .output_dir
                .join(format!(".eostage_nisar_mosaic_{pid}_{seq}_{nonce}.part"));
            match H5File::create_excl(&candidate) {
                Ok(f) => {
                    created = Some((candidate, f));
                    break;
                }
                Err(_) if candidate.exists() => continue,
                Err(err) => {
                    return Err(NisarL2MosaicError::Io(format!(
                        "HDF5 H5F_ACC_EXCL create failed: {err}"
                    )))
                }
            }
        }
        let Some((path, dst)) = created else {
            return Err(NisarL2MosaicError::Io(
                "exhausted unique H5F_ACC_EXCL staging filenames".to_owned(),
            ));
        };
        let guard = PartGuard::new(path.clone());

        // Scope the HDF5 writer handle so it flushes & closes cleanly before read-back verification.
        let anchor_file = &files[anchor_frame_idx];
        if let Ok(root_attrs) = anchor_file.attr_names() {
            copy_object_attributes(anchor_file.id(), dst.id(), &root_attrs, false)
                .map_err(NisarL2MosaicError::Io)?;
        }

        let dst_science = dst
            .create_group("science")
            .map_err(|err| NisarL2MosaicError::Io(err.to_string()))?;
        let dst_band = dst_science
            .create_group(&primary_band)
            .map_err(|err| NisarL2MosaicError::Io(err.to_string()))?;
        if let Ok(src_band_grp) = anchor_file.group(&format!("/science/{primary_band}")) {
            if let Ok(attrs) = src_band_grp.attr_names() {
                let _ = copy_object_attributes(src_band_grp.id(), dst_band.id(), &attrs, false);
            }
        }
        let dst_level = dst_band
            .create_group(&primary_level)
            .map_err(|err| NisarL2MosaicError::Io(err.to_string()))?;
        if let Ok(src_level_grp) =
            anchor_file.group(&format!("/science/{primary_band}/{primary_level}"))
        {
            if let Ok(attrs) = src_level_grp.attr_names() {
                let _ = copy_object_attributes(src_level_grp.id(), dst_level.id(), &attrs, false);
            }
        }
        let dst_grids = dst_level
            .create_group("grids")
            .map_err(|err| NisarL2MosaicError::Io(err.to_string()))?;

        // Copy full identification and metadata subtrees from the anchor frame.
        if let Ok(src_band_grp) = anchor_file.group(&format!("/science/{primary_band}")) {
            copy_metadata_group_recursive(
                &src_band_grp,
                &dst_band,
                "identification",
                &format!("/science/{primary_band}"),
                &mut copied_abs_paths,
                &mut written_paths,
            )
            .map_err(NisarL2MosaicError::Io)?;
        }
        if let Ok(src_level_grp) =
            anchor_file.group(&format!("/science/{primary_band}/{primary_level}"))
        {
            copy_metadata_group_recursive(
                &src_level_grp,
                &dst_level,
                "metadata",
                &format!("/science/{primary_band}/{primary_level}"),
                &mut copied_abs_paths,
                &mut written_paths,
            )
            .map_err(NisarL2MosaicError::Io)?;
        }

        // Write each mosaicked frequency & grid container (including nested child subgroups!).
        for (freq, plans) in &plans_by_freq {
            let src_freq_path = format!("/science/{primary_band}/{primary_level}/grids/{freq}");
            let dst_freq = dst_grids
                .create_group(freq)
                .map_err(|err| NisarL2MosaicError::Io(err.to_string()))?;

            let src_freq_owner = files
                .iter()
                .find_map(|f| f.group(&src_freq_path).ok().map(|g| (f, g)));
            if let Some((_, ref sfg)) = src_freq_owner {
                if let Ok(attrs) = sfg.attr_names() {
                    let _ = copy_object_attributes(sfg.id(), dst_freq.id(), &attrs, false);
                }
                if let Ok(members) = sfg.member_names() {
                    for m in members {
                        if matches!(
                            m.as_str(),
                            "projection"
                                | "listOfPolarizations"
                                | "listOfCovarianceTerms"
                                | "listOfLayers"
                        ) {
                            if let Ok(ds) = sfg.dataset(&m) {
                                let abs = format!("{src_freq_path}/{m}");
                                if written_paths.insert(abs.clone()) {
                                    copy_dataset_hyperslab_raw(&ds, &dst_freq, &m, None)
                                        .map_err(NisarL2MosaicError::Io)?;
                                    copied_abs_paths.push(abs);
                                }
                            }
                        }
                    }
                }
            }

            for (plan, rel_datasets, rel_subgroups) in plans {
                let dst_container = if plan.rel_container.is_empty() {
                    dst_freq.clone()
                } else {
                    ensure_group_path(&dst_freq, &plan.rel_container)
                        .map_err(NisarL2MosaicError::Io)?
                };
                let abs_container = if plan.rel_container.is_empty() {
                    src_freq_path.clone()
                } else {
                    format!("{src_freq_path}/{}", plan.rel_container)
                };

                let lead_frame_idx = plan.placements[0].frame_idx;
                let lead_src_grp = files[lead_frame_idx]
                    .group(&abs_container)
                    .map_err(|err| NisarL2MosaicError::Io(err.to_string()))?;
                if !plan.rel_container.is_empty() {
                    if let Ok(attrs) = lead_src_grp.attr_names() {
                        let _ = copy_object_attributes(
                            lead_src_grp.id(),
                            dst_container.id(),
                            &attrs,
                            false,
                        );
                    }
                }

                // Create nested child subgroups and copy their attributes.
                for sub_rel in rel_subgroups {
                    let dst_sub = ensure_group_path(&dst_container, sub_rel)
                        .map_err(NisarL2MosaicError::Io)?;
                    if let Some(src_sub) = plan.placements.iter().find_map(|p| {
                        files[p.frame_idx]
                            .group(&format!("{abs_container}/{sub_rel}"))
                            .ok()
                    }) {
                        if let Ok(attrs) = src_sub.attr_names() {
                            let _ =
                                copy_object_attributes(src_sub.id(), dst_sub.id(), &attrs, false);
                        }
                    }
                }

                // Ensure ancestor projection dataset exists in output.
                let proj_abs = format!("{src_freq_path}/{}", plan.projection_rel);
                if !written_paths.contains(&proj_abs) {
                    if let Ok(src_proj_ds) = files[lead_frame_idx].dataset(&proj_abs) {
                        let dst_proj_parent =
                            if let Some((p, _)) = plan.projection_rel.rsplit_once('/') {
                                ensure_group_path(&dst_freq, p).map_err(NisarL2MosaicError::Io)?
                            } else {
                                dst_freq.clone()
                            };
                        let proj_name = plan
                            .projection_rel
                            .rsplit('/')
                            .next()
                            .unwrap_or("projection");
                        copy_dataset_hyperslab_raw(&src_proj_ds, &dst_proj_parent, proj_name, None)
                            .map_err(NisarL2MosaicError::Io)?;
                        written_paths.insert(proj_abs.clone());
                        copied_abs_paths.push(proj_abs);
                    }
                }

                // Write merged xCoordinates, yCoordinates, and spacing scalars.
                let lead_x_ds = lead_src_grp
                    .dataset("xCoordinates")
                    .map_err(|err| NisarL2MosaicError::Io(err.to_string()))?;
                let lead_y_ds = lead_src_grp
                    .dataset("yCoordinates")
                    .map_err(|err| NisarL2MosaicError::Io(err.to_string()))?;
                write_f64_1d_with_source(
                    &lead_x_ds,
                    &dst_container,
                    "xCoordinates",
                    &plan.merged_x,
                )
                .map_err(NisarL2MosaicError::Io)?;
                write_f64_1d_with_source(
                    &lead_y_ds,
                    &dst_container,
                    "yCoordinates",
                    &plan.merged_y,
                )
                .map_err(NisarL2MosaicError::Io)?;
                let x_abs = format!("{abs_container}/xCoordinates");
                let y_abs = format!("{abs_container}/yCoordinates");
                copied_abs_paths.push(x_abs.clone());
                copied_abs_paths.push(y_abs.clone());
                written_paths.insert(x_abs.clone());
                written_paths.insert(y_abs.clone());
                expected_axis_checks.push((
                    x_abs,
                    plan.merged_x.len(),
                    plan.merged_x[0],
                    *plan.merged_x.last().unwrap_or(&plan.merged_x[0]),
                ));
                expected_axis_checks.push((
                    y_abs,
                    plan.merged_y.len(),
                    plan.merged_y[0],
                    *plan.merged_y.last().unwrap_or(&plan.merged_y[0]),
                ));

                for (sp_name, sp_val) in [
                    ("xCoordinateSpacing", plan.dx),
                    ("yCoordinateSpacing", plan.dy),
                ] {
                    if let Ok(src_sp) = lead_src_grp.dataset(sp_name) {
                        let abs_sp = format!("{abs_container}/{sp_name}");
                        if written_paths.insert(abs_sp.clone()) {
                            let dst_sp = dst_container
                                .new_dataset::<f64>()
                                .create(sp_name)
                                .map_err(|err| NisarL2MosaicError::Io(err.to_string()))?;
                            dst_sp
                                .write_scalar(&sp_val)
                                .map_err(|err| NisarL2MosaicError::Io(err.to_string()))?;
                            if let Ok(attrs) = src_sp.attr_names() {
                                let _ =
                                    copy_object_attributes(src_sp.id(), dst_sp.id(), &attrs, true);
                            }
                            copied_abs_paths.push(abs_sp);
                        }
                    }
                }

                // Order nested dataset paths so sibling `coherenceMagnitude` and
                // `connectedComponents` inside each subgroup are processed BEFORE `unwrappedPhase`!
                let mut ordered_rel_ds: Vec<String> = rel_datasets.iter().cloned().collect();
                ordered_rel_ds.sort_by_key(|rel_path| {
                    let (parent_dir, leaf) =
                        rel_path.rsplit_once('/').unwrap_or(("", rel_path.as_str()));
                    let priority = match leaf {
                        "coherenceMagnitude" => 0,
                        "connectedComponents" => 1,
                        "unwrappedPhase" => 2,
                        _ => 3,
                    };
                    (parent_dir.to_owned(), priority, leaf.to_owned())
                });

                let merged_ny = plan.merged_y.len();
                let merged_nx = plan.merged_x.len();
                let plane_len = merged_ny * merged_nx;
                // Per-frame quality layers keyed strictly by (parent_rel, frame_idx) so a secondary
                // frame can NEVER backfill missing/low coherence on an anchor donor pixel!
                let mut frame_coh_map: BTreeMap<(String, usize), ScalarLayerWithFill> =
                    BTreeMap::new();
                let mut frame_cc_map: BTreeMap<(String, usize), ScalarLayerWithFill> =
                    BTreeMap::new();

                for rel_ds in ordered_rel_ds {
                    let (parent_rel, ds_name) =
                        rel_ds.rsplit_once('/').unwrap_or(("", rel_ds.as_str()));
                    let abs_ds = format!("{abs_container}/{rel_ds}");
                    if written_paths.contains(&abs_ds) {
                        continue;
                    }
                    let dst_parent = if parent_rel.is_empty() {
                        dst_container.clone()
                    } else {
                        ensure_group_path(&dst_container, parent_rel)
                            .map_err(NisarL2MosaicError::Io)?
                    };
                    let Some(first_p) = plan
                        .placements
                        .iter()
                        .find(|p| files[p.frame_idx].dataset(&abs_ds).is_ok())
                    else {
                        continue;
                    };
                    let first_ds = files[first_p.frame_idx]
                        .dataset(&abs_ds)
                        .map_err(|err| NisarL2MosaicError::Io(err.to_string()))?;
                    let first_shape = first_ds.shape();
                    let Some(kind) = classify_dataset_scalar_kind(&first_ds) else {
                        if first_shape.len() >= 2 {
                            return Err(NisarL2MosaicError::UnsupportedDatasetType {
                                dataset: abs_ds,
                                reason: format!("shape={first_shape:?} unsupported"),
                            });
                        }
                        copy_dataset_hyperslab_raw(&first_ds, &dst_parent, ds_name, None)
                            .map_err(NisarL2MosaicError::Io)?;
                        written_paths.insert(abs_ds.clone());
                        copied_abs_paths.push(abs_ds);
                        continue;
                    };

                    let is_2d = first_shape.len() == 2;
                    let is_3d = first_shape.len() == 3;
                    if !is_2d && !is_3d {
                        // Validate ALL constituent frames agree on existence and rank (<= 1D) at `abs_ds`.
                        for p in &plan.placements {
                            let other_ds = files[p.frame_idx].dataset(&abs_ds).map_err(|err| {
                                NisarL2MosaicError::InconsistentRasterSchema {
                                    dataset: abs_ds.clone(),
                                    reason: format!(
                                        "frame {} missing dataset at '{abs_ds}': {err}",
                                        frame_numbers[p.frame_idx]
                                    ),
                                }
                            })?;
                            if other_ds.shape().len() != first_shape.len() {
                                return Err(NisarL2MosaicError::InconsistentRasterSchema {
                                    dataset: abs_ds.clone(),
                                    reason: format!(
                                        "frame {} rank mismatch: expected rank {}, got {:?}",
                                        frame_numbers[p.frame_idx],
                                        first_shape.len(),
                                        other_ds.shape()
                                    ),
                                });
                            }
                        }
                        copy_dataset_hyperslab_raw(&first_ds, &dst_parent, ds_name, None)
                            .map_err(NisarL2MosaicError::Io)?;
                        written_paths.insert(abs_ds.clone());
                        copied_abs_paths.push(abs_ds);
                        continue;
                    }

                    let explicit_fill = read_explicit_fill_bytes(&first_ds, kind);
                    let init_elem = default_buffer_init_bytes(kind, explicit_fill.as_deref());
                    let nbands = if is_3d { first_shape[0] } else { 1 };
                    let total_elems = nbands
                        .checked_mul(plane_len)
                        .ok_or_else(|| NisarL2MosaicError::Io("MOSAIC_ELEM_OVERFLOW".to_owned()))?;
                    let mut out_bytes = init_elem.repeat(total_elems);
                    let mut has_data = vec![false; total_elems];
                    let mut phase_donor: Vec<Option<usize>> = vec![None; total_elems];
                    let mut has_nonzero_complex = vec![false; total_elems];
                    let mut overlap_pixels = 0usize;
                    let mut valid_written = 0usize;
                    let mut max_abs_diff = 0.0f64;

                    let is_unwrapped_phase = ds_name == "unwrappedPhase"
                        || ds_name.to_ascii_lowercase().contains("unwrappedphase");
                    let out_shape = if is_3d {
                        vec![nbands, merged_ny, merged_nx]
                    } else {
                        vec![merged_ny, merged_nx]
                    };

                    for (placement_pos, p) in plan.placements.iter().enumerate() {
                        let abs_parent = if parent_rel.is_empty() {
                            abs_container.clone()
                        } else {
                            format!("{abs_container}/{parent_rel}")
                        };
                        let frame_grp = files[p.frame_idx].group(&abs_parent).map_err(|err| {
                            NisarL2MosaicError::InconsistentRasterSchema {
                                dataset: abs_ds.clone(),
                                reason: format!(
                                    "frame {} missing parent group '{abs_parent}': {err}",
                                    frame_numbers[p.frame_idx]
                                ),
                            }
                        })?;
                        let frame_ds = frame_grp.dataset(ds_name).map_err(|err| {
                            NisarL2MosaicError::InconsistentRasterSchema {
                                dataset: abs_ds.clone(),
                                reason: format!(
                                    "frame {} missing required raster '{ds_name}': {err}",
                                    frame_numbers[p.frame_idx]
                                ),
                            }
                        })?;
                        let (fshape, fbuf, fkind) =
                            read_dataset_raw_bytes(&frame_ds).map_err(NisarL2MosaicError::Io)?;
                        if fkind != kind {
                            return Err(NisarL2MosaicError::InconsistentRasterSchema {
                                dataset: abs_ds.clone(),
                                reason: format!(
                                    "frame {} dtype mismatch: expected {kind:?}, got {fkind:?}",
                                    frame_numbers[p.frame_idx]
                                ),
                            });
                        }
                        if is_2d && (fshape.len() != 2 || fshape[0] != p.ny || fshape[1] != p.nx) {
                            return Err(NisarL2MosaicError::InconsistentRasterSchema {
                                dataset: abs_ds.clone(),
                                reason: format!(
                                    "frame {} shape mismatch: expected [{}, {}], got {fshape:?}",
                                    frame_numbers[p.frame_idx], p.ny, p.nx
                                ),
                            });
                        }
                        if is_3d
                            && (fshape.len() != 3
                                || fshape[0] != nbands
                                || fshape[1] != p.ny
                                || fshape[2] != p.nx)
                        {
                            return Err(NisarL2MosaicError::InconsistentRasterSchema {
                                dataset: abs_ds.clone(),
                                reason: format!(
                                    "frame {} shape mismatch: expected [{nbands}, {}, {}], got {fshape:?}",
                                    frame_numbers[p.frame_idx], p.ny, p.nx
                                ),
                            });
                        }
                        let frame_explicit_fill = read_explicit_fill_bytes(&frame_ds, fkind)
                            .or_else(|| explicit_fill.clone());

                        // Strictly gate GUNW unwrapped-phase offset estimation binding quality
                        // layers strictly to each pixel's own placed donor frame!
                        let (phase_shift_rad, sec_cc_for_shift) = if is_2d
                            && is_unwrapped_phase
                            && placement_pos > 0
                        {
                            let sec_coh = read_frame_scalar_layer_with_fill(
                                &frame_grp,
                                "coherenceMagnitude",
                                p.ny,
                                p.nx,
                            );
                            let sec_cc = read_frame_scalar_layer_with_fill(
                                &frame_grp,
                                "connectedComponents",
                                p.ny,
                                p.nx,
                            );
                            let mut donor_qualities: BTreeMap<usize, PlacedDonorQuality<'_>> =
                                BTreeMap::new();
                            for placed in &plan.placements[..placement_pos] {
                                let (Some(dc), Some(dcc)) = (
                                    frame_coh_map.get(&(parent_rel.to_owned(), placed.frame_idx)),
                                    frame_cc_map.get(&(parent_rel.to_owned(), placed.frame_idx)),
                                ) else {
                                    return Err(NisarL2MosaicError::MissingGunwQualityLayer {
                                        dataset: abs_ds.clone(),
                                        missing_layer:
                                            "donor_coherenceMagnitude_or_connectedComponents"
                                                .to_owned(),
                                    });
                                };
                                donor_qualities.insert(
                                    placed.frame_idx,
                                    PlacedDonorQuality {
                                        row_offset: placed.row_offset,
                                        col_offset: placed.col_offset,
                                        ny: placed.ny,
                                        nx: placed.nx,
                                        coh: dc,
                                        cc: dcc,
                                    },
                                );
                            }
                            let rec = compute_gunw_phase_offset(&GunwOverlapContext {
                                dataset_path: &abs_ds,
                                secondary_frame_idx: p.frame_idx,
                                merged_ny,
                                merged_nx,
                                merged_data: &out_bytes,
                                merged_valid: &has_data,
                                merged_donor: &phase_donor,
                                merged_kind: kind,
                                donor_qualities: &donor_qualities,
                                sec_r0: p.row_offset,
                                sec_c0: p.col_offset,
                                sec_ny: p.ny,
                                sec_nx: p.nx,
                                sec_data: &fbuf,
                                sec_explicit_fill: frame_explicit_fill.as_deref(),
                                sec_coh: sec_coh.as_ref(),
                                sec_cc: sec_cc.as_ref(),
                            })?;
                            let shift = rec.applied_offset_rad;
                            gunw_phase_offsets.push(rec);
                            (shift, sec_cc)
                        } else {
                            (0.0, None)
                        };

                        // Record this frame's own coherence/connectedComponents payload untouched.
                        if is_2d && ds_name == "coherenceMagnitude" {
                            frame_coh_map.insert(
                                (parent_rel.to_owned(), p.frame_idx),
                                (fbuf.clone(), fkind, frame_explicit_fill.clone()),
                            );
                        } else if is_2d && ds_name == "connectedComponents" {
                            frame_cc_map.insert(
                                (parent_rel.to_owned(), p.frame_idx),
                                (fbuf.clone(), fkind, frame_explicit_fill.clone()),
                            );
                        }

                        let elem_size = kind.elem_size();
                        for b in 0..nbands {
                            for ry in 0..p.ny {
                                let my = p.row_offset + ry;
                                for rx in 0..p.nx {
                                    let mx = p.col_offset + rx;
                                    let sidx = (b * p.ny + ry) * p.nx + rx;
                                    let midx = (b * merged_ny + my) * merged_nx + mx;
                                    let ss = sidx * elem_size;
                                    let ms = midx * elem_size;
                                    let inc_slice = &fbuf[ss..ss + elem_size];

                                    let inc_is_explicit_fill = frame_explicit_fill
                                        .as_deref()
                                        .is_some_and(|fill| inc_slice == fill);
                                    if inc_is_explicit_fill {
                                        continue;
                                    }

                                    match kind {
                                        ScalarKind::Complex32
                                        | ScalarKind::Complex64
                                        | ScalarKind::Complex128 => {
                                            let (inc_nonzero, inc_finite, inc_re, inc_im) =
                                                is_valid_complex_elem(&fbuf, sidx, kind);
                                            if !inc_finite {
                                                continue;
                                            }
                                            if inc_nonzero {
                                                if has_nonzero_complex[midx] {
                                                    let (_, _, ex_re, ex_im) =
                                                        is_valid_complex_elem(
                                                            &out_bytes, midx, kind,
                                                        );
                                                    let diff =
                                                        (ex_re - inc_re).hypot(ex_im - inc_im);
                                                    overlap_pixels += 1;
                                                    if diff > max_abs_diff {
                                                        max_abs_diff = diff;
                                                    }
                                                } else {
                                                    out_bytes[ms..ms + elem_size]
                                                        .copy_from_slice(inc_slice);
                                                    has_nonzero_complex[midx] = true;
                                                    has_data[midx] = true;
                                                    valid_written += 1;
                                                }
                                            } else if !has_data[midx] {
                                                // Preserve genuine finite 0+0j when no non-zero covers it.
                                                out_bytes[ms..ms + elem_size]
                                                    .copy_from_slice(inc_slice);
                                                has_data[midx] = true;
                                                valid_written += 1;
                                            }
                                        }
                                        ScalarKind::F32 | ScalarKind::F64 => {
                                            let Some(raw_val) =
                                                read_as_f64_scalar(&fbuf, sidx, kind)
                                            else {
                                                continue;
                                            };
                                            if !raw_val.is_finite() {
                                                continue;
                                            }
                                            // Only shift GUNW unwrappedPhase on valid connected
                                            // component pixels (`cc > 0` and not fill); leave
                                            // `cc == 0` unconnected placeholder values untouched!
                                            let should_apply_shift = if phase_shift_rad != 0.0 {
                                                if let Some((cc_buf, cc_kind, cc_fill)) =
                                                    sec_cc_for_shift.as_ref()
                                                {
                                                    let cc_es = cc_kind.elem_size();
                                                    let ccs = sidx * cc_es;
                                                    let cc_is_fill =
                                                        cc_fill.as_deref().is_some_and(|fill| {
                                                            &cc_buf[ccs..ccs + cc_es] == fill
                                                        });
                                                    if cc_is_fill {
                                                        false
                                                    } else {
                                                        let cc_val = read_as_f64_scalar(
                                                            cc_buf, sidx, *cc_kind,
                                                        )
                                                        .unwrap_or(0.0);
                                                        cc_val > 0.0
                                                    }
                                                } else {
                                                    true
                                                }
                                            } else {
                                                false
                                            };
                                            let adj_val = if should_apply_shift {
                                                raw_val + phase_shift_rad
                                            } else {
                                                raw_val
                                            };
                                            if has_data[midx] {
                                                if let Some(ex_val) =
                                                    read_as_f64_scalar(&out_bytes, midx, kind)
                                                {
                                                    let diff = (ex_val - adj_val).abs();
                                                    overlap_pixels += 1;
                                                    if diff > max_abs_diff {
                                                        max_abs_diff = diff;
                                                    }
                                                }
                                            } else {
                                                write_from_f64_scalar(
                                                    &mut out_bytes,
                                                    midx,
                                                    kind,
                                                    adj_val,
                                                );
                                                has_data[midx] = true;
                                                phase_donor[midx] = Some(p.frame_idx);
                                                valid_written += 1;
                                            }
                                        }
                                        _ if kind.is_integer() => {
                                            // Valid 0 is preserved deterministically when no explicit
                                            // fill value was declared on the dataset!
                                            if has_data[midx] {
                                                overlap_pixels += 1;
                                            } else {
                                                out_bytes[ms..ms + elem_size]
                                                    .copy_from_slice(inc_slice);
                                                has_data[midx] = true;
                                                valid_written += 1;
                                            }
                                        }
                                        _ => {}
                                    }
                                }
                            }
                        }
                    }

                    write_dataset_raw_bytes(
                        &first_ds,
                        &dst_parent,
                        ds_name,
                        &out_shape,
                        &out_bytes,
                        explicit_fill.as_deref(),
                    )
                    .map_err(NisarL2MosaicError::Io)?;
                    let expected_valid_count =
                        count_valid_elements(&out_bytes, kind, explicit_fill.as_deref());
                    written_paths.insert(abs_ds.clone());
                    copied_abs_paths.push(abs_ds.clone());
                    datasets_mosaicked.push(abs_ds.clone());
                    expected_dataset_checks.push((
                        abs_ds.clone(),
                        out_shape,
                        kind,
                        expected_valid_count,
                    ));
                    overlap_stats.push(MosaicOverlapStats {
                        dataset_path: abs_ds,
                        overlap_pixels,
                        valid_pixels_written: valid_written,
                        max_abs_diff,
                    });
                }
            }
        }

        // Update identification metadata & record mosaic provenance.
        if let Ok(dst_ident) = dst_band.group("identification") {
            if let Some(ref wkt) = bounding_polygon_wkt {
                if dst_ident.dataset("boundingPolygon").is_ok() {
                    let _ = write_scalar_string_preserving_kind(&dst_ident, "boundingPolygon", wkt);
                } else if let Ok(v) = VarLenUnicode::from_str(wkt) {
                    if let Ok(ds) = dst_ident
                        .new_dataset::<VarLenUnicode>()
                        .create("boundingPolygon")
                    {
                        let _ = ds.write_scalar(&v);
                    }
                }
            }
            if dst_ident.dataset("granuleId").is_ok() {
                let _ =
                    write_scalar_string_preserving_kind(&dst_ident, "granuleId", &canonical_stem);
            }
            if dst_ident.dataset("listOfFrequencies").is_ok() {
                let src_list_ds = anchor_file
                    .dataset(&format!(
                        "/science/{primary_band}/identification/listOfFrequencies"
                    ))
                    .ok();
                let mut merged_freqs: Vec<String> = Vec::new();
                for f in plans_by_freq.keys() {
                    let code = f.strip_prefix("frequency").unwrap_or(f.as_str()).to_owned();
                    if !merged_freqs.contains(&code) {
                        merged_freqs.push(code);
                    }
                }
                let _ = write_fixed_ascii_list_with_source(
                    &dst_ident,
                    "listOfFrequencies",
                    &merged_freqs,
                    src_list_ds.as_ref(),
                );
            }
            if let Some(min_start) = files
                .iter()
                .filter_map(|f| {
                    f.dataset(&format!(
                        "/science/{primary_band}/identification/zeroDopplerStartTime"
                    ))
                    .ok()
                    .and_then(|d| read_scalar_string(&d).ok())
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                })
                .min()
            {
                if dst_ident.dataset("zeroDopplerStartTime").is_ok() {
                    let _ = write_scalar_string_preserving_kind(
                        &dst_ident,
                        "zeroDopplerStartTime",
                        &min_start,
                    );
                }
            }
            if let Some(max_end) = files
                .iter()
                .filter_map(|f| {
                    f.dataset(&format!(
                        "/science/{primary_band}/identification/zeroDopplerEndTime"
                    ))
                    .ok()
                    .and_then(|d| read_scalar_string(&d).ok())
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                })
                .max()
            {
                if dst_ident.dataset("zeroDopplerEndTime").is_ok() {
                    let _ = write_scalar_string_preserving_kind(
                        &dst_ident,
                        "zeroDopplerEndTime",
                        &max_end,
                    );
                }
            }

            let _ = write_u32_1d(&dst_ident, "mosaicFrameNumbers", &sorted_frames_for_name);
            if let Ok(fa) = FixedAscii::<32>::from_ascii(frame_span_token.as_bytes()) {
                if let Ok(ds) = dst_ident
                    .new_dataset::<FixedAscii<32>>()
                    .create("mosaicFrameSpan")
                {
                    let _ = ds.write_scalar(&fa);
                }
            }
            let _ = write_fixed_ascii_list_with_source(
                &dst_ident,
                "sourceGranules",
                &source_granule_ids,
                None,
            );
            let frames_csv = sorted_frames_for_name
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(",");
            let mosaic_identity_digest = compute_mosaic_identity_digest(&MosaicIdentityInput {
                product_level: &primary_level,
                band: &primary_band,
                sorted_frames: &sorted_frames_for_name,
                source_granule_ids: &source_granule_ids,
                aoi_bbox_wgs84: req.aoi_bbox_wgs84,
                merged_epsg: merged_epsg_opt,
                datasets_mosaicked: &datasets_mosaicked,
                axis_checks: &expected_axis_checks,
            });
            let gunw_json =
                serde_json::to_string(&gunw_phase_offsets).unwrap_or_else(|_| "[]".to_owned());
            for obj_id in [dst.id(), dst_ident.id()] {
                let _ = write_u8_attr(obj_id, "eostage_mosaic", 1);
                let _ = write_str_attr(obj_id, "eostage_mosaic_frame_span", &frame_span_token);
                let _ = write_str_attr(obj_id, "eostage_mosaic_frames", &frames_csv);
                let _ = write_u32_attr(
                    obj_id,
                    "eostage_mosaic_anchor_frame",
                    frame_numbers[anchor_frame_idx],
                );
                let _ = write_str_attr(
                    obj_id,
                    "eostage_mosaic_anchor_reason",
                    &anchor_order.selection_reason,
                );
                let _ = write_str_attr(obj_id, "eostage_mosaic_identity", &mosaic_identity_digest);
                let _ = write_str_attr(obj_id, "eostage_mosaic_gunw_offsets_json", &gunw_json);
            }
            if dst_ident.dataset("frameNumber").is_err() {
                if let Ok(ds) = dst_ident.new_dataset::<u32>().create("frameNumber") {
                    let _ = ds.write_scalar(&frame_numbers[anchor_frame_idx]);
                }
            }
        }

        let _ = std::marker::PhantomData::<VarLenAscii>;

        rebuild_dimension_scales(anchor_file, &dst, &copied_abs_paths);
        dst.flush()
            .map_err(|err| NisarL2MosaicError::Io(format!("HDF5 flush failed: {err}")))?;
        (path, guard)
    };

    drop(files);

    // Ensure the exact expected set of input 2D/3D rasters was mosaicked (none silently dropped).
    let actual_raster_set: BTreeSet<String> = datasets_mosaicked.iter().cloned().collect();
    if actual_raster_set != expected_raster_paths {
        let missing: Vec<String> = expected_raster_paths
            .difference(&actual_raster_set)
            .cloned()
            .collect();
        return Err(NisarL2MosaicError::InconsistentRasterSchema {
            dataset: missing.join(","),
            reason: "stitched raster set did not match expected input raster set".to_owned(),
        });
    }

    // Deep read-back verification of ALL grids, axes, identification provenance, root
    // attributes, AND full dataset payloads + valid-pixel coverage BEFORE promoting `.part`!
    {
        let verify = H5File::open(&part_path).map_err(|err| {
            NisarL2MosaicError::Io(format!("mosaic read-back verification failed: {err}"))
        })?;
        let _ = verify
            .group(&format!("/science/{primary_band}/{primary_level}/grids"))
            .map_err(|err| {
                NisarL2MosaicError::Io(format!("mosaic missing grids group on verify: {err}"))
            })?;
        let ident = verify
            .group(&format!("/science/{primary_band}/identification"))
            .map_err(|err| {
                NisarL2MosaicError::Io(format!(
                    "mosaic missing identification group on verify: {err}"
                ))
            })?;
        for req_meta in ["mosaicFrameSpan", "mosaicFrameNumbers", "sourceGranules"] {
            ident.dataset(req_meta).map_err(|err| {
                NisarL2MosaicError::Io(format!(
                    "mosaic missing identification/{req_meta} on verify: {err}"
                ))
            })?;
        }
        let root_attrs = verify.attr_names().unwrap_or_default();
        for req_attr in [
            "eostage_mosaic",
            "eostage_mosaic_frame_span",
            "eostage_mosaic_anchor_frame",
        ] {
            if !root_attrs.iter().any(|a| a == req_attr) {
                return Err(NisarL2MosaicError::Io(format!(
                    "mosaic missing root provenance attribute '{req_attr}'"
                )));
            }
        }
        for (axis_path, expected_len, expected_first, expected_last) in &expected_axis_checks {
            let ds = verify.dataset(axis_path).map_err(|err| {
                NisarL2MosaicError::Io(format!("mosaic missing axis {axis_path}: {err}"))
            })?;
            let vals: Vec<f64> = ds.read_raw().map_err(|err| {
                NisarL2MosaicError::Io(format!("mosaic unreadable axis {axis_path}: {err}"))
            })?;
            if vals.len() != *expected_len
                || vals.first().copied() != Some(*expected_first)
                || vals.last().copied() != Some(*expected_last)
            {
                return Err(NisarL2MosaicError::Io(format!(
                    "mosaic axis mismatch for {axis_path}: len={} expected={expected_len}",
                    vals.len()
                )));
            }
        }
        for (ds_path, expected_shape, expected_kind, expected_valid) in &expected_dataset_checks {
            let ds = verify.dataset(ds_path).map_err(|err| {
                NisarL2MosaicError::Io(format!("mosaic missing dataset {ds_path}: {err}"))
            })?;
            let (read_shape, read_buf, read_kind) = read_dataset_raw_bytes(&ds).map_err(|err| {
                NisarL2MosaicError::Io(format!("mosaic payload read failed for {ds_path}: {err}"))
            })?;
            if read_shape != *expected_shape {
                return Err(NisarL2MosaicError::Io(format!(
                    "mosaic dataset shape mismatch for {ds_path}: got {read_shape:?}, expected {expected_shape:?}"
                )));
            }
            if read_kind != *expected_kind {
                return Err(NisarL2MosaicError::Io(format!(
                    "mosaic dataset dtype mismatch for {ds_path}: got {read_kind:?}, expected {expected_kind:?}"
                )));
            }
            let expected_bytes = expected_shape
                .iter()
                .try_fold(1usize, |acc, &d| acc.checked_mul(d))
                .and_then(|n| n.checked_mul(expected_kind.elem_size()))
                .ok_or_else(|| NisarL2MosaicError::Io("verify byte overflow".to_owned()))?;
            if read_buf.len() != expected_bytes {
                return Err(NisarL2MosaicError::Io(format!(
                    "mosaic payload byte length mismatch for {ds_path}: got {}, expected {expected_bytes}",
                    read_buf.len()
                )));
            }
            let read_fill = read_explicit_fill_bytes(&ds, read_kind);
            let actual_valid = count_valid_elements(&read_buf, read_kind, read_fill.as_deref());
            if actual_valid != *expected_valid {
                return Err(NisarL2MosaicError::Io(format!(
                    "mosaic payload coverage mismatch for {ds_path}: got {actual_valid} valid elements, expected {expected_valid}"
                )));
            }
        }
    }

    // Re-verify non-symlink invariants right before collision-safe promotion.
    check_target_not_symlink(&target_path).map_err(NisarL2MosaicError::UnsafePath)?;
    let part_meta =
        verify_regular_non_symlink(&part_path).map_err(NisarL2MosaicError::UnsafePath)?;
    let staged_bytes = part_meta.len();
    if staged_bytes == 0 {
        return Err(NisarL2MosaicError::Io(
            "mosaic staging file is unexpectedly empty".to_owned(),
        ));
    }
    let mosaic_identity_digest = compute_mosaic_identity_digest(&MosaicIdentityInput {
        product_level: &primary_level,
        band: &primary_band,
        sorted_frames: &sorted_frames_for_name,
        source_granule_ids: &source_granule_ids,
        aoi_bbox_wgs84: req.aoi_bbox_wgs84,
        merged_epsg: merged_epsg_opt,
        datasets_mosaicked: &datasets_mosaicked,
        axis_checks: &expected_axis_checks,
    });
    let (final_path, final_filename, output_bytes, _promoted_new) = promote_mosaic_no_clobber(
        &part_path,
        &req.output_dir,
        &output_filename,
        &mosaic_identity_digest,
        staged_bytes,
    )?;
    part_guard.disarm();

    Ok(NisarL2MosaicResult {
        output_path: final_path,
        output_filename: final_filename,
        output_bytes,
        band: primary_band,
        product_level: primary_level,
        frame_numbers: sorted_frames_for_name,
        frame_span_token,
        primary_anchor_frame: frame_numbers[anchor_frame_idx],
        primary_anchor_granule_id: source_granule_ids[anchor_frame_idx].clone(),
        anchor_selection_reason: anchor_order.selection_reason,
        merged_epsg: merged_epsg_opt.unwrap_or(0),
        primary_grid_shape: primary_grid_shape.unwrap_or([0, 0]),
        bounding_polygon_wkt,
        datasets_mosaicked,
        overlap_stats,
        gunw_phase_offsets,
    })
}

type ManifestMemberDigestKey = (String, u32, Option<String>);
type ManifestGroupDigestKey = (String, Option<String>, Vec<ManifestMemberDigestKey>);

fn compute_multiframe_manifest_digest(manifest: &insar_core::NisarMultiframeManifest) -> String {
    let mut groups: Vec<ManifestGroupDigestKey> = manifest
        .groups
        .iter()
        .map(|g| {
            let mut members: Vec<ManifestMemberDigestKey> = g
                .members
                .iter()
                .map(|m| (m.granule_id.clone(), m.frame, m.output_file.clone()))
                .collect();
            members.sort();
            (g.group_id.clone(), g.mosaic_output_file.clone(), members)
        })
        .collect();
    groups.sort();
    let payload = serde_json::json!({
        "schema_version": manifest.schema_version,
        "product_level": manifest.product_level,
        "band": manifest.band,
        "product_class": manifest.product_class,
        "bbox_wgs84": canonicalize_bbox_for_identity(manifest.bbox_wgs84),
        "groups": groups,
    });
    let bytes = serde_json::to_vec(&payload).unwrap_or_default();
    format!("{:x}", Sha256::digest(bytes))
}

fn manifest_is_compatible_same_run(
    existing: &insar_core::NisarMultiframeManifest,
    incoming: &insar_core::NisarMultiframeManifest,
) -> bool {
    if existing.product_level != incoming.product_level
        || existing.band != incoming.band
        || existing.product_class != incoming.product_class
        || canonicalize_bbox_for_identity(existing.bbox_wgs84)
            != canonicalize_bbox_for_identity(incoming.bbox_wgs84)
    {
        return false;
    }
    let existing_groups: BTreeMap<&str, &insar_core::NisarMultiframeManifestGroup> = existing
        .groups
        .iter()
        .map(|g| (g.group_id.as_str(), g))
        .collect();
    let mut incoming_groups: BTreeMap<&str, &insar_core::NisarMultiframeManifestGroup> = incoming
        .groups
        .iter()
        .map(|g| (g.group_id.as_str(), g))
        .collect();
    if existing_groups.len() != incoming_groups.len() {
        return false;
    }
    for (gid, ex_group) in &existing_groups {
        let Some(in_group) = incoming_groups.remove(gid) else {
            return false;
        };
        if let (Some(old_m), Some(new_m)) = (
            ex_group.mosaic_output_file.as_deref(),
            in_group.mosaic_output_file.as_deref(),
        ) {
            if old_m != new_m {
                return false;
            }
        }
        let ex_members: BTreeMap<&str, Option<&str>> = ex_group
            .members
            .iter()
            .map(|m| (m.granule_id.as_str(), m.output_file.as_deref()))
            .collect();
        let in_members: BTreeMap<&str, Option<&str>> = in_group
            .members
            .iter()
            .map(|m| (m.granule_id.as_str(), m.output_file.as_deref()))
            .collect();
        if ex_members.len() != in_members.len() {
            return false;
        }
        for (mid, old_out) in ex_members {
            let Some(new_out) = in_members.get(mid) else {
                return false;
            };
            if let (Some(old_file), Some(new_file)) = (old_out, *new_out) {
                if old_file != new_file {
                    return false;
                }
            }
        }
    }
    true
}

/// Writes `multiframe_manifest.json` atomically via an exclusively created unique temp file.
///
/// Updates an existing `multiframe_manifest.json` only when it belongs to the same run
/// (matching product level, band, class, bbox, groups, and compatible output filenames).
/// When an unrelated manifest already occupies `multiframe_manifest.json`, preserves it
/// intact and writes a collision-safe `multiframe_manifest-<8hex>.json`.
pub fn write_multiframe_manifest(
    output_dir: &Path,
    manifest: &insar_core::NisarMultiframeManifest,
) -> Result<PathBuf, String> {
    ensure_real_dir(output_dir)?;
    let (tmp_path, mut tmp_file) = create_exclusive_temp_file(output_dir, "multiframe_manifest")?;
    let mut guard = PartGuard::new(tmp_path.clone());
    let json = serde_json::to_vec_pretty(manifest)
        .map_err(|err| format!("serialize multiframe manifest failed: {err}"))?;
    tmp_file
        .write_all(&json)
        .and_then(|_| tmp_file.flush())
        .and_then(|_| tmp_file.sync_all())
        .map_err(|err| format!("write manifest temp failed: {err}"))?;
    drop(tmp_file);
    verify_regular_non_symlink(&tmp_path)?;

    let digest = compute_multiframe_manifest_digest(manifest);
    let suffix = &digest[..8];
    let try_manifest_slot = |filename: String| -> Result<Option<PathBuf>, String> {
        validate_safe_filename(&filename)?;
        let candidate = output_dir.join(&filename);
        check_target_not_symlink(&candidate)?;
        match try_promote_no_clobber_once(&tmp_path, &candidate)? {
            NoClobberPromoteOutcome::Promoted => Ok(Some(candidate)),
            NoClobberPromoteOutcome::TargetExists => {
                check_target_not_symlink(&candidate)?;
                let existing_matches = fs::read(&candidate)
                    .ok()
                    .and_then(|bytes| {
                        serde_json::from_slice::<insar_core::NisarMultiframeManifest>(&bytes).ok()
                    })
                    .is_some_and(|existing| manifest_is_compatible_same_run(&existing, manifest));
                if existing_matches {
                    fs::rename(&tmp_path, &candidate)
                        .map_err(|err| format!("rename manifest failed: {err}"))?;
                    Ok(Some(candidate))
                } else {
                    Ok(None)
                }
            }
        }
    };

    if let Some(path) = try_manifest_slot("multiframe_manifest.json".to_owned())? {
        guard.disarm();
        return Ok(path);
    }
    if let Some(path) = try_manifest_slot(format!("multiframe_manifest-{suffix}.json"))? {
        guard.disarm();
        return Ok(path);
    }
    for attempt in 2..=200_usize {
        if let Some(path) =
            try_manifest_slot(format!("multiframe_manifest-{suffix}-{attempt}.json"))?
        {
            guard.disarm();
            return Ok(path);
        }
    }
    Err("exhausted non-clobbering multiframe manifest filenames".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(label: &str) -> PathBuf {
        let seq = TEMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
        let nonce = unique_nonce_hex(label, seq);
        let dir = std::env::temp_dir().join(format!(
            "eostage_nisar_l2_mosaic_{label}_{}_{seq}_{nonce}",
            std::process::id(),
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn lock_hdf5_test() -> crate::Hdf5TestLockGuard {
        crate::HDF5_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    #[derive(Clone, Copy)]
    #[repr(C)]
    struct Complex64 {
        r: f32,
        i: f32,
    }

    #[derive(Clone, Copy)]
    #[repr(C)]
    struct Complex32 {
        r: u16,
        i: u16,
    }

    fn f32_to_f16_bits(val: f32) -> u16 {
        let b = val.to_bits();
        let sign = ((b >> 16) & 0x8000) as u16;
        let exp = ((b >> 23) & 0xff) as i32 - 127 + 15;
        let mant = b & 0x007f_ffff;
        if exp <= 0 {
            sign
        } else if exp >= 31 {
            sign | 0x7c00
        } else {
            sign | ((exp as u16) << 10) | ((mant >> 13) as u16)
        }
    }

    fn create_complex64_dataset(
        grp: &H5Group,
        name: &str,
        ny: usize,
        nx: usize,
        vals: &[Complex64],
    ) {
        let cname = CString::new(name).unwrap();
        let dims = [ny as u64, nx as u64];
        let _h5_lock = hdf5_sys::LOCK.lock();
        unsafe {
            let tid = hdf5_sys::h5t::H5Tcreate(hdf5_sys::h5t::H5T_class_t::H5T_COMPOUND, 8);
            let r_name = CString::new("r").unwrap();
            let i_name = CString::new("i").unwrap();
            hdf5_sys::h5t::H5Tinsert(tid, r_name.as_ptr(), 0, *hdf5_sys::h5t::H5T_NATIVE_FLOAT);
            hdf5_sys::h5t::H5Tinsert(tid, i_name.as_ptr(), 4, *hdf5_sys::h5t::H5T_NATIVE_FLOAT);
            let sid = H5Screate_simple(2, dims.as_ptr(), std::ptr::null());
            let did = H5Dcreate2(
                grp.id(),
                cname.as_ptr(),
                tid,
                sid,
                H5P_DEFAULT,
                H5P_DEFAULT,
                H5P_DEFAULT,
            );
            let rc = H5Dwrite(
                did,
                tid,
                H5S_ALL,
                H5S_ALL,
                H5P_DEFAULT,
                vals.as_ptr() as *const c_void,
            );
            assert!(rc >= 0);
            H5Dclose(did);
            H5Sclose(sid);
            H5Tclose(tid);
        }
    }

    fn create_complex32_dataset(
        grp: &H5Group,
        name: &str,
        ny: usize,
        nx: usize,
        vals: &[Complex32],
    ) {
        let cname = CString::new(name).unwrap();
        let dims = [ny as u64, nx as u64];
        let _h5_lock = hdf5_sys::LOCK.lock();
        unsafe {
            // IEEE-754 binary16 float datatype.
            let f16_tid = H5Tcopy(*hdf5_sys::h5t::H5T_IEEE_F32LE);
            assert!(f16_tid >= 0);
            assert!(hdf5_sys::h5t::H5Tset_fields(f16_tid, 15, 10, 5, 0, 10) >= 0);
            assert!(hdf5_sys::h5t::H5Tset_precision(f16_tid, 16) >= 0);
            assert!(hdf5_sys::h5t::H5Tset_size(f16_tid, 2) >= 0);
            assert!(hdf5_sys::h5t::H5Tset_ebias(f16_tid, 15) >= 0);

            let tid = hdf5_sys::h5t::H5Tcreate(hdf5_sys::h5t::H5T_class_t::H5T_COMPOUND, 4);
            let r_name = CString::new("r").unwrap();
            let i_name = CString::new("i").unwrap();
            assert!(hdf5_sys::h5t::H5Tinsert(tid, r_name.as_ptr(), 0, f16_tid) >= 0);
            assert!(hdf5_sys::h5t::H5Tinsert(tid, i_name.as_ptr(), 2, f16_tid) >= 0);
            let sid = H5Screate_simple(2, dims.as_ptr(), std::ptr::null());
            let did = H5Dcreate2(
                grp.id(),
                cname.as_ptr(),
                tid,
                sid,
                H5P_DEFAULT,
                H5P_DEFAULT,
                H5P_DEFAULT,
            );
            let rc = H5Dwrite(
                did,
                tid,
                H5S_ALL,
                H5S_ALL,
                H5P_DEFAULT,
                vals.as_ptr() as *const c_void,
            );
            assert!(rc >= 0);
            H5Dclose(did);
            H5Sclose(sid);
            H5Tclose(tid);
            H5Tclose(f16_tid);
        }
    }

    fn write_basic_nisar_meta(
        file: &H5File,
        band: &str,
        level: &str,
        granule_id: &str,
        frame_num: u32,
        epsg: i64,
        zdt: (&str, &str),
    ) -> H5Group {
        let (zdt_start, zdt_end) = zdt;
        let sci = file.create_group("science").unwrap();
        let bgrp = sci.create_group(band).unwrap();
        let ident = bgrp.create_group("identification").unwrap();
        let gid = FixedAscii::<128>::from_ascii(granule_id.as_bytes()).unwrap();
        ident
            .new_dataset::<FixedAscii<128>>()
            .create("granuleId")
            .unwrap()
            .write_scalar(&gid)
            .unwrap();
        ident
            .new_dataset::<u32>()
            .create("frameNumber")
            .unwrap()
            .write_scalar(&frame_num)
            .unwrap();
        let wkt = FixedAscii::<256>::from_ascii(
            b"POLYGON ((94.0 29.0, 94.1 29.0, 94.1 29.1, 94.0 29.1, 94.0 29.0))",
        )
        .unwrap();
        ident
            .new_dataset::<FixedAscii<256>>()
            .create("boundingPolygon")
            .unwrap()
            .write_scalar(&wkt)
            .unwrap();
        let zs = FixedAscii::<64>::from_ascii(zdt_start.as_bytes()).unwrap();
        let ze = FixedAscii::<64>::from_ascii(zdt_end.as_bytes()).unwrap();
        ident
            .new_dataset::<FixedAscii<64>>()
            .create("zeroDopplerStartTime")
            .unwrap()
            .write_scalar(&zs)
            .unwrap();
        ident
            .new_dataset::<FixedAscii<64>>()
            .create("zeroDopplerEndTime")
            .unwrap()
            .write_scalar(&ze)
            .unwrap();
        let freq_a = FixedAscii::<4>::from_ascii(b"A").unwrap();
        ident
            .new_dataset::<FixedAscii<4>>()
            .shape([1])
            .create("listOfFrequencies")
            .unwrap()
            .write_raw(&[freq_a])
            .unwrap();

        let lgrp = bgrp.create_group(level).unwrap();
        let meta = lgrp.create_group("metadata").unwrap();
        let orbit = meta.create_group("orbit").unwrap();
        orbit
            .new_dataset::<f64>()
            .shape([2])
            .create("time")
            .unwrap()
            .write_raw(&[0.0, 10.0])
            .unwrap();
        let _att = meta.create_group("attitude").unwrap();
        let _proc = meta.create_group("processingInformation").unwrap();

        let grids = lgrp.create_group("grids").unwrap();
        let freq = grids.create_group("frequencyA").unwrap();
        freq.new_dataset::<i64>()
            .create("projection")
            .unwrap()
            .write_scalar(&epsg)
            .unwrap();
        freq
    }

    fn write_axes(grp: &H5Group, x: &[f64], y: &[f64]) {
        grp.new_dataset::<f64>()
            .shape([x.len()])
            .create("xCoordinates")
            .unwrap()
            .write_raw(x)
            .unwrap();
        grp.new_dataset::<f64>()
            .shape([y.len()])
            .create("yCoordinates")
            .unwrap()
            .write_raw(y)
            .unwrap();
    }

    #[test]
    fn gslc_complex64_mosaic_preserves_exact_values_and_updates_metadata() {
        let _lock = lock_hdf5_test();
        let dir = temp_dir("gslc");
        let g73 = "NISAR_L2_PR_GSLC_037_163_D_073_2005_DHDH_A_20261206T225743_20261206T225818_P05036_N_F_J_001";
        let g74 = "NISAR_L2_PR_GSLC_037_163_D_074_2005_DHDH_A_20261206T225818_20261206T225853_P05036_N_F_J_001";
        let p73 = dir.join(format!("{g73}_SUBSET.h5"));
        let p74 = dir.join(format!("{g74}_SUBSET.h5"));

        let x: Vec<f64> = (0..6).map(|i| 500_000.0 + i as f64 * 10.0).collect();
        let y73: Vec<f64> = (0..6).map(|i| 3_250_000.0 - i as f64 * 10.0).collect();
        let y74: Vec<f64> = (4..10).map(|i| 3_250_000.0 - i as f64 * 10.0).collect();

        let vals73: Vec<Complex64> = (0..36)
            .map(|k| Complex64 {
                r: (k + 1) as f32,
                i: -(k as f32) * 0.5,
            })
            .collect();
        let vals74: Vec<Complex64> = (0..36)
            .map(|k| Complex64 {
                r: 100.0 + k as f32,
                i: 0.25 * k as f32,
            })
            .collect();

        {
            let f = H5File::create(&p73).unwrap();
            let grp = write_basic_nisar_meta(
                &f,
                "LSAR",
                "GSLC",
                g73,
                73,
                32646,
                (
                    "2026-12-06T22:57:43.000000000",
                    "2026-12-06T22:58:18.000000000",
                ),
            );
            write_axes(&grp, &x, &y73);
            create_complex64_dataset(&grp, "HH", 6, 6, &vals73);
        }
        {
            let f = H5File::create(&p74).unwrap();
            let grp = write_basic_nisar_meta(
                &f,
                "LSAR",
                "GSLC",
                g74,
                74,
                32646,
                (
                    "2026-12-06T22:58:18.000000000",
                    "2026-12-06T22:58:53.000000000",
                ),
            );
            write_axes(&grp, &x, &y74);
            create_complex64_dataset(&grp, "HH", 6, 6, &vals74);
        }

        let res = execute_nisar_l2_mosaic(&NisarL2MosaicRequest {
            input_paths: vec![p73, p74],
            product_level: "GSLC".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![73, 74],
            source_granule_ids: vec![g73.to_owned(), g74.to_owned()],
            aoi_bbox_wgs84: None,
            output_dir: dir.clone(),
            output_filename: None,
        })
        .expect("GSLC mosaic should succeed");

        assert!(res.output_filename.contains("_F073-074_"));
        assert!(res.output_filename.ends_with("_MOSAIC_SUBSET.h5"));
        assert_eq!(res.merged_epsg, 32646);
        assert_eq!(res.primary_grid_shape, [10, 6]);
        assert!(res.bounding_polygon_wkt.is_some());

        let out = H5File::open(&res.output_path).unwrap();
        let hh_ds = out
            .dataset("/science/LSAR/GSLC/grids/frequencyA/HH")
            .unwrap();
        let (shape, raw, kind) = read_dataset_raw_bytes(&hh_ds).unwrap();
        assert_eq!(kind, ScalarKind::Complex64);
        assert_eq!(shape, vec![10, 6]);
        let (_, _, re_ov, im_ov) = is_valid_complex_elem(&raw, 5 * 6 + 2, kind);
        assert_eq!(re_ov, vals73[5 * 6 + 2].r as f64);
        assert_eq!(im_ov, vals73[5 * 6 + 2].i as f64);
        let (_, _, re_s, im_s) = is_valid_complex_elem(&raw, 9 * 6 + 3, kind);
        assert_eq!(re_s, vals74[5 * 6 + 3].r as f64);
        assert_eq!(im_s, vals74[5 * 6 + 3].i as f64);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn gslc_complex32_binary16_mosaic_stitches_bit_exact_bytes() {
        let _lock = lock_hdf5_test();
        let dir = temp_dir("gslc_c32");
        let g73 = "NISAR_L2_PR_GSLC_037_163_D_073_2005_DHDH_A_20261206T225743_20261206T225818_P05036_N_F_J_001";
        let g74 = "NISAR_L2_PR_GSLC_037_163_D_074_2005_DHDH_A_20261206T225818_20261206T225853_P05036_N_F_J_001";
        let p73 = dir.join("c32_73.h5");
        let p74 = dir.join("c32_74.h5");

        let x: Vec<f64> = (0..4).map(|i| 500_000.0 + i as f64 * 10.0).collect();
        let y73: Vec<f64> = (0..4).map(|i| 3_250_000.0 - i as f64 * 10.0).collect();
        let y74: Vec<f64> = (2..6).map(|i| 3_250_000.0 - i as f64 * 10.0).collect();

        let vals73 = vec![
            Complex32 {
                r: f32_to_f16_bits(2.0),
                i: f32_to_f16_bits(-1.0),
            };
            16
        ];
        let vals74 = vec![
            Complex32 {
                r: f32_to_f16_bits(4.5),
                i: f32_to_f16_bits(3.0),
            };
            16
        ];

        for (p, gid, fnum, y, vals) in [
            (&p73, g73, 73, &y73, &vals73),
            (&p74, g74, 74, &y74, &vals74),
        ] {
            let f = H5File::create(p).unwrap();
            let grp = write_basic_nisar_meta(
                &f,
                "LSAR",
                "GSLC",
                gid,
                fnum,
                32646,
                ("2026-12-06T22:57:43", "2026-12-06T22:58:53"),
            );
            write_axes(&grp, &x, y);
            create_complex32_dataset(&grp, "HH", 4, 4, vals);
        }

        let res = execute_nisar_l2_mosaic(&NisarL2MosaicRequest {
            input_paths: vec![p73, p74],
            product_level: "GSLC".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![73, 74],
            source_granule_ids: vec![g73.to_owned(), g74.to_owned()],
            aoi_bbox_wgs84: None,
            output_dir: dir.clone(),
            output_filename: None,
        })
        .expect("complex32 mosaic should succeed");

        let out = H5File::open(&res.output_path).unwrap();
        let hh = out
            .dataset("/science/LSAR/GSLC/grids/frequencyA/HH")
            .unwrap();
        let (shape, raw, kind) = read_dataset_raw_bytes(&hh).unwrap();
        assert_eq!(kind, ScalarKind::Complex32);
        assert_eq!(shape, vec![6, 4]);
        let (_, _, r0, i0) = is_valid_complex_elem(&raw, 0, kind);
        assert_eq!((r0, i0), (2.0, -1.0));
        let (_, _, r5, i5) = is_valid_complex_elem(&raw, 5 * 4 + 1, kind);
        assert_eq!((r5, i5), (4.5, 3.0));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn gcov_preserves_valid_zero_values_without_explicit_fill_value() {
        let _lock = lock_hdf5_test();
        let dir = temp_dir("gcov_zero");
        let g73 = "NISAR_L2_PR_GCOV_037_163_D_073_2005_DHDH_A_20261206T225743_20261206T225818_P05036_N_F_J_001";
        let g74 = "NISAR_L2_PR_GCOV_037_163_D_074_2005_DHDH_A_20261206T225818_20261206T225853_P05036_N_F_J_001";
        let p73 = dir.join(format!("{g73}_SUBSET.h5"));
        let p74 = dir.join(format!("{g74}_SUBSET.h5"));

        let x: Vec<f64> = (0..4).map(|i| 500_000.0 + i as f64 * 20.0).collect();
        let y73: Vec<f64> = (0..4).map(|i| 3_250_000.0 - i as f64 * 20.0).collect();
        let y74: Vec<f64> = (2..6).map(|i| 3_250_000.0 - i as f64 * 20.0).collect();

        // Primary has valid 0.0 float and valid 0 integer in the overlap, plus one NaN hole!
        let mut hhhh73 = vec![1.5f32; 16];
        hhhh73[2 * 4 + 1] = 0.0; // MUST remain 0.0 (not overwritten by secondary!)
        hhhh73[3 * 4 + 1] = f32::NAN; // NaN hole MUST be filled by secondary!
        let mut mask73 = vec![1u8; 16];
        mask73[2 * 4 + 1] = 0; // No _FillValue -> MUST remain 0!

        let hhhh74 = vec![9.5f32; 16];
        let mask74 = vec![2u8; 16];

        for (p, gid, fnum, y, hhhh, mask) in [
            (&p73, g73, 73, &y73, &hhhh73, &mask73),
            (&p74, g74, 74, &y74, &hhhh74, &mask74),
        ] {
            let f = H5File::create(p).unwrap();
            let grp = write_basic_nisar_meta(
                &f,
                "LSAR",
                "GCOV",
                gid,
                fnum,
                32646,
                ("2026-12-06T22:57:43", "2026-12-06T22:58:53"),
            );
            write_axes(&grp, &x, y);
            grp.new_dataset::<f32>()
                .shape([4, 4])
                .create("HHHH")
                .unwrap()
                .write_raw(hhhh)
                .unwrap();
            grp.new_dataset::<u8>()
                .shape([4, 4])
                .create("mask")
                .unwrap()
                .write_raw(mask)
                .unwrap();
        }

        let res = execute_nisar_l2_mosaic(&NisarL2MosaicRequest {
            input_paths: vec![p73, p74],
            product_level: "GCOV".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![73, 74],
            source_granule_ids: vec![g73.to_owned(), g74.to_owned()],
            aoi_bbox_wgs84: None,
            output_dir: dir.clone(),
            output_filename: None,
        })
        .expect("GCOV mosaic should succeed");

        let out = H5File::open(&res.output_path).unwrap();
        let hhhh: Vec<f32> = out
            .dataset("/science/LSAR/GCOV/grids/frequencyA/HHHH")
            .unwrap()
            .read_raw()
            .unwrap();
        let mask: Vec<u8> = out
            .dataset("/science/LSAR/GCOV/grids/frequencyA/mask")
            .unwrap()
            .read_raw()
            .unwrap();
        assert_eq!(hhhh[2 * 4 + 1], 0.0, "valid 0.0 float must not be dropped");
        assert_eq!(hhhh[3 * 4 + 1], 9.5, "NaN hole must be filled by secondary");
        assert_eq!(
            mask[2 * 4 + 1],
            0,
            "valid 0 integer without _FillValue must not be dropped"
        );
        assert_eq!(mask[5 * 4 + 2], 2);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn gunw_nested_parent_axes_and_asymmetric_aoi_anchor_selection() {
        let _lock = lock_hdf5_test();
        let dir = temp_dir("gunw_nested_anchor");
        let g73 = "NISAR_L2_PR_GUNW_037_163_D_073_038_2005_SH_A_20261206T225743_20261206T225818_20261218T225743_20261218T225818_P05036_N_F_J_001";
        let g74 = "NISAR_L2_PR_GUNW_037_163_D_074_038_2005_SH_A_20261206T225818_20261206T225853_20261218T225818_20261218T225853_P05036_N_F_J_001";
        let p73 = dir.join(format!("{g73}_SUBSET.h5"));
        let p74 = dir.join(format!("{g74}_SUBSET.h5"));

        // Real NISAR layout: xCoordinates/yCoordinates live on `unwrappedInterferogram`,
        // while `unwrappedPhase`/`coherenceMagnitude`/`connectedComponents` live in child `HH/`.
        let nx = 6usize;
        let x: Vec<f64> = (0..nx).map(|i| 500_000.0 + i as f64 * 80.0).collect();
        // Frame 73: rows 0..8 (north); Frame 74: rows 4..16 (south, much larger inside AOI!)
        let y73: Vec<f64> = (0..8).map(|i| 3_250_000.0 - i as f64 * 80.0).collect();
        let y74: Vec<f64> = (4..16).map(|i| 3_250_000.0 - i as f64 * 80.0).collect();

        // Physical datum belongs to Frame 74! Frame 73 has an artificial +2*pi*3 offset.
        let true_phase =
            |global_r: usize, c: usize| -> f32 { (0.3 * global_r as f64 + 0.1 * c as f64) as f32 };
        let jump = 2.0 * PI * 3.0;
        let unw73: Vec<f32> = (0..8)
            .flat_map(|r| (0..nx).map(move |c| (true_phase(r, c) as f64 + jump) as f32))
            .collect();
        let unw74: Vec<f32> = (0..12)
            .flat_map(|r| (0..nx).map(move |c| true_phase(r + 4, c)))
            .collect();

        for (path, gid, fnum, y, unw, ny) in [
            (&p73, g73, 73, &y73, &unw73, 8usize),
            (&p74, g74, 74, &y74, &unw74, 12usize),
        ] {
            let f = H5File::create(path).unwrap();
            let freq = write_basic_nisar_meta(
                &f,
                "LSAR",
                "GUNW",
                gid,
                fnum,
                32646,
                ("2026-12-06T22:57:43", "2026-12-06T22:58:53"),
            );
            let unw_parent = freq.create_group("unwrappedInterferogram").unwrap();
            write_axes(&unw_parent, &x, y);
            let hh = unw_parent.create_group("HH").unwrap();
            hh.new_dataset::<f32>()
                .shape([ny, nx])
                .create("unwrappedPhase")
                .unwrap()
                .write_raw(unw)
                .unwrap();
            hh.new_dataset::<f32>()
                .shape([ny, nx])
                .create("coherenceMagnitude")
                .unwrap()
                .write_raw(&vec![0.88f32; ny * nx])
                .unwrap();
            hh.new_dataset::<u8>()
                .shape([ny, nx])
                .create("connectedComponents")
                .unwrap()
                .write_raw(&vec![1u8; ny * nx])
                .unwrap();
        }

        // AOI covers the full union, so Frame 74 has strictly larger AOI overlap (72 vs 48 cells).
        let (w_lon, s_lat) = unproject_xy_to_lonlat(500_000.0, 3_248_800.0, 32646).unwrap();
        let (e_lon, n_lat) = unproject_xy_to_lonlat(500_400.0, 3_250_000.0, 32646).unwrap();

        let res = execute_nisar_l2_mosaic(&NisarL2MosaicRequest {
            input_paths: vec![p73, p74],
            product_level: "GUNW".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![73, 74],
            source_granule_ids: vec![g73.to_owned(), g74.to_owned()],
            aoi_bbox_wgs84: Some([w_lon, s_lat, e_lon, n_lat]),
            output_dir: dir.clone(),
            output_filename: None,
        })
        .expect("nested GUNW mosaic should succeed");

        assert_eq!(res.primary_anchor_frame, 74, "Frame 74 must be anchor");
        assert_eq!(res.anchor_selection_reason, "largest_aoi_overlap");
        assert_eq!(res.gunw_phase_offsets.len(), 1);
        assert_eq!(res.gunw_phase_offsets[0].offset_mode, "integer_2pi");
        assert_eq!(res.gunw_phase_offsets[0].integer_cycles, -3);
        assert!(res.gunw_phase_offsets[0].median_residual_rad < 1e-5);

        let out = H5File::open(&res.output_path).unwrap();
        let merged_unw: Vec<f32> = out
            .dataset("/science/LSAR/GUNW/grids/frequencyA/unwrappedInterferogram/HH/unwrappedPhase")
            .unwrap()
            .read_raw()
            .unwrap();
        assert_eq!(merged_unw.len(), 16 * nx);
        for r in 0..16 {
            for c in 0..nx {
                let err = (merged_unw[r * nx + c] - true_phase(r, c)).abs();
                assert!(err < 1e-5, "seam error at ({r},{c}): {err}");
            }
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn gunw_exact_50_50_aoi_tie_breaks_deterministically() {
        let _lock = lock_hdf5_test();
        let dir = temp_dir("gunw_tie");
        let g73 = "NISAR_L2_PR_GUNW_037_163_D_073_038_2005_SH_A_20261206T225743_20261206T225818_20261218T225743_20261218T225818_P05036_N_F_J_001";
        let g74 = "NISAR_L2_PR_GUNW_037_163_D_074_038_2005_SH_A_20261206T225818_20261206T225853_20261218T225818_20261218T225853_P05036_N_F_J_001";
        let p73 = dir.join("tie_73.h5");
        let p74 = dir.join("tie_74.h5");

        let nx = 6usize;
        let x: Vec<f64> = (0..nx).map(|i| 500_000.0 + i as f64 * 80.0).collect();
        let y73: Vec<f64> = (0..8).map(|i| 3_250_000.0 - i as f64 * 80.0).collect();
        let y74: Vec<f64> = (4..12).map(|i| 3_250_000.0 - i as f64 * 80.0).collect();

        for (p, gid, fnum, y) in [(&p73, g73, 73, &y73), (&p74, g74, 74, &y74)] {
            let f = H5File::create(p).unwrap();
            let freq = write_basic_nisar_meta(
                &f,
                "LSAR",
                "GUNW",
                gid,
                fnum,
                32646,
                ("2026-12-06T22:57:43", "2026-12-06T22:58:53"),
            );
            let unw_parent = freq.create_group("unwrappedInterferogram").unwrap();
            write_axes(&unw_parent, &x, y);
            let hh = unw_parent.create_group("HH").unwrap();
            hh.new_dataset::<f32>()
                .shape([8, nx])
                .create("unwrappedPhase")
                .unwrap()
                .write_raw(&vec![1.0f32; 8 * nx])
                .unwrap();
            hh.new_dataset::<f32>()
                .shape([8, nx])
                .create("coherenceMagnitude")
                .unwrap()
                .write_raw(&vec![0.9f32; 8 * nx])
                .unwrap();
            hh.new_dataset::<u8>()
                .shape([8, nx])
                .create("connectedComponents")
                .unwrap()
                .write_raw(&vec![1u8; 8 * nx])
                .unwrap();
        }

        let (w_lon, s_lat) = unproject_xy_to_lonlat(500_000.0, 3_249_120.0, 32646).unwrap();
        let (e_lon, n_lat) = unproject_xy_to_lonlat(500_400.0, 3_250_000.0, 32646).unwrap();

        // Pass Frame 74 FIRST — deterministic tie-break must still pick Frame 73!
        let res = execute_nisar_l2_mosaic(&NisarL2MosaicRequest {
            input_paths: vec![p74, p73],
            product_level: "GUNW".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![74, 73],
            source_granule_ids: vec![g74.to_owned(), g73.to_owned()],
            aoi_bbox_wgs84: Some([w_lon, s_lat, e_lon, n_lat]),
            output_dir: dir.clone(),
            output_filename: None,
        })
        .expect("50/50 tie should resolve deterministically");
        assert_eq!(res.primary_anchor_frame, 73);
        assert_eq!(res.anchor_selection_reason, "tie_frame_number");
        assert!(res.output_filename.contains("_F073-074_"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn gunw_refuses_when_no_valid_high_coherence_tie_points() {
        let _lock = lock_hdf5_test();
        let dir = temp_dir("gunw_bad_tie");
        let p73 = dir.join("lowcoh_73.h5");
        let p74 = dir.join("lowcoh_74.h5");
        let out_dir = dir.join("out_bad_tie");

        let x: Vec<f64> = (0..6).map(|i| 500_000.0 + i as f64 * 80.0).collect();
        let y73: Vec<f64> = (0..6).map(|i| 3_250_000.0 - i as f64 * 80.0).collect();
        let y74: Vec<f64> = (4..10).map(|i| 3_250_000.0 - i as f64 * 80.0).collect();

        for (p, fnum, y) in [(&p73, 73, &y73), (&p74, 74, &y74)] {
            let f = H5File::create(p).unwrap();
            let freq = write_basic_nisar_meta(
                &f,
                "LSAR",
                "GUNW",
                "NISAR_L2_PR_GUNW_037_163_D_073_038_2005_SH_A_20261206T225743_20261206T225818_20261218T225743_20261218T225818_P05036_N_F_J_001",
                fnum,
                32646,
                ("2026-12-06T22:57:43", "2026-12-06T22:58:53"),
            );
            let unw_parent = freq.create_group("unwrappedInterferogram").unwrap();
            write_axes(&unw_parent, &x, y);
            let hh = unw_parent.create_group("HH").unwrap();
            hh.new_dataset::<f32>()
                .shape([6, 6])
                .create("unwrappedPhase")
                .unwrap()
                .write_raw(&vec![1.0f32; 36])
                .unwrap();
            // Low coherence (0.2 < 0.5) MUST be rejected!
            hh.new_dataset::<f32>()
                .shape([6, 6])
                .create("coherenceMagnitude")
                .unwrap()
                .write_raw(&vec![0.2f32; 36])
                .unwrap();
            hh.new_dataset::<u8>()
                .shape([6, 6])
                .create("connectedComponents")
                .unwrap()
                .write_raw(&vec![0u8; 36])
                .unwrap();
        }

        let err = execute_nisar_l2_mosaic(&NisarL2MosaicRequest {
            input_paths: vec![p73, p74],
            product_level: "GUNW".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![73, 74],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: None,
            output_dir: out_dir.clone(),
            output_filename: None,
        })
        .unwrap_err();
        assert!(matches!(
            err,
            NisarL2MosaicError::InsufficientGunwTiePoints { .. }
        ));
        assert!(err.is_geogrid_incompatibility());
        assert!(
            !out_dir
                .read_dir()
                .map(|mut d| d.any(|e| e
                    .ok()
                    .and_then(|x| x.file_name().to_str().map(|n| n.ends_with(".h5")))
                    .unwrap_or(false)))
                .unwrap_or(false),
            "no mosaic .h5 should be promoted on failed tie"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn refuses_cross_utm_and_incompatible_grid_spacing_without_side_effects() {
        let _lock = lock_hdf5_test();
        let dir = temp_dir("incompatible");
        let p_a = dir.join("f73.h5");
        let p_b = dir.join("f74_utm47.h5");
        let p_c = dir.join("f74_bad_step.h5");
        let p_d = dir.join("f74_bad_phase.h5");
        let out_dir = dir.join("out_should_not_exist");

        let x: Vec<f64> = (0..4).map(|i| 500_000.0 + i as f64 * 10.0).collect();
        let y_a: Vec<f64> = (0..4).map(|i| 3_250_000.0 - i as f64 * 10.0).collect();
        let y_b: Vec<f64> = (2..6).map(|i| 3_250_000.0 - i as f64 * 10.0).collect();
        let y_bad_step: Vec<f64> = (2..6).map(|i| 3_250_000.0 - i as f64 * 15.0).collect();
        let y_bad_phase: Vec<f64> = (2..6)
            .map(|i| 3_250_000.0 - i as f64 * 10.0 - 3.5)
            .collect();

        for (p, epsg, y) in [
            (&p_a, 32646, &y_a),
            (&p_b, 32647, &y_b),
            (&p_c, 32646, &y_bad_step),
            (&p_d, 32646, &y_bad_phase),
        ] {
            let f = H5File::create(p).unwrap();
            let grp = write_basic_nisar_meta(
                &f,
                "LSAR",
                "GCOV",
                "NISAR_L2_PR_GCOV_037_163_D_073_2005_DHDH_A_20261206T225743",
                73,
                epsg,
                ("2026-12-06T22:57:43", "2026-12-06T22:58:18"),
            );
            write_axes(&grp, &x, y);
            grp.new_dataset::<f32>()
                .shape([4, 4])
                .create("HHHH")
                .unwrap()
                .write_raw(&vec![1.0f32; 16])
                .unwrap();
        }

        let err_crs = execute_nisar_l2_mosaic(&NisarL2MosaicRequest {
            input_paths: vec![p_a.clone(), p_b],
            product_level: "GCOV".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![73, 74],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: None,
            output_dir: out_dir.clone(),
            output_filename: None,
        })
        .unwrap_err();
        assert!(matches!(
            err_crs,
            NisarL2MosaicError::IncompatibleCrs { .. }
        ));
        assert!(!out_dir.exists());

        let err_step = execute_nisar_l2_mosaic(&NisarL2MosaicRequest {
            input_paths: vec![p_a.clone(), p_c],
            product_level: "GCOV".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![73, 74],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: None,
            output_dir: out_dir.clone(),
            output_filename: None,
        })
        .unwrap_err();
        assert!(matches!(
            err_step,
            NisarL2MosaicError::IncompatibleGridSpacing { .. }
        ));
        assert!(!out_dir.exists());

        let err_phase = execute_nisar_l2_mosaic(&NisarL2MosaicRequest {
            input_paths: vec![p_a, p_d],
            product_level: "GCOV".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![73, 74],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: None,
            output_dir: out_dir.clone(),
            output_filename: None,
        })
        .unwrap_err();
        assert!(matches!(
            err_phase,
            NisarL2MosaicError::IncompatibleGridPhase { .. }
        ));
        assert!(!out_dir.exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn refuses_unsupported_2d_raster_dtype_without_silently_copying_frame1() {
        let _lock = lock_hdf5_test();
        let dir = temp_dir("unsupported_dtype");
        let p73 = dir.join("u73.h5");
        let p74 = dir.join("u74.h5");
        let out_dir = dir.join("out_unsupported");

        let x: Vec<f64> = (0..4).map(|i| 500_000.0 + i as f64 * 10.0).collect();
        let y73: Vec<f64> = (0..4).map(|i| 3_250_000.0 - i as f64 * 10.0).collect();
        let y74: Vec<f64> = (2..6).map(|i| 3_250_000.0 - i as f64 * 10.0).collect();

        for (p, fnum, y) in [(&p73, 73, &y73), (&p74, 74, &y74)] {
            let f = H5File::create(p).unwrap();
            let grp = write_basic_nisar_meta(
                &f,
                "LSAR",
                "GSLC",
                "NISAR_L2_PR_GSLC_037_163_D_073_2005_DHDH_A_20261206T225743",
                fnum,
                32646,
                ("2026-12-06T22:57:43", "2026-12-06T22:58:53"),
            );
            write_axes(&grp, &x, y);
            let cname = CString::new("weird3").unwrap();
            let dims = [4u64, 4u64];
            let payload = [0.0f32; 16 * 3];
            let _h5_lock = hdf5_sys::LOCK.lock();
            unsafe {
                let tid = hdf5_sys::h5t::H5Tcreate(hdf5_sys::h5t::H5T_class_t::H5T_COMPOUND, 12);
                for (name, off) in [("a", 0), ("b", 4), ("c", 8)] {
                    let cn = CString::new(name).unwrap();
                    hdf5_sys::h5t::H5Tinsert(
                        tid,
                        cn.as_ptr(),
                        off,
                        *hdf5_sys::h5t::H5T_NATIVE_FLOAT,
                    );
                }
                let sid = H5Screate_simple(2, dims.as_ptr(), std::ptr::null());
                let did = H5Dcreate2(
                    grp.id(),
                    cname.as_ptr(),
                    tid,
                    sid,
                    H5P_DEFAULT,
                    H5P_DEFAULT,
                    H5P_DEFAULT,
                );
                assert!(
                    H5Dwrite(
                        did,
                        tid,
                        H5S_ALL,
                        H5S_ALL,
                        H5P_DEFAULT,
                        payload.as_ptr() as *const c_void,
                    ) >= 0
                );
                H5Dclose(did);
                H5Sclose(sid);
                H5Tclose(tid);
            }
        }

        let err = execute_nisar_l2_mosaic(&NisarL2MosaicRequest {
            input_paths: vec![p73, p74],
            product_level: "GSLC".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![73, 74],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: None,
            output_dir: out_dir.clone(),
            output_filename: None,
        })
        .unwrap_err();
        assert!(matches!(
            err,
            NisarL2MosaicError::UnsupportedDatasetType { .. }
        ));
        assert!(err.is_geogrid_incompatibility());
        assert!(!out_dir.exists(), "zero side effects before rejection");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn refuses_non_l2_level_and_symlink_target() {
        let _lock = lock_hdf5_test();
        let err = execute_nisar_l2_mosaic(&NisarL2MosaicRequest {
            input_paths: vec![PathBuf::from("a.h5"), PathBuf::from("b.h5")],
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![73, 74],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: None,
            output_dir: std::env::temp_dir(),
            output_filename: None,
        })
        .unwrap_err();
        assert!(matches!(err, NisarL2MosaicError::UnsupportedLevel { .. }));

        #[cfg(unix)]
        {
            let dir = temp_dir("symlink_guard");
            let victim = dir.join("victim.json");
            fs::write(&victim, b"keep-me").unwrap();
            let link = dir.join("multiframe_manifest.json");
            std::os::unix::fs::symlink(&victim, &link).unwrap();

            let manifest = insar_core::NisarMultiframeManifest {
                schema_version: insar_core::NisarMultiframeManifest::SCHEMA_VERSION,
                product_level: "RSLC".to_owned(),
                band: "L".to_owned(),
                product_class: insar_core::NisarProductClass::L1,
                bbox_wgs84: [0.0, 0.0, 1.0, 1.0],
                groups: vec![],
            };
            let res = write_multiframe_manifest(&dir, &manifest);
            assert!(res.is_err(), "must refuse symlink manifest target");
            assert_eq!(fs::read(&victim).unwrap(), b"keep-me");
            let _ = fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn writes_l1_pass_grouped_multiframe_manifest_atomically() {
        let _lock = lock_hdf5_test();
        let dir = temp_dir("l1_manifest");
        let f73 = "NISAR_L1_PR_RSLC_037_163_D_073_2005_DHDH_A_20261206T225743_20261206T225818_P05036_N_F_J_001";
        let f74 = "NISAR_L1_PR_RSLC_037_163_D_074_2005_DHDH_A_20261206T225818_20261206T225853_P05036_N_F_J_001";
        let groups = insar_core::group_same_pass_adjacent_frames(&[f74.to_owned(), f73.to_owned()]);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].product_class, insar_core::NisarProductClass::L1);
        assert!(!groups[0].can_seamless_mosaic);

        let manifest = insar_core::NisarMultiframeManifest {
            schema_version: insar_core::NisarMultiframeManifest::SCHEMA_VERSION,
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            product_class: insar_core::NisarProductClass::L1,
            bbox_wgs84: [94.0, 29.0, 95.0, 30.0],
            groups: vec![insar_core::NisarMultiframeManifestGroup {
                group_id: groups[0].group_id.clone(),
                cycle: groups[0].cycle,
                track: groups[0].track,
                direction: groups[0].direction,
                frames: groups[0].frames.clone(),
                frame_span_token: groups[0].frame_span_token.clone(),
                pass_date: groups[0].pass_date.clone(),
                status: "pass_grouped_separate".to_owned(),
                mosaic_output_file: None,
                diagnostic: None,
                members: groups[0]
                    .member_ids
                    .iter()
                    .zip(groups[0].frames.iter())
                    .map(|(gid, f)| insar_core::NisarMultiframeManifestMember {
                        granule_id: gid.clone(),
                        frame: *f,
                        output_file: Some(format!("{gid}_SUBSET.h5")),
                    })
                    .collect(),
            }],
        };

        let path = write_multiframe_manifest(&dir, &manifest).expect("manifest write should work");
        assert_eq!(
            path.file_name().and_then(|s| s.to_str()),
            Some("multiframe_manifest.json")
        );
        let parsed: insar_core::NisarMultiframeManifest =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(parsed.groups.len(), 1);
        assert_eq!(parsed.groups[0].frames, vec![73, 74]);
        assert_eq!(parsed.groups[0].members.len(), 2);
        assert_eq!(parsed.groups[0].status, "pass_grouped_separate");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ignores_multi_element_fill_value_attribute_without_overflow() {
        let _lock = lock_hdf5_test();
        let dir = temp_dir("multi_elem_fill");
        let p73 = dir.join("m73.h5");
        let p74 = dir.join("m74.h5");

        let x: Vec<f64> = (0..4).map(|i| 500_000.0 + i as f64 * 20.0).collect();
        let y73: Vec<f64> = (0..4).map(|i| 3_250_000.0 - i as f64 * 20.0).collect();
        let y74: Vec<f64> = (2..6).map(|i| 3_250_000.0 - i as f64 * 20.0).collect();

        for (p, fnum, y, fill_val) in [(&p73, 73, &y73, 99.0f32), (&p74, 74, &y74, 2.5f32)] {
            let f = H5File::create(p).unwrap();
            let grp = write_basic_nisar_meta(
                &f,
                "LSAR",
                "GCOV",
                "NISAR_L2_PR_GCOV_037_163_D_073_2005_DHDH_A_20261206T225743",
                fnum,
                32646,
                ("2026-12-06T22:57:43", "2026-12-06T22:58:53"),
            );
            write_axes(&grp, &x, y);
            let ds = grp
                .new_dataset::<f32>()
                .shape([4, 4])
                .create("HHHH")
                .unwrap();
            ds.write_raw(&vec![fill_val; 16]).unwrap();
            // Attach a hostile 2-element `_FillValue` attribute [99.0, 100.0].
            if fnum == 73 {
                let cname = CString::new("_FillValue").unwrap();
                let dims = [2u64];
                let bad_fill = [99.0f32, 100.0f32];
                let _h5_lock = hdf5_sys::LOCK.lock();
                unsafe {
                    let sid = H5Screate_simple(1, dims.as_ptr(), std::ptr::null());
                    let aid = H5Acreate2(
                        ds.id(),
                        cname.as_ptr(),
                        *hdf5_sys::h5t::H5T_NATIVE_FLOAT,
                        sid,
                        H5P_DEFAULT,
                        H5P_DEFAULT,
                    );
                    assert!(aid >= 0);
                    assert!(
                        H5Awrite(
                            aid,
                            *hdf5_sys::h5t::H5T_NATIVE_FLOAT,
                            bad_fill.as_ptr() as *const c_void,
                        ) >= 0
                    );
                    H5Aclose(aid);
                    H5Sclose(sid);
                }
            }
        }

        let res = execute_nisar_l2_mosaic(&NisarL2MosaicRequest {
            input_paths: vec![p73, p74],
            product_level: "GCOV".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![73, 74],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: None,
            output_dir: dir.clone(),
            output_filename: None,
        })
        .expect("2-element _FillValue must be safely ignored without crash");

        let out = H5File::open(&res.output_path).unwrap();
        let vals: Vec<f32> = out
            .dataset("/science/LSAR/GCOV/grids/frequencyA/HHHH")
            .unwrap()
            .read_raw()
            .unwrap();
        assert_eq!(vals[0], 99.0, "ignored multi-element _FillValue keeps 99.0");
        assert_eq!(vals[23], 2.5);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn gunw_three_frame_chain_bridges_f74_before_f75() {
        let _lock = lock_hdf5_test();
        let dir = temp_dir("gunw_bfs_3frame");
        let nx = 6usize;
        let x: Vec<f64> = (0..nx).map(|i| 500_000.0 + i as f64 * 80.0).collect();

        // F73: rows 0..12 (12 rows = largest, anchor)
        // F74: rows 8..16  (8 rows  = smallest, bridge overlapping F73 on 8..12 and F75 on 12..16)
        // F75: rows 12..22 (10 rows = larger than F74, DISJOINT from F73!)
        // Without BFS, F75 would be attempted before F74 and fail/mis-anchor!
        let y73: Vec<f64> = (0..12).map(|i| 3_250_000.0 - i as f64 * 80.0).collect();
        let y74: Vec<f64> = (8..16).map(|i| 3_250_000.0 - i as f64 * 80.0).collect();
        let y75: Vec<f64> = (12..22).map(|i| 3_250_000.0 - i as f64 * 80.0).collect();

        let true_phase =
            |gr: usize, c: usize| -> f32 { (0.25 * gr as f64 + 0.05 * c as f64) as f32 };
        let unw73: Vec<f32> = (0..12)
            .flat_map(|r| (0..nx).map(move |c| true_phase(r, c)))
            .collect();
        let unw74: Vec<f32> = (8..16)
            .flat_map(|r| (0..nx).map(move |c| (true_phase(r, c) as f64 - 2.0 * PI * 2.0) as f32))
            .collect();
        let unw75: Vec<f32> = (12..22)
            .flat_map(|r| (0..nx).map(move |c| (true_phase(r, c) as f64 + 2.0 * PI * 5.0) as f32))
            .collect();

        let p73 = dir.join("c73.h5");
        let p74 = dir.join("c74.h5");
        let p75 = dir.join("c75.h5");
        for (p, fnum, y, unw, ny) in [
            (&p73, 73, &y73, &unw73, 12usize),
            (&p74, 74, &y74, &unw74, 8usize),
            (&p75, 75, &y75, &unw75, 10usize),
        ] {
            let f = H5File::create(p).unwrap();
            let freq = write_basic_nisar_meta(
                &f,
                "LSAR",
                "GUNW",
                &format!("NISAR_L2_PR_GUNW_037_163_D_{fnum:03}_038_2005_SH_A_20261206T225743_20261206T225818_20261218T225743_20261218T225818_P05036_N_F_J_001"),
                fnum,
                32646,
                ("2026-12-06T22:57:43", "2026-12-06T22:58:53"),
            );
            let unw_parent = freq.create_group("unwrappedInterferogram").unwrap();
            write_axes(&unw_parent, &x, y);
            let hh = unw_parent.create_group("HH").unwrap();
            hh.new_dataset::<f32>()
                .shape([ny, nx])
                .create("unwrappedPhase")
                .unwrap()
                .write_raw(unw)
                .unwrap();
            hh.new_dataset::<f32>()
                .shape([ny, nx])
                .create("coherenceMagnitude")
                .unwrap()
                .write_raw(&vec![0.9f32; ny * nx])
                .unwrap();
            hh.new_dataset::<u8>()
                .shape([ny, nx])
                .create("connectedComponents")
                .unwrap()
                .write_raw(&vec![1u8; ny * nx])
                .unwrap();
        }

        // Pad AOI slightly outside union so every cell is strictly contained (no UTM corner clipping).
        let (w_lon, s_lat) = unproject_xy_to_lonlat(499_800.0, 3_248_000.0, 32646).unwrap();
        let (e_lon, n_lat) = unproject_xy_to_lonlat(500_600.0, 3_250_500.0, 32646).unwrap();

        let res = execute_nisar_l2_mosaic(&NisarL2MosaicRequest {
            input_paths: vec![p73, p75, p74],
            product_level: "GUNW".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![73, 75, 74],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: Some([w_lon, s_lat, e_lon, n_lat]),
            output_dir: dir.clone(),
            output_filename: None,
        })
        .expect("3-frame BFS bridge mosaic should succeed");

        assert_eq!(res.primary_anchor_frame, 73);
        assert_eq!(res.gunw_phase_offsets.len(), 2);
        // BFS bridges F74 (index 2, +2 cycles) BEFORE F75 (index 1, -5 cycles)!
        assert_eq!(res.gunw_phase_offsets[0].secondary_frame_index, 2);
        assert_eq!(res.gunw_phase_offsets[0].integer_cycles, 2);
        assert_eq!(res.gunw_phase_offsets[1].secondary_frame_index, 1);
        assert_eq!(res.gunw_phase_offsets[1].integer_cycles, -5);

        let out = H5File::open(&res.output_path).unwrap();
        let merged_unw: Vec<f32> = out
            .dataset("/science/LSAR/GUNW/grids/frequencyA/unwrappedInterferogram/HH/unwrappedPhase")
            .unwrap()
            .read_raw()
            .unwrap();
        assert_eq!(merged_unw.len(), 22 * nx);
        for r in 0..22 {
            for c in 0..nx {
                let err = (merged_unw[r * nx + c] - true_phase(r, c)).abs();
                assert!(err < 1e-5, "3-frame seam error at ({r},{c}): {err}");
            }
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn gunw_refuses_when_quality_layer_missing() {
        let _lock = lock_hdf5_test();
        let dir = temp_dir("gunw_missing_qual");
        let p73 = dir.join("mq73.h5");
        let p74 = dir.join("mq74.h5");
        let x: Vec<f64> = (0..6).map(|i| 500_000.0 + i as f64 * 80.0).collect();
        let y73: Vec<f64> = (0..6).map(|i| 3_250_000.0 - i as f64 * 80.0).collect();
        let y74: Vec<f64> = (4..10).map(|i| 3_250_000.0 - i as f64 * 80.0).collect();

        for (p, fnum, y) in [(&p73, 73, &y73), (&p74, 74, &y74)] {
            let f = H5File::create(p).unwrap();
            let freq = write_basic_nisar_meta(
                &f,
                "LSAR",
                "GUNW",
                "NISAR_L2_PR_GUNW_037_163_D_073_038_2005_SH_A_20261206T225743_20261206T225818_20261218T225743_20261218T225818_P05036_N_F_J_001",
                fnum,
                32646,
                ("2026-12-06T22:57:43", "2026-12-06T22:58:53"),
            );
            let unw_parent = freq.create_group("unwrappedInterferogram").unwrap();
            write_axes(&unw_parent, &x, y);
            let hh = unw_parent.create_group("HH").unwrap();
            hh.new_dataset::<f32>()
                .shape([6, 6])
                .create("unwrappedPhase")
                .unwrap()
                .write_raw(&vec![1.0f32; 36])
                .unwrap();
            // Intentionally omit coherenceMagnitude and connectedComponents!
        }

        let err = execute_nisar_l2_mosaic(&NisarL2MosaicRequest {
            input_paths: vec![p73, p74],
            product_level: "GUNW".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![73, 74],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: None,
            output_dir: dir.clone(),
            output_filename: None,
        })
        .unwrap_err();
        assert!(matches!(
            err,
            NisarL2MosaicError::MissingGunwQualityLayer { .. }
        ));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn refuses_inconsistent_raster_schema_across_frames() {
        let _lock = lock_hdf5_test();
        let dir = temp_dir("bad_schema");
        let p73 = dir.join("s73.h5");
        let p74 = dir.join("s74.h5");
        let x: Vec<f64> = (0..4).map(|i| 500_000.0 + i as f64 * 10.0).collect();
        let y73: Vec<f64> = (0..4).map(|i| 3_250_000.0 - i as f64 * 10.0).collect();
        let y74: Vec<f64> = (2..6).map(|i| 3_250_000.0 - i as f64 * 10.0).collect();

        {
            let f = H5File::create(&p73).unwrap();
            let grp = write_basic_nisar_meta(
                &f,
                "LSAR",
                "GCOV",
                "NISAR_L2_PR_GCOV_037_163_D_073_2005_DHDH_A_20261206T225743",
                73,
                32646,
                ("2026-12-06T22:57:43", "2026-12-06T22:58:18"),
            );
            write_axes(&grp, &x, &y73);
            grp.new_dataset::<f32>()
                .shape([4, 4])
                .create("HHHH")
                .unwrap()
                .write_raw(&vec![1.0f32; 16])
                .unwrap();
        }
        {
            let f = H5File::create(&p74).unwrap();
            let grp = write_basic_nisar_meta(
                &f,
                "LSAR",
                "GCOV",
                "NISAR_L2_PR_GCOV_037_163_D_074_2005_DHDH_A_20261206T225818",
                74,
                32646,
                ("2026-12-06T22:58:18", "2026-12-06T22:58:53"),
            );
            write_axes(&grp, &x, &y74);
            // Mismatched dtype (f64 instead of f32)!
            grp.new_dataset::<f64>()
                .shape([4, 4])
                .create("HHHH")
                .unwrap()
                .write_raw(&vec![1.0f64; 16])
                .unwrap();
        }

        let err = execute_nisar_l2_mosaic(&NisarL2MosaicRequest {
            input_paths: vec![p73, p74],
            product_level: "GCOV".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![73, 74],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: None,
            output_dir: dir.clone(),
            output_filename: None,
        })
        .unwrap_err();
        assert!(matches!(
            err,
            NisarL2MosaicError::InconsistentRasterSchema { .. }
        ));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_frame_missing_required_grid_container_or_axes() {
        let _lock = lock_hdf5_test();
        let dir = temp_dir("missing_axes");
        let p73 = dir.join("ax73.h5");
        let p74 = dir.join("ax74.h5");
        let out_dir = dir.join("out_missing_axes");
        let x: Vec<f64> = (0..4).map(|i| 500_000.0 + i as f64 * 10.0).collect();
        let y73: Vec<f64> = (0..4).map(|i| 3_250_000.0 - i as f64 * 10.0).collect();

        {
            let f = H5File::create(&p73).unwrap();
            let grp = write_basic_nisar_meta(
                &f,
                "LSAR",
                "GCOV",
                "NISAR_L2_PR_GCOV_037_163_D_073_2005_DHDH_A_20261206T225743",
                73,
                32646,
                ("2026-12-06T22:57:43", "2026-12-06T22:58:18"),
            );
            write_axes(&grp, &x, &y73);
            grp.new_dataset::<f32>()
                .shape([4, 4])
                .create("HHHH")
                .unwrap()
                .write_raw(&vec![1.0f32; 16])
                .unwrap();
        }
        {
            // Frame 74 omits xCoordinates & yCoordinates!
            let f = H5File::create(&p74).unwrap();
            let grp = write_basic_nisar_meta(
                &f,
                "LSAR",
                "GCOV",
                "NISAR_L2_PR_GCOV_037_163_D_074_2005_DHDH_A_20261206T225818",
                74,
                32646,
                ("2026-12-06T22:58:18", "2026-12-06T22:58:53"),
            );
            grp.new_dataset::<f32>()
                .shape([4, 4])
                .create("HHHH")
                .unwrap()
                .write_raw(&vec![2.0f32; 16])
                .unwrap();
        }

        let err = execute_nisar_l2_mosaic(&NisarL2MosaicRequest {
            input_paths: vec![p73, p74],
            product_level: "GCOV".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![73, 74],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: None,
            output_dir: out_dir.clone(),
            output_filename: None,
        })
        .unwrap_err();
        assert!(matches!(
            err,
            NisarL2MosaicError::InconsistentRasterSchema { .. }
        ));
        assert!(!out_dir.exists(), "must fail before staging");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_asymmetric_1d_vs_2d_dataset_at_same_path() {
        let _lock = lock_hdf5_test();
        let dir = temp_dir("asym_rank");
        let p73 = dir.join("r73.h5");
        let p74 = dir.join("r74.h5");
        let x: Vec<f64> = (0..4).map(|i| 500_000.0 + i as f64 * 10.0).collect();
        let y73: Vec<f64> = (0..4).map(|i| 3_250_000.0 - i as f64 * 10.0).collect();
        let y74: Vec<f64> = (2..6).map(|i| 3_250_000.0 - i as f64 * 10.0).collect();

        {
            let f = H5File::create(&p73).unwrap();
            let grp = write_basic_nisar_meta(
                &f,
                "LSAR",
                "GCOV",
                "NISAR_L2_PR_GCOV_037_163_D_073_2005_DHDH_A_20261206T225743",
                73,
                32646,
                ("2026-12-06T22:57:43", "2026-12-06T22:58:18"),
            );
            write_axes(&grp, &x, &y73);
            // Frame 73 stores `aux` as 1D.
            grp.new_dataset::<f32>()
                .shape([4])
                .create("aux")
                .unwrap()
                .write_raw(&[1.0f32, 2.0, 3.0, 4.0])
                .unwrap();
        }
        {
            let f = H5File::create(&p74).unwrap();
            let grp = write_basic_nisar_meta(
                &f,
                "LSAR",
                "GCOV",
                "NISAR_L2_PR_GCOV_037_163_D_074_2005_DHDH_A_20261206T225818",
                74,
                32646,
                ("2026-12-06T22:58:18", "2026-12-06T22:58:53"),
            );
            write_axes(&grp, &x, &y74);
            // Frame 74 stores `aux` as 2D!
            grp.new_dataset::<f32>()
                .shape([4, 4])
                .create("aux")
                .unwrap()
                .write_raw(&vec![2.0f32; 16])
                .unwrap();
        }

        let err = execute_nisar_l2_mosaic(&NisarL2MosaicRequest {
            input_paths: vec![p73, p74],
            product_level: "GCOV".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![73, 74],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: None,
            output_dir: dir.clone(),
            output_filename: None,
        })
        .unwrap_err();
        assert!(matches!(
            err,
            NisarL2MosaicError::InconsistentRasterSchema { .. }
        ));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn gunw_rejects_tie_when_anchor_lacks_coherence_even_if_secondary_is_high() {
        let _lock = lock_hdf5_test();
        let dir = temp_dir("gunw_donor_coh");
        let p73 = dir.join("dc73.h5");
        let p74 = dir.join("dc74.h5");
        let nx = 6usize;
        let x: Vec<f64> = (0..nx).map(|i| 500_000.0 + i as f64 * 80.0).collect();
        let y73: Vec<f64> = (0..8).map(|i| 3_250_000.0 - i as f64 * 80.0).collect();
        let y74: Vec<f64> = (4..12).map(|i| 3_250_000.0 - i as f64 * 80.0).collect();

        // Anchor (F73) has NaN coherence in the overlap rows 4..8, while secondary (F74) has 0.95!
        let mut coh73 = vec![0.9f32; 8 * nx];
        for r in 4..8 {
            for c in 0..nx {
                coh73[r * nx + c] = f32::NAN;
            }
        }
        let coh74 = vec![0.95f32; 8 * nx];

        for (p, fnum, y, coh) in [(&p73, 73, &y73, &coh73), (&p74, 74, &y74, &coh74)] {
            let f = H5File::create(p).unwrap();
            let freq = write_basic_nisar_meta(
                &f,
                "LSAR",
                "GUNW",
                &format!("NISAR_L2_PR_GUNW_037_163_D_{fnum:03}_038_2005_SH_A_20261206T225743_20261206T225818_20261218T225743_20261218T225818_P05036_N_F_J_001"),
                fnum,
                32646,
                ("2026-12-06T22:57:43", "2026-12-06T22:58:53"),
            );
            let unw_parent = freq.create_group("unwrappedInterferogram").unwrap();
            write_axes(&unw_parent, &x, y);
            let hh = unw_parent.create_group("HH").unwrap();
            hh.new_dataset::<f32>()
                .shape([8, nx])
                .create("unwrappedPhase")
                .unwrap()
                .write_raw(&vec![1.0f32; 8 * nx])
                .unwrap();
            hh.new_dataset::<f32>()
                .shape([8, nx])
                .create("coherenceMagnitude")
                .unwrap()
                .write_raw(coh)
                .unwrap();
            hh.new_dataset::<u8>()
                .shape([8, nx])
                .create("connectedComponents")
                .unwrap()
                .write_raw(&vec![1u8; 8 * nx])
                .unwrap();
        }

        let err = execute_nisar_l2_mosaic(&NisarL2MosaicRequest {
            input_paths: vec![p73, p74],
            product_level: "GUNW".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![73, 74],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: None,
            output_dir: dir.clone(),
            output_filename: None,
        })
        .unwrap_err();
        assert!(matches!(
            err,
            NisarL2MosaicError::InsufficientGunwTiePoints { found: 0, .. }
        ));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_1d_string_vs_2d_float_at_same_path_before_staging() {
        let _lock = lock_hdf5_test();
        let dir = temp_dir("str1d_vs_f2d");
        let p73 = dir.join("sf73.h5");
        let p74 = dir.join("sf74.h5");
        let out_dir = dir.join("out_must_not_exist");
        let x: Vec<f64> = (0..4).map(|i| 500_000.0 + i as f64 * 10.0).collect();
        let y73: Vec<f64> = (0..4).map(|i| 3_250_000.0 - i as f64 * 10.0).collect();
        let y74: Vec<f64> = (2..6).map(|i| 3_250_000.0 - i as f64 * 10.0).collect();

        {
            let f = H5File::create(&p73).unwrap();
            let grp = write_basic_nisar_meta(
                &f,
                "LSAR",
                "GCOV",
                "NISAR_L2_PR_GCOV_037_163_D_073_2005_DHDH_A_20261206T225743",
                73,
                32646,
                ("2026-12-06T22:57:43", "2026-12-06T22:58:18"),
            );
            write_axes(&grp, &x, &y73);
            // Frame 73 stores `conflict_layer` as a 1D string dataset!
            let s = FixedAscii::<16>::from_ascii(b"hello").unwrap();
            grp.new_dataset::<FixedAscii<16>>()
                .shape([1])
                .create("conflict_layer")
                .unwrap()
                .write_raw(&[s])
                .unwrap();
        }
        {
            let f = H5File::create(&p74).unwrap();
            let grp = write_basic_nisar_meta(
                &f,
                "LSAR",
                "GCOV",
                "NISAR_L2_PR_GCOV_037_163_D_074_2005_DHDH_A_20261206T225818",
                74,
                32646,
                ("2026-12-06T22:58:18", "2026-12-06T22:58:53"),
            );
            write_axes(&grp, &x, &y74);
            // Frame 74 stores `conflict_layer` as a 2D float32 raster!
            grp.new_dataset::<f32>()
                .shape([4, 4])
                .create("conflict_layer")
                .unwrap()
                .write_raw(&vec![1.0f32; 16])
                .unwrap();
        }

        let err = execute_nisar_l2_mosaic(&NisarL2MosaicRequest {
            input_paths: vec![p73, p74],
            product_level: "GCOV".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![73, 74],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: None,
            output_dir: out_dir.clone(),
            output_filename: None,
        })
        .unwrap_err();
        assert!(matches!(
            err,
            NisarL2MosaicError::InconsistentRasterSchema { .. }
        ));
        assert!(
            !out_dir.exists(),
            "must reject 1D string vs 2D float BEFORE creating output_dir or staging .part"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn gunw_uint16_connected_components_with_int64_fill_value_backfills_anchor() {
        let _guard = lock_hdf5_test();
        let dir = temp_dir("gunw_u16_i64_fill");
        let p73 = dir.join("NISAR_L2_PR_GUNW_036_163_D_073_037_2000_SH.h5");
        let p74 = dir.join("NISAR_L2_PR_GUNW_036_163_D_074_037_2000_SH.h5");
        let out_dir = dir.join("out");

        let x = [600000.0, 600080.0, 600160.0, 600240.0];
        let y = [
            3300000.0, 3299920.0, 3299840.0, 3299760.0, 3299680.0, 3299600.0,
        ];

        let write_frame =
            |path: &Path, granule: &str, frame: u32, unw: &[f32], coh: &[f32], cc: &[u16]| {
                let f = H5File::create(path).unwrap();
                let grp = write_basic_nisar_meta(
                    &f,
                    "LSAR",
                    "GUNW",
                    granule,
                    frame,
                    32646,
                    ("2026-12-10T12:24:28", "2026-12-10T12:24:57"),
                );
                let unw_grp = grp.create_group("unwrappedInterferogram").unwrap();
                write_axes(&unw_grp, &x, &y);
                let hh = unw_grp.create_group("HH").unwrap();
                hh.new_dataset::<f32>()
                    .shape([6, 4])
                    .create("unwrappedPhase")
                    .unwrap()
                    .write_raw(unw)
                    .unwrap();
                hh.new_dataset::<f32>()
                    .shape([6, 4])
                    .create("coherenceMagnitude")
                    .unwrap()
                    .write_raw(coh)
                    .unwrap();
                let cc_ds = hh
                    .new_dataset::<u16>()
                    .shape([6, 4])
                    .create("connectedComponents")
                    .unwrap();
                cc_ds.write_raw(cc).unwrap();
                // Store _FillValue=65535 as scalar int64 (matches real NASA NISAR GUNW!).
                cc_ds
                    .new_attr::<i64>()
                    .create("_FillValue")
                    .unwrap()
                    .write_scalar(&65535i64)
                    .unwrap();
            };

        // Frame 74 has more valid phase pixels (anchor), but row 0 has cc=65535 (fill).
        let mut unw74 = vec![1.0f32; 24];
        for v in &mut unw74[0..4] {
            *v = f32::NAN;
        }
        let coh74 = vec![0.9f32; 24];
        let mut cc74 = vec![2u16; 24];
        for v in &mut cc74[0..4] {
            *v = 65535u16;
        }

        // Frame 73 covers rows 0..4 (overlap rows 1..4 = 12 high-coh cc>0 px), fills row 0 with cc=8.
        let mut unw73 = vec![f32::NAN; 24];
        let mut coh73 = vec![f32::NAN; 24];
        let mut cc73 = vec![65535u16; 24];
        for i in 0..16 {
            unw73[i] = 1.0f32;
            coh73[i] = 0.9f32;
            cc73[i] = 8u16;
        }

        write_frame(
            &p73,
            "NISAR_L2_PR_GUNW_036_163_D_073_037_2000_SH",
            73,
            &unw73,
            &coh73,
            &cc73,
        );
        write_frame(
            &p74,
            "NISAR_L2_PR_GUNW_036_163_D_074_037_2000_SH",
            74,
            &unw74,
            &coh74,
            &cc74,
        );

        let res = execute_nisar_l2_mosaic(&NisarL2MosaicRequest {
            input_paths: vec![p73, p74],
            product_level: "GUNW".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![73, 74],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: None,
            output_dir: out_dir,
            output_filename: None,
        })
        .unwrap();
        assert_eq!(res.primary_anchor_frame, 74);

        let out_f = H5File::open(&res.output_path).unwrap();
        let cc_out = out_f
            .dataset(
                "science/LSAR/GUNW/grids/frequencyA/unwrappedInterferogram/HH/connectedComponents",
            )
            .unwrap()
            .read_raw::<u16>()
            .unwrap();
        assert_eq!(
            &cc_out[0..4],
            &[8, 8, 8, 8],
            "int64 _FillValue=65535 on uint16 must be backfilled from secondary"
        );
        assert_eq!(
            &cc_out[4..24],
            &vec![2u16; 20][..],
            "anchor valid cc=2 pixels must stay untouched"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn gunw_preserves_cc_zero_placeholder_pixels_unshifted() {
        let _guard = lock_hdf5_test();
        let dir = temp_dir("gunw_cc_zero_unshifted");
        let p73 = dir.join("NISAR_L2_PR_GUNW_036_163_D_073_037_2000_SH.h5");
        let p74 = dir.join("NISAR_L2_PR_GUNW_036_163_D_074_037_2000_SH.h5");
        let out_dir = dir.join("out");

        let x = [600000.0, 600080.0, 600160.0, 600240.0];
        let y = [
            3300000.0, 3299920.0, 3299840.0, 3299760.0, 3299680.0, 3299600.0,
        ];

        let write_frame =
            |path: &Path, granule: &str, frame: u32, unw: &[f32], coh: &[f32], cc: &[u16]| {
                let f = H5File::create(path).unwrap();
                let grp = write_basic_nisar_meta(
                    &f,
                    "LSAR",
                    "GUNW",
                    granule,
                    frame,
                    32646,
                    ("2026-12-10T12:24:28", "2026-12-10T12:24:57"),
                );
                let unw_grp = grp.create_group("unwrappedInterferogram").unwrap();
                write_axes(&unw_grp, &x, &y);
                let hh = unw_grp.create_group("HH").unwrap();
                hh.new_dataset::<f32>()
                    .shape([6, 4])
                    .create("unwrappedPhase")
                    .unwrap()
                    .write_raw(unw)
                    .unwrap();
                hh.new_dataset::<f32>()
                    .shape([6, 4])
                    .create("coherenceMagnitude")
                    .unwrap()
                    .write_raw(coh)
                    .unwrap();
                let cc_ds = hh
                    .new_dataset::<u16>()
                    .shape([6, 4])
                    .create("connectedComponents")
                    .unwrap();
                cc_ds.write_raw(cc).unwrap();
                cc_ds
                    .new_attr::<i64>()
                    .create("_FillValue")
                    .unwrap()
                    .write_scalar(&65535i64)
                    .unwrap();
            };

        let two_pi = (2.0 * PI) as f32;

        // Frame 74 (anchor): row 0 is NaN (filled by F73), rows 1..6 have phase = 1.5 + 2*pi.
        let mut unw74 = vec![1.5f32 + two_pi; 24];
        for v in &mut unw74[0..4] {
            *v = f32::NAN;
        }
        let coh74 = vec![0.9f32; 24];
        let mut cc74 = vec![2u16; 24];
        for v in &mut cc74[0..4] {
            *v = 65535u16;
        }

        // Frame 73 (secondary): rows 1..4 overlap at phase = 1.5 (needs +2*pi shift).
        // Row 0 (secondary-only): cols 0..2 are cc==0 placeholder 0.0, cols 2..4 are cc==8 (phase 0.5).
        let mut unw73 = vec![f32::NAN; 24];
        let mut coh73 = vec![f32::NAN; 24];
        let mut cc73 = vec![65535u16; 24];
        for i in 4..16 {
            unw73[i] = 1.5f32;
            coh73[i] = 0.9f32;
            cc73[i] = 8u16;
        }
        // Unconnected cc==0 placeholders in row 0 cols 0..2.
        unw73[0] = 0.0;
        coh73[0] = 0.1;
        cc73[0] = 0;
        unw73[1] = 0.0;
        coh73[1] = 0.1;
        cc73[1] = 0;
        // Connected cc==8 pixels in row 0 cols 2..4 (one legitimately at 0.0 rad, one at 0.5 rad).
        unw73[2] = 0.0;
        coh73[2] = 0.9;
        cc73[2] = 8;
        unw73[3] = 0.5;
        coh73[3] = 0.9;
        cc73[3] = 8;

        write_frame(
            &p73,
            "NISAR_L2_PR_GUNW_036_163_D_073_037_2000_SH",
            73,
            &unw73,
            &coh73,
            &cc73,
        );
        write_frame(
            &p74,
            "NISAR_L2_PR_GUNW_036_163_D_074_037_2000_SH",
            74,
            &unw74,
            &coh74,
            &cc74,
        );

        let res = execute_nisar_l2_mosaic(&NisarL2MosaicRequest {
            input_paths: vec![p73, p74],
            product_level: "GUNW".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![73, 74],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: None,
            output_dir: out_dir,
            output_filename: None,
        })
        .unwrap();
        assert_eq!(res.primary_anchor_frame, 74);
        assert_eq!(res.gunw_phase_offsets.len(), 1);
        assert_eq!(res.gunw_phase_offsets[0].integer_cycles, 1);

        let out_f = H5File::open(&res.output_path).unwrap();
        let unw_out = out_f
            .dataset("science/LSAR/GUNW/grids/frequencyA/unwrappedInterferogram/HH/unwrappedPhase")
            .unwrap()
            .read_raw::<f32>()
            .unwrap();
        assert_eq!(unw_out[0], 0.0, "cc==0 placeholder 0.0 must remain 0.0");
        assert_eq!(unw_out[1], 0.0, "cc==0 placeholder 0.0 must remain 0.0");
        assert!(
            (unw_out[2] - two_pi).abs() < 1e-5,
            "cc>0 pixel with phase 0.0 must still shift by +2*pi, got {}",
            unw_out[2]
        );
        assert!(
            (unw_out[3] - (0.5 + two_pi)).abs() < 1e-5,
            "cc>0 pixel with phase 0.5 must shift by +2*pi, got {}",
            unw_out[3]
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn f32_rejects_f64_fill_value_underflow_and_overflow_without_dropping_valid_pixels() {
        let _guard = lock_hdf5_test();
        assert_eq!(narrow_f64_fill_to_f32(1e-50_f64), None);
        assert_eq!(narrow_f64_fill_to_f32(-1e-50_f64), None);
        assert_eq!(
            narrow_f64_fill_to_f32(f64::from(f32::MAX) * (1.0 + 1e-9)),
            None
        );
        assert_eq!(
            narrow_f64_fill_to_f32(-f64::from(f32::MAX) * (1.0 + 1e-9)),
            None
        );
        assert_eq!(narrow_f64_fill_to_f32(0.0_f64), Some(0.0_f32));
        assert_eq!(narrow_f64_fill_to_f32(f64::from(f32::MAX)), Some(f32::MAX));
        assert!(narrow_f64_fill_to_f32(f64::NAN).unwrap().is_nan());

        let dir = temp_dir("f64_to_f32_fill_bounds");
        let p73 = dir.join("NISAR_L2_PR_GCOV_037_163_D_073_2005_DHDH_A_20261206T225743.h5");
        let p74 = dir.join("NISAR_L2_PR_GCOV_037_163_D_074_2005_DHDH_A_20261206T225818.h5");
        let out_dir = dir.join("out");
        let x = [600000.0, 600010.0, 600020.0, 600030.0];
        let y = [3300000.0, 3299990.0, 3299980.0, 3299970.0];

        let write_gcov = |path: &Path, granule: &str, frame: u32, hhhh: &[f32], fill_f64: f64| {
            let f = H5File::create(path).unwrap();
            let grp = write_basic_nisar_meta(
                &f,
                "LSAR",
                "GCOV",
                granule,
                frame,
                32646,
                ("2026-12-06T22:57:43", "2026-12-06T22:58:18"),
            );
            write_axes(&grp, &x, &y);
            let ds = grp
                .new_dataset::<f32>()
                .shape([4, 4])
                .create("HHHH")
                .unwrap();
            ds.write_raw(hhhh).unwrap();
            ds.new_attr::<f64>()
                .create("_FillValue")
                .unwrap()
                .write_scalar(&fill_f64)
                .unwrap();
        };

        // Frame 73 carries valid 0.0 with underflowing 1e-50_f64 _FillValue (index 1 NaN).
        let mut h73 = vec![1.0f32; 16];
        h73[0] = 0.0;
        h73[1] = f32::NAN;
        // Frame 74 carries valid f32::MAX with overflowing f64 _FillValue slightly above f32::MAX (index 0 NaN).
        let mut h74 = vec![2.0f32; 16];
        h74[0] = f32::NAN;
        h74[1] = f32::MAX;

        write_gcov(
            &p73,
            "NISAR_L2_PR_GCOV_037_163_D_073_2005_DHDH_A_20261206T225743",
            73,
            &h73,
            1e-50_f64,
        );
        write_gcov(
            &p74,
            "NISAR_L2_PR_GCOV_037_163_D_074_2005_DHDH_A_20261206T225818",
            74,
            &h74,
            f64::from(f32::MAX) * (1.0 + 1e-9),
        );

        let res = execute_nisar_l2_mosaic(&NisarL2MosaicRequest {
            input_paths: vec![p73, p74],
            product_level: "GCOV".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![73, 74],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: None,
            output_dir: out_dir,
            output_filename: None,
        })
        .unwrap();

        let out_f = H5File::open(&res.output_path).unwrap();
        let out = out_f
            .dataset("science/LSAR/GCOV/grids/frequencyA/HHHH")
            .unwrap()
            .read_raw::<f32>()
            .unwrap();
        assert_eq!(out[0], 0.0, "1e-50_f64 _FillValue must not erase valid 0.0");
        assert_eq!(
            out[1],
            f32::MAX,
            "overflowing f64 _FillValue must not erase valid f32::MAX"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn mosaic_collision_preserves_existing_different_aoi_and_dataset_mosaics() {
        let _lock = lock_hdf5_test();
        let dir = temp_dir("mosaic_collision_preserve");
        let out_dir = dir.join("out");
        fs::create_dir_all(&out_dir).unwrap();
        let g73 = "NISAR_L2_PR_GCOV_037_163_D_073_2005_DHDH_A_20261206T225743_20261206T225818_P05036_N_F_J_001";
        let g74 = "NISAR_L2_PR_GCOV_037_163_D_074_2005_DHDH_A_20261206T225818_20261206T225853_P05036_N_F_J_001";

        let write_pair = |tag: &str, x_start: f64, ds_names: &[&str], seed: f32| {
            let p73 = dir.join(format!("{tag}_73.h5"));
            let p74 = dir.join(format!("{tag}_74.h5"));
            let x: Vec<f64> = (0..4).map(|i| x_start + i as f64 * 10.0).collect();
            let y73: Vec<f64> = (0..4).map(|i| 3_250_000.0 - i as f64 * 10.0).collect();
            let y74: Vec<f64> = (2..6).map(|i| 3_250_000.0 - i as f64 * 10.0).collect();
            for (path, gid, fnum, y, times, offset) in [
                (
                    &p73,
                    g73,
                    73u32,
                    &y73,
                    (
                        "2026-12-06T22:57:43.000000000",
                        "2026-12-06T22:58:18.000000000",
                    ),
                    0.0f32,
                ),
                (
                    &p74,
                    g74,
                    74u32,
                    &y74,
                    (
                        "2026-12-06T22:58:18.000000000",
                        "2026-12-06T22:58:53.000000000",
                    ),
                    10.0f32,
                ),
            ] {
                let f = H5File::create(path).unwrap();
                let grp = write_basic_nisar_meta(&f, "LSAR", "GCOV", gid, fnum, 32646, times);
                write_axes(&grp, &x, y);
                for (ds_idx, ds_name) in ds_names.iter().enumerate() {
                    let vals: Vec<f32> = (0..16)
                        .map(|k| seed + offset + ds_idx as f32 * 100.0 + k as f32)
                        .collect();
                    grp.new_dataset::<f32>()
                        .shape([4, 4])
                        .create(*ds_name)
                        .unwrap()
                        .write_raw(&vals)
                        .unwrap();
                }
            }
            vec![p73, p74]
        };

        // Run 1: canonical mosaic for AOI 1 + HHHH.
        let inputs_1 = write_pair("run1", 500_000.0, &["HHHH"], 1.0);
        let res1 = execute_nisar_l2_mosaic(&NisarL2MosaicRequest {
            input_paths: inputs_1.clone(),
            product_level: "GCOV".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![73, 74],
            source_granule_ids: vec![g73.to_owned(), g74.to_owned()],
            aoi_bbox_wgs84: Some([94.0, 29.0, 94.5, 29.5]),
            output_dir: out_dir.clone(),
            output_filename: None,
        })
        .unwrap();
        assert!(res1.output_filename.ends_with("_MOSAIC_SUBSET.h5"));
        let res1_bytes_before = fs::read(&res1.output_path).unwrap();

        // Run 1 repeated with identical identity reuses the canonical file safely.
        let res1_repeat = execute_nisar_l2_mosaic(&NisarL2MosaicRequest {
            input_paths: inputs_1,
            product_level: "GCOV".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![73, 74],
            source_granule_ids: vec![g73.to_owned(), g74.to_owned()],
            aoi_bbox_wgs84: Some([94.0, 29.0, 94.5, 29.5]),
            output_dir: out_dir.clone(),
            output_filename: None,
        })
        .unwrap();
        assert_eq!(res1_repeat.output_path, res1.output_path);
        assert_eq!(res1_repeat.output_filename, res1.output_filename);
        assert_eq!(fs::read(&res1.output_path).unwrap(), res1_bytes_before);

        // Run 2: same frames, different AOI crop -> preserves Run 1, writes *_MOSAIC_SUBSET-<8hex>.h5.
        let inputs_2 = write_pair("run2", 500_200.0, &["HHHH"], 200.0);
        let res2 = execute_nisar_l2_mosaic(&NisarL2MosaicRequest {
            input_paths: inputs_2,
            product_level: "GCOV".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![73, 74],
            source_granule_ids: vec![g73.to_owned(), g74.to_owned()],
            aoi_bbox_wgs84: Some([94.2, 29.1, 94.7, 29.6]),
            output_dir: out_dir.clone(),
            output_filename: None,
        })
        .unwrap();
        assert_ne!(res2.output_path, res1.output_path);
        assert!(res2.output_filename.contains("_MOSAIC_SUBSET-"));
        assert!(res2.output_filename.ends_with(".h5"));
        let res2_stem_suffix = res2
            .output_filename
            .split("_MOSAIC_SUBSET-")
            .nth(1)
            .and_then(|s| s.strip_suffix(".h5"))
            .unwrap();
        assert_eq!(res2_stem_suffix.len(), 8);
        assert!(res2_stem_suffix.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(
            fs::read(&res1.output_path).unwrap(),
            res1_bytes_before,
            "first mosaic must remain byte-for-byte intact after different AOI run"
        );
        let res2_bytes_before = fs::read(&res2.output_path).unwrap();

        // Run 3: same frames + same AOI bbox as Run 1, different dataset selection -> preserves Run 1 & Run 2.
        let inputs_3 = write_pair("run3", 500_000.0, &["HHHH", "HVHV"], 500.0);
        let res3 = execute_nisar_l2_mosaic(&NisarL2MosaicRequest {
            input_paths: inputs_3,
            product_level: "GCOV".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![73, 74],
            source_granule_ids: vec![g73.to_owned(), g74.to_owned()],
            aoi_bbox_wgs84: Some([94.0, 29.0, 94.5, 29.5]),
            output_dir: out_dir.clone(),
            output_filename: None,
        })
        .unwrap();
        assert_ne!(res3.output_path, res1.output_path);
        assert_ne!(res3.output_path, res2.output_path);
        assert!(res3.output_filename.contains("_MOSAIC_SUBSET-"));
        assert_eq!(fs::read(&res1.output_path).unwrap(), res1_bytes_before);
        assert_eq!(fs::read(&res2.output_path).unwrap(), res2_bytes_before);

        // Verify distinct payload survived in each mosaic file.
        let f1 = H5File::open(&res1.output_path).unwrap();
        let f2 = H5File::open(&res2.output_path).unwrap();
        let f3 = H5File::open(&res3.output_path).unwrap();
        assert_eq!(
            f1.dataset("science/LSAR/GCOV/grids/frequencyA/HHHH")
                .unwrap()
                .read_raw::<f32>()
                .unwrap()[0],
            1.0
        );
        assert_eq!(
            f2.dataset("science/LSAR/GCOV/grids/frequencyA/HHHH")
                .unwrap()
                .read_raw::<f32>()
                .unwrap()[0],
            200.0
        );
        assert_eq!(
            f3.dataset("science/LSAR/GCOV/grids/frequencyA/HHHH")
                .unwrap()
                .read_raw::<f32>()
                .unwrap()[0],
            500.0
        );
        assert!(f3
            .dataset("science/LSAR/GCOV/grids/frequencyA/HVHV")
            .is_ok());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_multiframe_manifest_preserves_unrelated_manifest_and_updates_same_run() {
        let dir = temp_dir("manifest_collision_preserve");
        let f73 = "NISAR_L1_PR_RSLC_037_163_D_073_2005_DHDH_A_20261206T225743_20261206T225818_P05036_N_F_J_001";
        let f74 = "NISAR_L1_PR_RSLC_037_163_D_074_2005_DHDH_A_20261206T225818_20261206T225853_P05036_N_F_J_001";
        let groups = insar_core::group_same_pass_adjacent_frames(&[f73.to_owned(), f74.to_owned()]);
        let g = &groups[0];

        let make_manifest = |bbox: [f64; 4], out73: Option<&str>, out74: Option<&str>| {
            insar_core::NisarMultiframeManifest {
                schema_version: insar_core::NisarMultiframeManifest::SCHEMA_VERSION,
                product_level: "RSLC".to_owned(),
                band: "L".to_owned(),
                product_class: insar_core::NisarProductClass::L1,
                bbox_wgs84: bbox,
                groups: vec![insar_core::NisarMultiframeManifestGroup {
                    group_id: g.group_id.clone(),
                    cycle: g.cycle,
                    track: g.track,
                    direction: g.direction,
                    frames: g.frames.clone(),
                    frame_span_token: g.frame_span_token.clone(),
                    pass_date: g.pass_date.clone(),
                    status: "pass_grouped_separate".to_owned(),
                    mosaic_output_file: None,
                    diagnostic: None,
                    members: vec![
                        insar_core::NisarMultiframeManifestMember {
                            granule_id: f73.to_owned(),
                            frame: 73,
                            output_file: out73.map(ToOwned::to_owned),
                        },
                        insar_core::NisarMultiframeManifestMember {
                            granule_id: f74.to_owned(),
                            frame: 74,
                            output_file: out74.map(ToOwned::to_owned),
                        },
                    ],
                }],
            }
        };

        let first = make_manifest([94.0, 29.0, 95.0, 30.0], Some("f73_SUBSET.h5"), None);
        let p1 = write_multiframe_manifest(&dir, &first).unwrap();
        assert_eq!(p1.file_name().unwrap(), "multiframe_manifest.json");

        // Same run completing second member updates multiframe_manifest.json in place.
        let first_updated = make_manifest(
            [94.0, 29.0, 95.0, 30.0],
            Some("f73_SUBSET.h5"),
            Some("f74_SUBSET.h5"),
        );
        let p1_upd = write_multiframe_manifest(&dir, &first_updated).unwrap();
        assert_eq!(p1_upd, p1);
        let p1_bytes = fs::read(&p1).unwrap();

        // Different pol run (same bbox/frames, collision-suffixed output filenames) preserves p1!
        let second = make_manifest(
            [94.0, 29.0, 95.0, 30.0],
            Some("f73_SUBSET-deadbeef.h5"),
            Some("f74_SUBSET-cafebabe.h5"),
        );
        let p2 = write_multiframe_manifest(&dir, &second).unwrap();
        assert_ne!(p2, p1);
        let p2_name = p2.file_name().unwrap().to_string_lossy();
        assert!(p2_name.starts_with("multiframe_manifest-"));
        assert!(p2_name.ends_with(".json"));
        assert_eq!(fs::read(&p1).unwrap(), p1_bytes);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ssar_compact_pol_gcov_mosaic_and_mixed_band_negative_guards() {
        let _lock = lock_hdf5_test();
        let dir = temp_dir("ssar_gcov_mosaic");
        let out_dir = dir.join("out");
        let g11 = "NISAR_S2_UR_GCOV_038_127_A_011_3700_CRNA_A_20261219T235311_20261219T235348_P00500_N_F_I_001";
        let g12 = "NISAR_S2_UR_GCOV_038_127_A_012_3700_CRNA_A_20261219T235344_20261219T235421_P00500_N_F_I_001";
        let p11 = dir.join(format!("{g11}_SUBSET.h5"));
        let p12 = dir.join(format!("{g12}_SUBSET.h5"));
        let pl12 = dir.join("lsar_12_SUBSET.h5");

        let x: Vec<f64> = (0..6).map(|i| 400_000.0 + i as f64 * 20.0).collect();
        let y11: Vec<f64> = (0..6).map(|i| 2_500_000.0 - i as f64 * 20.0).collect();
        let y12: Vec<f64> = (4..10).map(|i| 2_500_000.0 - i as f64 * 20.0).collect();
        let v11: Vec<f32> = (0..36).map(|k| 1.0 + k as f32 * 0.25).collect();
        let v12: Vec<f32> = (0..36).map(|k| 10.0 + k as f32 * 0.5).collect();

        {
            let f = H5File::create(&p11).unwrap();
            let grp = write_basic_nisar_meta(
                &f,
                "SSAR",
                "GCOV",
                g11,
                11,
                32643,
                (
                    "2026-12-19T23:53:11.000000000",
                    "2026-12-19T23:53:48.000000000",
                ),
            );
            write_axes(&grp, &x, &y11);
            grp.new_dataset::<f32>()
                .shape([6, 6])
                .create("RHRH")
                .unwrap()
                .write_raw(&v11)
                .unwrap();
            grp.new_dataset::<f32>()
                .shape([6, 6])
                .create("RVRV")
                .unwrap()
                .write_raw(&v11)
                .unwrap();
        }
        {
            let f = H5File::create(&p12).unwrap();
            let grp = write_basic_nisar_meta(
                &f,
                "SSAR",
                "GCOV",
                g12,
                12,
                32643,
                (
                    "2026-12-19T23:53:44.000000000",
                    "2026-12-19T23:54:21.000000000",
                ),
            );
            write_axes(&grp, &x, &y12);
            grp.new_dataset::<f32>()
                .shape([6, 6])
                .create("RHRH")
                .unwrap()
                .write_raw(&v12)
                .unwrap();
            grp.new_dataset::<f32>()
                .shape([6, 6])
                .create("RVRV")
                .unwrap()
                .write_raw(&v12)
                .unwrap();
        }
        {
            let f = H5File::create(&pl12).unwrap();
            let grp = write_basic_nisar_meta(
                &f,
                "LSAR",
                "GCOV",
                "NISAR_L2_UR_GCOV_038_127_A_012_3700_CRNA_A_20261219T235344_20261219T235421_P00500_N_F_J_001",
                12,
                32643,
                (
                    "2026-12-19T23:53:44.000000000",
                    "2026-12-19T23:54:21.000000000",
                ),
            );
            write_axes(&grp, &x, &y12);
            grp.new_dataset::<f32>()
                .shape([6, 6])
                .create("RHRH")
                .unwrap()
                .write_raw(&v12)
                .unwrap();
            grp.new_dataset::<f32>()
                .shape([6, 6])
                .create("RVRV")
                .unwrap()
                .write_raw(&v12)
                .unwrap();
        }

        // 1. Positive: SSAR GCOV compact-pol mosaic succeeds cleanly.
        let res = execute_nisar_l2_mosaic(&NisarL2MosaicRequest {
            input_paths: vec![p11.clone(), p12.clone()],
            product_level: "GCOV".to_owned(),
            band: "S".to_owned(),
            frame_numbers: vec![11, 12],
            source_granule_ids: vec![g11.to_owned(), g12.to_owned()],
            aoi_bbox_wgs84: None,
            output_dir: out_dir,
            output_filename: None,
        })
        .expect("SSAR GCOV compact-pol mosaic must succeed");
        assert!(res.output_filename.contains("_F011-012_"));
        assert!(res.output_filename.ends_with("_MOSAIC_SUBSET.h5"));
        let out_h5 = H5File::open(&res.output_path).unwrap();
        assert!(out_h5.group("/science/SSAR/GCOV/grids/frequencyA").is_ok());
        assert!(out_h5.group("/science/LSAR").is_err());
        let rhrh = out_h5
            .dataset("/science/SSAR/GCOV/grids/frequencyA/RHRH")
            .unwrap()
            .read_2d::<f32>()
            .unwrap();
        assert_eq!(rhrh.shape(), &[10, 6]);
        assert!(rhrh.iter().all(|v| v.is_finite() && *v > 0.0));
        // Seam continuity check: row 0 from frame 11, row 9 from frame 12.
        assert!((rhrh[[0, 0]] - v11[0]).abs() < 1e-6);
        assert!((rhrh[[9, 5]] - v12[35]).abs() < 1e-6);
        drop(out_h5);

        // 2. Negative: declared L-Band on SSAR-only files MUST fail with MixedBandOrLevel.
        let neg_out = dir.join("neg_out");
        let err_decl = execute_nisar_l2_mosaic(&NisarL2MosaicRequest {
            input_paths: vec![p11.clone(), p12],
            product_level: "GCOV".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![11, 12],
            source_granule_ids: vec![g11.to_owned(), g12.to_owned()],
            aoi_bbox_wgs84: None,
            output_dir: neg_out.clone(),
            output_filename: None,
        })
        .unwrap_err();
        assert!(matches!(
            err_decl,
            NisarL2MosaicError::MixedBandOrLevel {
                ref expected_band,
                ref actual_band,
                ..
            } if expected_band == "LSAR" && actual_band == "SSAR"
        ));
        assert!(!neg_out.exists(), "zero side effects before rejection");

        // 3. Negative: mixed SSAR + LSAR frame set MUST fail with MixedBandOrLevel.
        let err_mixed = execute_nisar_l2_mosaic(&NisarL2MosaicRequest {
            input_paths: vec![p11, pl12],
            product_level: "GCOV".to_owned(),
            band: "S".to_owned(),
            frame_numbers: vec![11, 12],
            source_granule_ids: vec![g11.to_owned(), g12.to_owned()],
            aoi_bbox_wgs84: None,
            output_dir: neg_out,
            output_filename: None,
        })
        .unwrap_err();
        assert!(matches!(
            err_mixed,
            NisarL2MosaicError::MixedBandOrLevel {
                ref expected_band,
                ref actual_band,
                ..
            } if expected_band == "SSAR" && actual_band == "LSAR"
        ));

        let _ = fs::remove_dir_all(&dir);
    }
}
