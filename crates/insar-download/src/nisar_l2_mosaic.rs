//! Seamless geogrid HDF5 mosaic engine for NISAR L2 products (`GSLC`, `GCOV`, `GUNW`, `GOFF`).
//!
//! Combines two or more same-pass adjacent-frame subset HDF5 files into ONE self-contained
//! NISAR-compliant HDF5 file on their exact aligned union coordinate grid, preserving
//! complex values without lossy interpolation, aligning `GUNW` unwrapped phase offsets over
//! high-coherence overlap pixels, preserving full metadata subtrees and HDF5 dimension scales,
//! and failing closed on cross-UTM / incompatible grid spacing / sub-pixel phase mismatch.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::f64::consts::PI;
use std::ffi::CString;
use std::fs;
use std::os::raw::c_void;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use hdf5::types::{FixedAscii, VarLenAscii, VarLenUnicode};
use hdf5::{File as H5File, Group as H5Group};
use hdf5_sys::h5d::{H5D_fill_value_t, H5Dclose, H5Dcreate2, H5Dget_space, H5Dread, H5Dwrite};
use hdf5_sys::h5i::hid_t;
use hdf5_sys::h5p::{
    H5Pcreate, H5Pfill_value_defined, H5Pget_fill_value, H5Pset_chunk, H5Pset_deflate,
    H5Pset_fill_value, H5P_CLS_DATASET_CREATE, H5P_DEFAULT,
};
use hdf5_sys::h5s::{H5Sclose, H5Screate_simple, H5S_ALL};
use hdf5_sys::h5t::{
    H5T_class_t, H5Tclose, H5Tcopy, H5Tget_class, H5Tget_member_offset, H5Tget_member_type,
    H5Tget_nmembers, H5Tget_sign, H5Tget_size, H5T_SGN_NONE,
};
use insar_core::{
    canonical_nisar_mosaic_filename, canonical_nisar_mosaic_stem, format_nisar_frame_span_token,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::nisar_multilevel_subset::{
    copy_dataset_hyperslab_raw, copy_metadata_group_recursive, copy_object_attributes,
    detect_science_band, ensure_group_path, read_scalar_string, rebuild_dimension_scales,
    resolve_ancestor_projection_epsg, unproject_xy_to_lonlat, write_fixed_ascii_list_with_source,
    write_scalar_string_preserving_kind,
};

const MAX_UNION_GRID_PIXELS: usize = 250_000_000;
const SPACING_REL_TOL: f64 = 1e-4;
const UNIFORM_AXIS_REL_TOL: f64 = 1e-3;
const PHASE_ALIGNMENT_PX_TOL: f64 = 0.01;
const GUNW_HIGH_COH_THRESHOLD: f64 = 0.5;
const GUNW_MIN_HIGH_COH_OVERLAP: usize = 10;
const GUNW_INTEGER_2PI_SNAP_TOL_RAD: f64 = 0.05;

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
    #[error("NISAR_MOSAIC_NO_COMMON_GRIDS: no geocoded grid containers with xCoordinates/yCoordinates found")]
    NoCommonGrids,
    #[error("NISAR_MOSAIC_IO_FAILED: {0}")]
    Io(String),
}

impl NisarL2MosaicError {
    /// Returns true for geogrid compatibility failures where keeping separate
    /// per-frame `_SUBSET.h5` files is the safe scientific fallback.
    pub const fn is_geogrid_incompatibility(&self) -> bool {
        matches!(
            self,
            Self::IncompatibleCrs { .. }
                | Self::IncompatibleGridSpacing { .. }
                | Self::IncompatibleGridPhase { .. }
                | Self::GridTooLarge { .. }
        )
    }
}

/// Request describing one same-pass adjacent-frame L2 mosaic operation.
#[derive(Clone, Debug)]
pub struct NisarL2MosaicRequest {
    /// Ordered constituent subset HDF5 paths (ascending frame order; `[0]` is primary/lead).
    pub input_paths: Vec<PathBuf>,
    /// Product level (`GSLC`, `GCOV`, `GUNW`, `GOFF`).
    pub product_level: String,
    /// Band hint (`L` or `S`).
    pub band: String,
    /// Frame numbers corresponding to `input_paths` (if empty, inferred from HDF5 `frameNumber`).
    pub frame_numbers: Vec<u32>,
    /// Source granule IDs corresponding to `input_paths` (if empty, inferred from HDF5 `granuleId`).
    pub source_granule_ids: Vec<String>,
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
    projection_rel: String,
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
    /// Per-frame `(frame_idx, row_offset, col_offset)` placement on `(merged_y, merged_x)`.
    placements: Vec<(usize, usize, usize, usize, usize)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScalarKind {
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
    fn elem_size(self) -> usize {
        match self {
            Self::U8 | Self::I8 => 1,
            Self::U16 | Self::I16 => 2,
            Self::F32 | Self::U32 | Self::I32 => 4,
            Self::Complex64 | Self::F64 | Self::U64 | Self::I64 => 8,
            Self::Complex128 => 16,
        }
    }

    fn is_integer(self) -> bool {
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
}

struct PartGuard {
    path: PathBuf,
    armed: bool,
}

impl PartGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn disarm(&mut self) {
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

fn is_l2_geocoded_level(level: &str) -> bool {
    matches!(
        level.trim().to_ascii_uppercase().as_str(),
        "GSLC" | "GCOV" | "GUNW" | "GOFF"
    )
}

fn classify_dataset_scalar_kind(ds: &hdf5::Dataset) -> Option<ScalarKind> {
    unsafe {
        let tid = hdf5_sys::h5d::H5Dget_type(ds.id());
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

fn read_dataset_raw_bytes(ds: &hdf5::Dataset) -> Result<(Vec<usize>, Vec<u8>, ScalarKind), String> {
    let shape = ds.shape();
    let kind = classify_dataset_scalar_kind(ds)
        .ok_or_else(|| format!("NISAR_MOSAIC_UNSUPPORTED_DTYPE: {:?}", ds.name()))?;
    let npoints = shape
        .iter()
        .try_fold(1usize, |acc, &d| acc.checked_mul(d))
        .ok_or_else(|| "NISAR_MOSAIC_SHAPE_OVERFLOW".to_owned())?;
    let byte_len = npoints
        .checked_mul(kind.elem_size())
        .ok_or_else(|| "NISAR_MOSAIC_BYTE_OVERFLOW".to_owned())?;
    let mut buf = vec![0u8; byte_len];
    unsafe {
        let tid = hdf5_sys::h5d::H5Dget_type(ds.id());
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
            return Err(format!("NISAR_MOSAIC_H5DREAD_FAILED ({})", ds.name()));
        }
    }
    Ok((shape, buf, kind))
}

fn read_source_fill_bytes(src_ds: &hdf5::Dataset, kind: ScalarKind) -> Option<Vec<u8>> {
    unsafe {
        let dcpl = hdf5_sys::h5d::H5Dget_create_plist(src_ds.id());
        if dcpl < 0 {
            return None;
        }
        let mut status = H5D_fill_value_t::H5D_FILL_VALUE_UNDEFINED;
        let def_rc = H5Pfill_value_defined(dcpl, &mut status);
        let result = if def_rc >= 0
            && (status == H5D_fill_value_t::H5D_FILL_VALUE_USER_DEFINED
                || status == H5D_fill_value_t::H5D_FILL_VALUE_DEFAULT)
        {
            let tid = hdf5_sys::h5d::H5Dget_type(src_ds.id());
            if tid >= 0 {
                let mut fill = vec![0u8; kind.elem_size()];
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
        hdf5_sys::h5p::H5Pclose(dcpl);
        result
    }
}

fn default_fill_bytes(kind: ScalarKind, ds_name: &str, src_fill: Option<&[u8]>) -> Vec<u8> {
    if let Some(fill) = src_fill {
        if fill.len() == kind.elem_size() {
            return fill.to_vec();
        }
    }
    let _ = ds_name;
    match kind {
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

fn write_dataset_raw_bytes(
    src_ds: &hdf5::Dataset,
    dst_parent: &H5Group,
    name: &str,
    shape: &[usize],
    data: &[u8],
    fill_bytes: Option<&[u8]>,
) -> Result<(), String> {
    let cname = CString::new(name).map_err(|_| "NISAR_MOSAIC_INVALID_NAME".to_owned())?;
    let dims: Vec<u64> = shape.iter().map(|&d| d as u64).collect();
    let max_dims = dims.clone();
    unsafe {
        let src_tid = hdf5_sys::h5d::H5Dget_type(src_ds.id());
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
            if let Some(fill) = fill_bytes {
                let _ = H5Pset_fill_value(dcpl, dst_tid, fill.as_ptr() as *const c_void);
            }
        }

        let dset_id: hid_t = H5Dcreate2(
            dst_parent.id(),
            cname.as_ptr(),
            dst_tid,
            space_id,
            H5P_DEFAULT,
            if dcpl >= 0 { dcpl } else { H5P_DEFAULT },
            H5P_DEFAULT,
        );
        if dset_id < 0 {
            if dcpl >= 0 {
                hdf5_sys::h5p::H5Pclose(dcpl);
            }
            H5Sclose(space_id);
            H5Tclose(dst_tid);
            return Err(format!("NISAR_MOSAIC_H5DCREATE_FAILED ({name})"));
        }

        let write_rc = H5Dwrite(
            dset_id,
            dst_tid,
            H5S_ALL,
            H5S_ALL,
            H5P_DEFAULT,
            data.as_ptr() as *const c_void,
        );
        let dst_space = H5Dget_space(dset_id);
        if dst_space >= 0 {
            H5Sclose(dst_space);
        }
        if let Ok(attrs) = src_ds.attr_names() {
            let _ = copy_object_attributes(src_ds.id(), dset_id, &attrs, true);
        }
        H5Dclose(dset_id);
        if dcpl >= 0 {
            hdf5_sys::h5p::H5Pclose(dcpl);
        }
        H5Sclose(space_id);
        H5Tclose(dst_tid);
        if write_rc < 0 {
            return Err(format!("NISAR_MOSAIC_H5DWRITE_FAILED ({name})"));
        }
    }
    Ok(())
}

fn read_f64_1d(group: &H5Group, name: &str) -> Result<Vec<f64>, String> {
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

fn write_f64_1d_with_source(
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

fn write_str_attr(obj_id: hid_t, name: &str, value: &str) -> Result<(), String> {
    let cname = CString::new(name).map_err(|_| "INVALID_ATTR_NAME".to_owned())?;
    let cval = CString::new(value.replace('\0', " ")).unwrap_or_default();
    unsafe {
        if hdf5_sys::h5a::H5Aexists(obj_id, cname.as_ptr()) > 0 {
            let _ = hdf5_sys::h5a::H5Adelete(obj_id, cname.as_ptr());
        }
        let tid = H5Tcopy(*hdf5_sys::h5t::H5T_C_S1);
        if tid < 0 {
            return Err(format!("H5TCOPY_ATTR_FAILED ({name})"));
        }
        let len = cval.as_bytes().len().max(1);
        let _ = hdf5_sys::h5t::H5Tset_size(tid, len);
        let _ = hdf5_sys::h5t::H5Tset_strpad(tid, hdf5_sys::h5t::H5T_str_t::H5T_STR_NULLPAD);
        let _ = hdf5_sys::h5t::H5Tset_cset(tid, hdf5_sys::h5t::H5T_cset_t::H5T_CSET_UTF8);
        let sid = hdf5_sys::h5s::H5Screate(hdf5_sys::h5s::H5S_class_t::H5S_SCALAR);
        let aid =
            hdf5_sys::h5a::H5Acreate2(obj_id, cname.as_ptr(), tid, sid, H5P_DEFAULT, H5P_DEFAULT);
        if aid >= 0 {
            let mut bytes = cval.as_bytes().to_vec();
            if bytes.is_empty() {
                bytes.push(b' ');
            }
            let _ = hdf5_sys::h5a::H5Awrite(aid, tid, bytes.as_ptr() as *const c_void);
            hdf5_sys::h5a::H5Aclose(aid);
        }
        H5Sclose(sid);
        H5Tclose(tid);
    }
    Ok(())
}

fn write_u8_attr(obj_id: hid_t, name: &str, value: u8) -> Result<(), String> {
    let cname = CString::new(name).map_err(|_| "INVALID_ATTR_NAME".to_owned())?;
    unsafe {
        if hdf5_sys::h5a::H5Aexists(obj_id, cname.as_ptr()) > 0 {
            let _ = hdf5_sys::h5a::H5Adelete(obj_id, cname.as_ptr());
        }
        let sid = hdf5_sys::h5s::H5Screate(hdf5_sys::h5s::H5S_class_t::H5S_SCALAR);
        let aid = hdf5_sys::h5a::H5Acreate2(
            obj_id,
            cname.as_ptr(),
            *hdf5_sys::h5t::H5T_NATIVE_UCHAR,
            sid,
            H5P_DEFAULT,
            H5P_DEFAULT,
        );
        if aid >= 0 {
            let _ = hdf5_sys::h5a::H5Awrite(
                aid,
                *hdf5_sys::h5t::H5T_NATIVE_UCHAR,
                (&value as *const u8) as *const c_void,
            );
            hdf5_sys::h5a::H5Aclose(aid);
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

    // Verify spacing and sub-pixel phase alignment across every frame.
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
        // Preserve exact source coordinate values wherever a frame contributes.
        merged[off..off + coords.len()].copy_from_slice(coords);
        offsets.push((frame_idx, off));
    }

    Ok((merged, offsets, primary_step))
}

fn read_f32_elem(buf: &[u8], idx: usize) -> f32 {
    let start = idx * 4;
    f32::from_ne_bytes([buf[start], buf[start + 1], buf[start + 2], buf[start + 3]])
}

fn read_f64_elem(buf: &[u8], idx: usize) -> f64 {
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

fn write_f32_elem(buf: &mut [u8], idx: usize, val: f32) {
    let start = idx * 4;
    buf[start..start + 4].copy_from_slice(&val.to_ne_bytes());
}

fn write_f64_elem(buf: &mut [u8], idx: usize, val: f64) {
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
        ScalarKind::Complex64 | ScalarKind::Complex128 => None,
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

fn read_frame_scalar_layer_if_present(
    group: &H5Group,
    name: &str,
    expected_ny: usize,
    expected_nx: usize,
) -> Option<(Vec<u8>, ScalarKind)> {
    let ds = group.dataset(name).ok()?;
    let (shape, buf, kind) = read_dataset_raw_bytes(&ds).ok()?;
    if shape.len() == 2 && shape[0] == expected_ny && shape[1] == expected_nx {
        Some((buf, kind))
    } else {
        None
    }
}

struct GunwOverlapContext<'a> {
    dataset_path: &'a str,
    secondary_frame_idx: usize,
    merged_ny: usize,
    merged_nx: usize,
    merged_data: &'a [u8],
    merged_valid: &'a [bool],
    merged_kind: ScalarKind,
    merged_coh: Option<&'a [f64]>,
    merged_cc: Option<&'a [i64]>,
    sec_r0: usize,
    sec_c0: usize,
    sec_ny: usize,
    sec_nx: usize,
    sec_data: &'a [u8],
    sec_coh: Option<&'a (Vec<u8>, ScalarKind)>,
    sec_cc: Option<&'a (Vec<u8>, ScalarKind)>,
}

fn compute_gunw_phase_offset(ctx: &GunwOverlapContext<'_>) -> GunwPhaseOffsetRecord {
    let mut high_coh_diffs: Vec<f64> = Vec::new();
    let mut all_finite_diffs: Vec<f64> = Vec::new();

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
            let sidx = ry * ctx.sec_nx + rx;
            let (Some(p_val), Some(s_val)) = (
                read_as_f64_scalar(ctx.merged_data, midx, ctx.merged_kind),
                read_as_f64_scalar(ctx.sec_data, sidx, ctx.merged_kind),
            ) else {
                continue;
            };
            if !p_val.is_finite() || !s_val.is_finite() {
                continue;
            }
            let diff = p_val - s_val;
            all_finite_diffs.push(diff);

            let coh_ok = match (ctx.merged_coh, ctx.sec_coh) {
                (Some(mcoh), Some((sc_buf, sc_kind))) => {
                    let pc = mcoh[midx];
                    let sc = read_as_f64_scalar(sc_buf, sidx, *sc_kind).unwrap_or(f64::NAN);
                    pc.is_finite()
                        && sc.is_finite()
                        && pc >= GUNW_HIGH_COH_THRESHOLD
                        && sc >= GUNW_HIGH_COH_THRESHOLD
                }
                _ => true,
            };
            let cc_ok = match (ctx.merged_cc, ctx.sec_cc) {
                (Some(mcc), Some((scc_buf, scc_kind))) => {
                    let pc = mcc[midx];
                    let sc = read_as_f64_scalar(scc_buf, sidx, *scc_kind).unwrap_or(0.0) as i64;
                    pc > 0 && sc > 0
                }
                _ => true,
            };
            if coh_ok && cc_ok {
                high_coh_diffs.push(diff);
            }
        }
    }

    let (use_high_coh, mut chosen_diffs) = if high_coh_diffs.len() >= GUNW_MIN_HIGH_COH_OVERLAP {
        (true, high_coh_diffs)
    } else if !all_finite_diffs.is_empty() {
        (false, all_finite_diffs)
    } else {
        return GunwPhaseOffsetRecord {
            dataset_path: ctx.dataset_path.to_owned(),
            secondary_frame_index: ctx.secondary_frame_idx,
            applied_offset_rad: 0.0,
            integer_cycles: 0,
            overlap_pixel_count: 0,
            high_coherence_used: false,
            median_residual_rad: 0.0,
            offset_mode: "none".to_owned(),
        };
    };

    let overlap_count = chosen_diffs.len();
    let median_diff = median_in_place(&mut chosen_diffs).unwrap_or(0.0);
    let k_cycles = (median_diff / (2.0 * PI)).round() as i64;
    let snapped = (k_cycles as f64) * 2.0 * PI;
    let (applied_offset_rad, offset_mode) =
        if (median_diff - snapped).abs() <= GUNW_INTEGER_2PI_SNAP_TOL_RAD {
            (snapped, "integer_2pi".to_owned())
        } else {
            (median_diff, "continuous_constant".to_owned())
        };

    let mut residuals: Vec<f64> = chosen_diffs
        .iter()
        .map(|d| (*d - applied_offset_rad).abs())
        .collect();
    let median_residual_rad = median_in_place(&mut residuals).unwrap_or(0.0);

    GunwPhaseOffsetRecord {
        dataset_path: ctx.dataset_path.to_owned(),
        secondary_frame_index: ctx.secondary_frame_idx,
        applied_offset_rad,
        integer_cycles: k_cycles,
        overlap_pixel_count: overlap_count,
        high_coherence_used: use_high_coh,
        median_residual_rad,
        offset_mode,
    }
}

fn read_frame_identification_frame_number(file: &H5File, band_dir: &str) -> Option<u32> {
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

fn read_frame_identification_granule_id(file: &H5File, band_dir: &str) -> Option<String> {
    let path = format!("/science/{band_dir}/identification/granuleId");
    let ds = file.dataset(&path).ok()?;
    read_scalar_string(&ds)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn detect_product_level_in_file(file: &H5File, band_dir: &str, hint: &str) -> String {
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

/// Executes a seamless L2 geogrid HDF5 mosaic across same-pass adjacent frames.
///
/// Writes to a temporary `.part` file, flushes/closes HDF5, checks readability, and
/// atomically promotes to the canonical filename. On any geogrid incompatibility error
/// (`IncompatibleCrs`, `IncompatibleGridSpacing`, `IncompatibleGridPhase`, `GridTooLarge`),
/// no output file is left on disk so callers can safely keep the separate `_SUBSET.h5` files.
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

    // Open all constituent HDF5 files read-only.
    let mut files = Vec::with_capacity(req.input_paths.len());
    for p in &req.input_paths {
        let f = H5File::open(p).map_err(|err| {
            NisarL2MosaicError::Io(format!("open failed for {}: {err}", p.display()))
        })?;
        files.push(f);
    }

    // Validate uniform band & product level across all inputs.
    let primary_band = detect_science_band(&files[0], &req.band).map_err(NisarL2MosaicError::Io)?;
    let primary_level = detect_product_level_in_file(&files[0], &primary_band, &requested_level);
    if !is_l2_geocoded_level(&primary_level) {
        return Err(NisarL2MosaicError::UnsupportedLevel {
            level: primary_level,
        });
    }
    for (idx, file) in files.iter().enumerate().skip(1) {
        let band = detect_science_band(file, &primary_band).map_err(NisarL2MosaicError::Io)?;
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

    let frame_span_token = format_nisar_frame_span_token(&frame_numbers);
    let output_filename = req
        .output_filename
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| canonical_nisar_mosaic_filename(&source_granule_ids[0], &frame_numbers));
    let canonical_stem = canonical_nisar_mosaic_stem(&source_granule_ids[0], &frame_numbers);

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

    // Pre-validate ALL grid containers BEFORE creating any directory or temp file
    // (zero side effects before rejection).
    let mut freq_grid_plans: BTreeMap<String, Vec<MergedGridPlan>> = BTreeMap::new();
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
        let mut plans = Vec::new();
        for rel_container in container_paths {
            let full_label = if rel_container.is_empty() {
                freq.clone()
            } else {
                format!("{freq}/{rel_container}")
            };
            let mut frame_infos: Vec<FrameGridInfo> = Vec::new();
            for (frame_idx, file) in files.iter().enumerate() {
                let Ok(fg) = file.group(&freq_path) else {
                    continue;
                };
                let cg = if rel_container.is_empty() {
                    fg.clone()
                } else {
                    let Ok(sub) = fg.group(&rel_container) else {
                        continue;
                    };
                    sub
                };
                if cg.dataset("xCoordinates").is_err() || cg.dataset("yCoordinates").is_err() {
                    continue;
                }
                let (epsg, projection_rel) = resolve_ancestor_projection_epsg(&fg, &rel_container)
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
                frame_infos.push(FrameGridInfo {
                    frame_idx,
                    x,
                    y,
                    dx,
                    dy,
                    epsg,
                    projection_rel,
                });
            }
            if frame_infos.is_empty() {
                continue;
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
                    grid: full_label,
                    ny: merged_y.len(),
                    nx: merged_x.len(),
                    cap: MAX_UNION_GRID_PIXELS,
                });
            }

            let mut placements = Vec::with_capacity(frame_infos.len());
            for (i, info) in frame_infos.iter().enumerate() {
                placements.push((
                    info.frame_idx,
                    y_offs[i].1,
                    x_offs[i].1,
                    info.y.len(),
                    info.x.len(),
                ));
            }
            if merged_epsg_opt.is_none() {
                merged_epsg_opt = Some(primary_epsg);
            }
            if primary_grid_shape.is_none() {
                primary_grid_shape = Some([merged_y.len(), merged_x.len()]);
            }
            plans.push(MergedGridPlan {
                rel_container,
                epsg: primary_epsg,
                projection_rel: frame_infos[0].projection_rel.clone(),
                merged_x,
                merged_y,
                dx,
                dy,
                placements,
            });
        }
        if !plans.is_empty() {
            freq_grid_plans.insert(freq.clone(), plans);
        }
    }

    if freq_grid_plans.is_empty() {
        return Err(NisarL2MosaicError::NoCommonGrids);
    }

    // All validation passed! Now create output directory & temp `.part` file.
    fs::create_dir_all(&req.output_dir)
        .map_err(|err| NisarL2MosaicError::Io(format!("create output_dir failed: {err}")))?;
    let target_path = req.output_dir.join(&output_filename);
    let part_path = req.output_dir.join(format!("{output_filename}.part"));
    if part_path.exists() {
        let _ = fs::remove_file(&part_path);
    }
    let mut part_guard = PartGuard::new(part_path.clone());

    let mut datasets_mosaicked = Vec::new();
    let mut overlap_stats = Vec::new();
    let mut gunw_phase_offsets = Vec::new();
    let mut copied_abs_paths = Vec::new();
    let mut written_paths = HashSet::new();

    // Compute union boundingPolygon across all merged grids.
    let mut min_lon = f64::INFINITY;
    let mut max_lon = f64::NEG_INFINITY;
    let mut min_lat = f64::INFINITY;
    let mut max_lat = f64::NEG_INFINITY;
    for plans in freq_grid_plans.values() {
        for plan in plans {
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

    // Scope the HDF5 writer handle so it flushes & closes cleanly before rename/verify.
    {
        let dst = H5File::create(&part_path)
            .map_err(|err| NisarL2MosaicError::Io(format!("HDF5 create failed: {err}")))?;

        // Copy root attributes from primary file.
        if let Ok(root_attrs) = files[0].attr_names() {
            copy_object_attributes(files[0].id(), dst.id(), &root_attrs, false)
                .map_err(NisarL2MosaicError::Io)?;
        }

        let dst_science = dst
            .create_group("science")
            .map_err(|err| NisarL2MosaicError::Io(err.to_string()))?;
        let dst_band = dst_science
            .create_group(&primary_band)
            .map_err(|err| NisarL2MosaicError::Io(err.to_string()))?;
        if let Ok(src_band_grp) = files[0].group(&format!("/science/{primary_band}")) {
            if let Ok(attrs) = src_band_grp.attr_names() {
                let _ = copy_object_attributes(src_band_grp.id(), dst_band.id(), &attrs, false);
            }
        }
        let dst_level = dst_band
            .create_group(&primary_level)
            .map_err(|err| NisarL2MosaicError::Io(err.to_string()))?;
        if let Ok(src_level_grp) =
            files[0].group(&format!("/science/{primary_band}/{primary_level}"))
        {
            if let Ok(attrs) = src_level_grp.attr_names() {
                let _ = copy_object_attributes(src_level_grp.id(), dst_level.id(), &attrs, false);
            }
        }
        let dst_grids = dst_level
            .create_group("grids")
            .map_err(|err| NisarL2MosaicError::Io(err.to_string()))?;

        // Copy full identification and metadata subtrees from the primary frame.
        if let Ok(src_band_grp) = files[0].group(&format!("/science/{primary_band}")) {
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
            files[0].group(&format!("/science/{primary_band}/{primary_level}"))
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

        // Write each mosaicked frequency & grid container.
        for (freq, plans) in &freq_grid_plans {
            let src_freq_path = format!("/science/{primary_band}/{primary_level}/grids/{freq}");
            let dst_freq = dst_grids
                .create_group(freq)
                .map_err(|err| NisarL2MosaicError::Io(err.to_string()))?;

            // Copy freq-level attrs and small metadata datasets (`projection`, `listOf*`, etc.)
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

            for plan in plans {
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

                // Find first frame that actually contains this container to copy attrs/metadata.
                let lead_frame_idx = plan.placements[0].0;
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
                copied_abs_paths.push(format!("{abs_container}/xCoordinates"));
                copied_abs_paths.push(format!("{abs_container}/yCoordinates"));
                written_paths.insert(format!("{abs_container}/xCoordinates"));
                written_paths.insert(format!("{abs_container}/yCoordinates"));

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

                // Collect union of all non-reserved dataset names across contributing frames.
                let mut ds_names: BTreeSet<String> = BTreeSet::new();
                for &(frame_idx, _, _, _, _) in &plan.placements {
                    if let Ok(cg) = files[frame_idx].group(&abs_container) {
                        if let Ok(members) = cg.member_names() {
                            for m in members {
                                if !is_reserved_non_raster_name(&m) && cg.dataset(&m).is_ok() {
                                    ds_names.insert(m);
                                }
                            }
                        }
                    }
                }

                // Sort dataset names so coherenceMagnitude & connectedComponents are
                // mosaicked BEFORE unwrappedPhase (required for high-coherence GUNW offset alignment).
                let mut ordered_ds_names: Vec<String> = ds_names.into_iter().collect();
                ordered_ds_names.sort_by_key(|name| {
                    let priority = match name.as_str() {
                        "coherenceMagnitude" => 0,
                        "connectedComponents" => 1,
                        "unwrappedPhase" => 2,
                        _ => 3,
                    };
                    (priority, name.clone())
                });

                let merged_ny = plan.merged_y.len();
                let merged_nx = plan.merged_x.len();
                let mut container_merged_coh: Option<Vec<f64>> = None;
                let mut container_merged_cc: Option<Vec<i64>> = None;

                for ds_name in ordered_ds_names {
                    let abs_ds = format!("{abs_container}/{ds_name}");
                    if written_paths.contains(&abs_ds) {
                        continue;
                    }
                    // Find first frame providing this dataset.
                    let Some(&(first_fidx, _, _, _, _)) =
                        plan.placements.iter().find(|&&(fi, ..)| {
                            files[fi]
                                .group(&abs_container)
                                .and_then(|g| g.dataset(&ds_name))
                                .is_ok()
                        })
                    else {
                        continue;
                    };
                    let first_ds = files[first_fidx]
                        .dataset(&abs_ds)
                        .map_err(|err| NisarL2MosaicError::Io(err.to_string()))?;
                    let first_shape = first_ds.shape();
                    let Some(kind) = classify_dataset_scalar_kind(&first_ds) else {
                        // Copy non-numeric metadata datasets directly from first frame.
                        copy_dataset_hyperslab_raw(&first_ds, &dst_container, &ds_name, None)
                            .map_err(NisarL2MosaicError::Io)?;
                        written_paths.insert(abs_ds.clone());
                        copied_abs_paths.push(abs_ds);
                        continue;
                    };

                    // Handle 2D (ny, nx) and 3D (nbands, ny, nx) raster datasets on the merged grid.
                    let is_2d = first_shape.len() == 2;
                    let is_3d = first_shape.len() == 3;
                    if !is_2d && !is_3d {
                        copy_dataset_hyperslab_raw(&first_ds, &dst_container, &ds_name, None)
                            .map_err(NisarL2MosaicError::Io)?;
                        written_paths.insert(abs_ds.clone());
                        copied_abs_paths.push(abs_ds);
                        continue;
                    }

                    let src_fill = read_source_fill_bytes(&first_ds, kind);
                    let fill_elem = default_fill_bytes(kind, &ds_name, src_fill.as_deref());
                    let nbands = if is_3d { first_shape[0] } else { 1 };
                    let plane_len = merged_ny * merged_nx;
                    let total_elems = nbands
                        .checked_mul(plane_len)
                        .ok_or_else(|| NisarL2MosaicError::Io("MOSAIC_ELEM_OVERFLOW".to_owned()))?;
                    let mut out_bytes = fill_elem.repeat(total_elems);
                    let mut has_valid = vec![false; total_elems];
                    let mut has_any = vec![false; total_elems];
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

                    for (placement_pos, &(fidx, r0, c0, fny, fnx)) in
                        plan.placements.iter().enumerate()
                    {
                        let Ok(frame_grp) = files[fidx].group(&abs_container) else {
                            continue;
                        };
                        let Ok(frame_ds) = frame_grp.dataset(&ds_name) else {
                            continue;
                        };
                        let (fshape, fbuf, fkind) =
                            read_dataset_raw_bytes(&frame_ds).map_err(NisarL2MosaicError::Io)?;
                        if fkind != kind {
                            continue;
                        }
                        if is_2d && (fshape.len() != 2 || fshape[0] != fny || fshape[1] != fnx) {
                            continue;
                        }
                        if is_3d
                            && (fshape.len() != 3
                                || fshape[0] != nbands
                                || fshape[1] != fny
                                || fshape[2] != fnx)
                        {
                            continue;
                        }

                        // Compute GUNW unwrapped phase offset for secondary frames (2D).
                        let phase_shift_rad = if is_2d && is_unwrapped_phase && placement_pos > 0 {
                            let sec_coh = read_frame_scalar_layer_if_present(
                                &frame_grp,
                                "coherenceMagnitude",
                                fny,
                                fnx,
                            );
                            let sec_cc = read_frame_scalar_layer_if_present(
                                &frame_grp,
                                "connectedComponents",
                                fny,
                                fnx,
                            );
                            let rec = compute_gunw_phase_offset(&GunwOverlapContext {
                                dataset_path: &abs_ds,
                                secondary_frame_idx: fidx,
                                merged_ny,
                                merged_nx,
                                merged_data: &out_bytes,
                                merged_valid: &has_valid,
                                merged_kind: kind,
                                merged_coh: container_merged_coh.as_deref(),
                                merged_cc: container_merged_cc.as_deref(),
                                sec_r0: r0,
                                sec_c0: c0,
                                sec_ny: fny,
                                sec_nx: fnx,
                                sec_data: &fbuf,
                                sec_coh: sec_coh.as_ref(),
                                sec_cc: sec_cc.as_ref(),
                            });
                            let shift = rec.applied_offset_rad;
                            gunw_phase_offsets.push(rec);
                            shift
                        } else {
                            0.0
                        };

                        let elem_size = kind.elem_size();
                        for b in 0..nbands {
                            for ry in 0..fny {
                                let my = r0 + ry;
                                for rx in 0..fnx {
                                    let mx = c0 + rx;
                                    let sidx = (b * fny + ry) * fnx + rx;
                                    let midx = (b * merged_ny + my) * merged_nx + mx;
                                    match kind {
                                        ScalarKind::Complex64 | ScalarKind::Complex128 => {
                                            let (inc_valid, inc_finite, inc_re, inc_im) =
                                                is_valid_complex_elem(&fbuf, sidx, kind);
                                            if inc_valid {
                                                if has_valid[midx] {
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
                                                    let ss = sidx * elem_size;
                                                    let ms = midx * elem_size;
                                                    out_bytes[ms..ms + elem_size]
                                                        .copy_from_slice(&fbuf[ss..ss + elem_size]);
                                                    has_valid[midx] = true;
                                                    has_any[midx] = true;
                                                    valid_written += 1;
                                                }
                                            } else if inc_finite && !has_any[midx] {
                                                let ss = sidx * elem_size;
                                                let ms = midx * elem_size;
                                                out_bytes[ms..ms + elem_size]
                                                    .copy_from_slice(&fbuf[ss..ss + elem_size]);
                                                has_any[midx] = true;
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
                                            let is_fill = src_fill
                                                .as_deref()
                                                .and_then(|fb| read_as_f64_scalar(fb, 0, kind))
                                                .is_some_and(|fv| fv.is_finite() && raw_val == fv);
                                            if is_fill {
                                                continue;
                                            }
                                            let adj_val = raw_val + phase_shift_rad;
                                            if has_valid[midx] {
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
                                                has_valid[midx] = true;
                                                has_any[midx] = true;
                                                valid_written += 1;
                                            }
                                        }
                                        _ if kind.is_integer() => {
                                            let ss = sidx * elem_size;
                                            let ms = midx * elem_size;
                                            let inc_slice = &fbuf[ss..ss + elem_size];
                                            let inc_is_fill = inc_slice == fill_elem.as_slice();
                                            if !inc_is_fill {
                                                if has_valid[midx] {
                                                    overlap_pixels += 1;
                                                } else {
                                                    out_bytes[ms..ms + elem_size]
                                                        .copy_from_slice(inc_slice);
                                                    has_valid[midx] = true;
                                                    has_any[midx] = true;
                                                    valid_written += 1;
                                                }
                                            } else if !has_any[midx] {
                                                out_bytes[ms..ms + elem_size]
                                                    .copy_from_slice(inc_slice);
                                                has_any[midx] = true;
                                            }
                                        }
                                        _ => {}
                                    }
                                }
                            }
                        }
                    }

                    // Cache merged coherenceMagnitude / connectedComponents for sibling unwrappedPhase.
                    if is_2d && ds_name == "coherenceMagnitude" {
                        let mut coh = vec![f64::NAN; plane_len];
                        for i in 0..plane_len {
                            if has_valid[i] {
                                if let Some(v) = read_as_f64_scalar(&out_bytes, i, kind) {
                                    coh[i] = v;
                                }
                            }
                        }
                        container_merged_coh = Some(coh);
                    } else if is_2d && ds_name == "connectedComponents" {
                        let mut cc = vec![0i64; plane_len];
                        for i in 0..plane_len {
                            if has_valid[i] {
                                if let Some(v) = read_as_f64_scalar(&out_bytes, i, kind) {
                                    cc[i] = v as i64;
                                }
                            }
                        }
                        container_merged_cc = Some(cc);
                    }

                    write_dataset_raw_bytes(
                        &first_ds,
                        &dst_container,
                        &ds_name,
                        &out_shape,
                        &out_bytes,
                        Some(&fill_elem),
                    )
                    .map_err(NisarL2MosaicError::Io)?;
                    written_paths.insert(abs_ds.clone());
                    copied_abs_paths.push(abs_ds.clone());
                    datasets_mosaicked.push(abs_ds.clone());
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
                let src_list_ds = files[0]
                    .dataset(&format!(
                        "/science/{primary_band}/identification/listOfFrequencies"
                    ))
                    .ok();
                let mut merged_freqs: Vec<String> = Vec::new();
                for f in &frequencies {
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
            // Merge zeroDopplerStartTime (min) and zeroDopplerEndTime (max) when present.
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

            // Add non-breaking mosaic provenance datasets & attributes.
            let _ = write_u32_1d(&dst_ident, "mosaicFrameNumbers", &frame_numbers);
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
            let frames_csv = frame_numbers
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(",");
            let gunw_json =
                serde_json::to_string(&gunw_phase_offsets).unwrap_or_else(|_| "[]".to_owned());
            for obj_id in [dst.id(), dst_ident.id()] {
                let _ = write_u8_attr(obj_id, "eostage_mosaic", 1);
                let _ = write_str_attr(obj_id, "eostage_mosaic_frame_span", &frame_span_token);
                let _ = write_str_attr(obj_id, "eostage_mosaic_frames", &frames_csv);
                let _ = write_str_attr(obj_id, "eostage_mosaic_gunw_offsets_json", &gunw_json);
            }
            // Note: also preserve `frameNumber` from the lead frame as scalar integer for
            // strict compatibility with existing NISAR readers (e.g., isce3/MintPy/GDAL).
            if dst_ident.dataset("frameNumber").is_err() {
                if let Ok(ds) = dst_ident.new_dataset::<u32>().create("frameNumber") {
                    let _ = ds.write_scalar(&frame_numbers[0]);
                }
            }
        }

        // Suppress unused-import warning on VarLenAscii if unused across targets.
        let _ = std::marker::PhantomData::<VarLenAscii>;

        // Rebuild HDF5 dimension scales so GDAL / h5py / isce3 / MintPy read CRS & axes natively.
        rebuild_dimension_scales(&files[0], &dst, &copied_abs_paths);

        dst.flush()
            .map_err(|err| NisarL2MosaicError::Io(format!("HDF5 flush failed: {err}")))?;
    }

    // Close source handles before atomic rename.
    drop(files);

    // Quick structural read-back verification before promoting.
    {
        let verify = H5File::open(&part_path).map_err(|err| {
            NisarL2MosaicError::Io(format!("mosaic read-back verification failed: {err}"))
        })?;
        let _ = verify
            .group(&format!("/science/{primary_band}/{primary_level}/grids"))
            .map_err(|err| {
                NisarL2MosaicError::Io(format!("mosaic missing grids group on verify: {err}"))
            })?;
    }

    let output_bytes = fs::metadata(&part_path)
        .map_err(|err| NisarL2MosaicError::Io(format!("stat .part failed: {err}")))?
        .len();
    fs::rename(&part_path, &target_path)
        .map_err(|err| NisarL2MosaicError::Io(format!("atomic rename failed: {err}")))?;
    part_guard.disarm();

    Ok(NisarL2MosaicResult {
        output_path: target_path,
        output_filename,
        output_bytes,
        band: primary_band,
        product_level: primary_level,
        frame_numbers,
        frame_span_token,
        merged_epsg: merged_epsg_opt.unwrap_or(0),
        primary_grid_shape: primary_grid_shape.unwrap_or([0, 0]),
        bounding_polygon_wkt,
        datasets_mosaicked,
        overlap_stats,
        gunw_phase_offsets,
    })
}

/// Writes `multiframe_manifest.json` atomically to `output_dir`.
pub fn write_multiframe_manifest(
    output_dir: &Path,
    manifest: &insar_core::NisarMultiframeManifest,
) -> Result<PathBuf, String> {
    fs::create_dir_all(output_dir).map_err(|err| format!("create output_dir failed: {err}"))?;
    let target = output_dir.join("multiframe_manifest.json");
    let part = output_dir.join("multiframe_manifest.json.part");
    let json = serde_json::to_vec_pretty(manifest)
        .map_err(|err| format!("serialize multiframe manifest failed: {err}"))?;
    fs::write(&part, json).map_err(|err| format!("write manifest .part failed: {err}"))?;
    fs::rename(&part, &target).map_err(|err| format!("rename manifest failed: {err}"))?;
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(label: &str) -> PathBuf {
        let id = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "eostage_nisar_l2_mosaic_{label}_{}_{}",
            std::process::id(),
            id
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[derive(Clone, Copy)]
    #[repr(C)]
    struct Complex64 {
        r: f32,
        i: f32,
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
        let dir = temp_dir("gslc");
        let g73 = "NISAR_L2_PR_GSLC_037_163_D_073_2005_DHDH_A_20261206T225743_20261206T225818_P05036_N_F_J_001";
        let g74 = "NISAR_L2_PR_GSLC_037_163_D_074_2005_DHDH_A_20261206T225818_20261206T225853_P05036_N_F_J_001";
        let p73 = dir.join(format!("{g73}_SUBSET.h5"));
        let p74 = dir.join(format!("{g74}_SUBSET.h5"));

        // EPSG:32646 (UTM 46N - Nyingchi area), dx = 10m, dy = -10m (north-up)
        let x: Vec<f64> = (0..6).map(|i| 500_000.0 + i as f64 * 10.0).collect();
        let y73: Vec<f64> = (0..6).map(|i| 3_250_000.0 - i as f64 * 10.0).collect();
        // Overlap on 2 rows: y = 3_249_960, 3_249_950; extends south to 3_249_910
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
        let merged_y: Vec<f64> = out
            .dataset("/science/LSAR/GSLC/grids/frequencyA/yCoordinates")
            .unwrap()
            .read_raw()
            .unwrap();
        assert_eq!(merged_y.len(), 10);
        assert_eq!(merged_y[0], 3_250_000.0);
        assert_eq!(merged_y[9], 3_249_910.0);

        let hh_ds = out
            .dataset("/science/LSAR/GSLC/grids/frequencyA/HH")
            .unwrap();
        let (shape, raw, kind) = read_dataset_raw_bytes(&hh_ds).unwrap();
        assert_eq!(kind, ScalarKind::Complex64);
        assert_eq!(shape, vec![10, 6]);
        // Primary pixel (row 5, col 2) wins overlap deterministically -> exact value from frame 73
        let (_, _, re_ov, im_ov) = is_valid_complex_elem(&raw, 5 * 6 + 2, kind);
        assert_eq!(re_ov, vals73[5 * 6 + 2].r as f64);
        assert_eq!(im_ov, vals73[5 * 6 + 2].i as f64);
        // Secondary-only pixel (row 9, col 3 -> frame 74 row 5, col 3) -> exact value from frame 74
        let (_, _, re_s, im_s) = is_valid_complex_elem(&raw, 9 * 6 + 3, kind);
        assert_eq!(re_s, vals74[5 * 6 + 3].r as f64);
        assert_eq!(im_s, vals74[5 * 6 + 3].i as f64);

        // Metadata preserved & updated
        assert!(out.group("/science/LSAR/GSLC/metadata/orbit").is_ok());
        assert!(out.group("/science/LSAR/GSLC/metadata/attitude").is_ok());
        assert!(out
            .group("/science/LSAR/GSLC/metadata/processingInformation")
            .is_ok());
        let span = read_scalar_string(
            &out.dataset("/science/LSAR/identification/mosaicFrameSpan")
                .unwrap(),
        )
        .unwrap();
        assert_eq!(span.trim(), "F073-074");
        let end_t = read_scalar_string(
            &out.dataset("/science/LSAR/identification/zeroDopplerEndTime")
                .unwrap(),
        )
        .unwrap();
        assert!(end_t.contains("22:58:53"));

        let ov = res
            .overlap_stats
            .iter()
            .find(|s| s.dataset_path.ends_with("/HH"))
            .unwrap();
        assert_eq!(ov.overlap_pixels, 12);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn gcov_float32_mosaic_with_nan_fill_and_mask() {
        let dir = temp_dir("gcov");
        let g73 = "NISAR_L2_PR_GCOV_037_163_D_073_2005_DHDH_A_20261206T225743_20261206T225818_P05036_N_F_J_001";
        let g74 = "NISAR_L2_PR_GCOV_037_163_D_074_2005_DHDH_A_20261206T225818_20261206T225853_P05036_N_F_J_001";
        let p73 = dir.join(format!("{g73}_SUBSET.h5"));
        let p74 = dir.join(format!("{g74}_SUBSET.h5"));

        let x: Vec<f64> = (0..4).map(|i| 500_000.0 + i as f64 * 20.0).collect();
        let y73: Vec<f64> = (0..4).map(|i| 3_250_000.0 - i as f64 * 20.0).collect();
        let y74: Vec<f64> = (2..6).map(|i| 3_250_000.0 - i as f64 * 20.0).collect();

        // Frame 73 has a NaN hole at (row 3, col 1) which frame 74 fills!
        let mut hhhh73 = vec![1.5f32; 16];
        hhhh73[3 * 4 + 1] = f32::NAN;
        let mut mask73 = vec![1u8; 16];
        mask73[3 * 4 + 1] = 0;

        let hhhh74 = vec![2.25f32; 16];
        let mask74 = vec![1u8; 16];

        {
            let f = H5File::create(&p73).unwrap();
            let grp = write_basic_nisar_meta(
                &f,
                "LSAR",
                "GCOV",
                g73,
                73,
                32646,
                ("2026-12-06T22:57:43", "2026-12-06T22:58:18"),
            );
            write_axes(&grp, &x, &y73);
            grp.new_dataset::<f32>()
                .shape([4, 4])
                .create("HHHH")
                .unwrap()
                .write_raw(&hhhh73)
                .unwrap();
            grp.new_dataset::<u8>()
                .shape([4, 4])
                .create("mask")
                .unwrap()
                .write_raw(&mask73)
                .unwrap();
        }
        {
            let f = H5File::create(&p74).unwrap();
            let grp = write_basic_nisar_meta(
                &f,
                "LSAR",
                "GCOV",
                g74,
                74,
                32646,
                ("2026-12-06T22:58:18", "2026-12-06T22:58:53"),
            );
            write_axes(&grp, &x, &y74);
            grp.new_dataset::<f32>()
                .shape([4, 4])
                .create("HHHH")
                .unwrap()
                .write_raw(&hhhh74)
                .unwrap();
            grp.new_dataset::<u8>()
                .shape([4, 4])
                .create("mask")
                .unwrap()
                .write_raw(&mask74)
                .unwrap();
        }

        let res = execute_nisar_l2_mosaic(&NisarL2MosaicRequest {
            input_paths: vec![p73, p74],
            product_level: "GCOV".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![73, 74],
            source_granule_ids: vec![g73.to_owned(), g74.to_owned()],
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
        assert_eq!(hhhh.len(), 24);
        assert_eq!(hhhh[0], 1.5);
        // Hole in primary filled by secondary
        assert_eq!(hhhh[3 * 4 + 1], 2.25);
        assert_eq!(mask[3 * 4 + 1], 1);
        // Secondary-only row
        assert_eq!(hhhh[5 * 4 + 2], 2.25);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn gunw_unwrapped_phase_removes_artificial_2pi_3_seam_jump() {
        let dir = temp_dir("gunw");
        let g73 = "NISAR_L2_PR_GUNW_037_163_D_073_038_2005_SH_A_20261206T225743_20261206T225818_20261218T225743_20261218T225818_P05036_N_F_J_001";
        let g74 = "NISAR_L2_PR_GUNW_037_163_D_074_038_2005_SH_A_20261206T225818_20261206T225853_20261218T225818_20261218T225853_P05036_N_F_J_001";
        let p73 = dir.join(format!("{g73}_SUBSET.h5"));
        let p74 = dir.join(format!("{g74}_SUBSET.h5"));

        let nx = 6usize;
        let ny_frame = 8usize;
        let x: Vec<f64> = (0..nx).map(|i| 500_000.0 + i as f64 * 80.0).collect();
        let y73: Vec<f64> = (0..ny_frame)
            .map(|i| 3_250_000.0 - i as f64 * 80.0)
            .collect();
        // Overlap rows 4..8 (4 rows * 6 cols = 24 overlap pixels!)
        let y74: Vec<f64> = (4..12).map(|i| 3_250_000.0 - i as f64 * 80.0).collect();

        // Smooth physical phase field phi(r, c) = 0.3 * r + 0.1 * c
        let true_phase =
            |global_r: usize, c: usize| -> f32 { (0.3 * global_r as f64 + 0.1 * c as f64) as f32 };
        let jump = 2.0 * PI * 3.0; // Artificial 2*pi*3 offset on frame 74!

        let unw73: Vec<f32> = (0..ny_frame)
            .flat_map(|r| (0..nx).map(move |c| true_phase(r, c)))
            .collect();
        let unw74: Vec<f32> = (0..ny_frame)
            .flat_map(|r| (0..nx).map(move |c| (true_phase(r + 4, c) as f64 - jump) as f32))
            .collect();
        let coh73 = vec![0.85f32; ny_frame * nx];
        let coh74 = vec![0.88f32; ny_frame * nx];
        let cc73 = vec![1u8; ny_frame * nx];
        let cc74 = vec![2u8; ny_frame * nx];

        for (path, gid, fnum, y, unw, coh, cc) in [
            (&p73, g73, 73, &y73, &unw73, &coh73, &cc73),
            (&p74, g74, 74, &y74, &unw74, &coh74, &cc74),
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
            let unw_grp = ensure_group_path(&freq, "unwrappedInterferogram/HH").unwrap();
            write_axes(&unw_grp, &x, y);
            unw_grp
                .new_dataset::<f32>()
                .shape([ny_frame, nx])
                .create("unwrappedPhase")
                .unwrap()
                .write_raw(unw)
                .unwrap();
            unw_grp
                .new_dataset::<f32>()
                .shape([ny_frame, nx])
                .create("coherenceMagnitude")
                .unwrap()
                .write_raw(coh)
                .unwrap();
            unw_grp
                .new_dataset::<u8>()
                .shape([ny_frame, nx])
                .create("connectedComponents")
                .unwrap()
                .write_raw(cc)
                .unwrap();
        }

        let res = execute_nisar_l2_mosaic(&NisarL2MosaicRequest {
            input_paths: vec![p73, p74],
            product_level: "GUNW".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![73, 74],
            source_granule_ids: vec![g73.to_owned(), g74.to_owned()],
            output_dir: dir.clone(),
            output_filename: None,
        })
        .expect("GUNW mosaic should succeed");

        assert_eq!(res.gunw_phase_offsets.len(), 1);
        let rec = &res.gunw_phase_offsets[0];
        assert_eq!(rec.offset_mode, "integer_2pi");
        assert_eq!(rec.integer_cycles, 3);
        assert!(rec.high_coherence_used);
        assert_eq!(rec.overlap_pixel_count, 24);
        assert!(
            rec.median_residual_rad < 1e-5,
            "residual should be < 1e-5 rad, got {}",
            rec.median_residual_rad
        );

        let out = H5File::open(&res.output_path).unwrap();
        let merged_unw: Vec<f32> = out
            .dataset("/science/LSAR/GUNW/grids/frequencyA/unwrappedInterferogram/HH/unwrappedPhase")
            .unwrap()
            .read_raw()
            .unwrap();
        assert_eq!(merged_unw.len(), 12 * nx);
        for r in 0..12 {
            for c in 0..nx {
                let err = (merged_unw[r * nx + c] - true_phase(r, c)).abs();
                assert!(err < 1e-5, "seam mismatch at ({r},{c}): err={err}");
            }
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn refuses_cross_utm_and_incompatible_grid_spacing_without_side_effects() {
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

        // Cross-UTM
        let err_crs = execute_nisar_l2_mosaic(&NisarL2MosaicRequest {
            input_paths: vec![p_a.clone(), p_b],
            product_level: "GCOV".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![73, 74],
            source_granule_ids: vec![],
            output_dir: out_dir.clone(),
            output_filename: None,
        })
        .unwrap_err();
        assert!(matches!(
            err_crs,
            NisarL2MosaicError::IncompatibleCrs { .. }
        ));
        assert!(err_crs.is_geogrid_incompatibility());
        assert!(!out_dir.exists(), "zero side effects before rejection");

        // Incompatible spacing
        let err_step = execute_nisar_l2_mosaic(&NisarL2MosaicRequest {
            input_paths: vec![p_a.clone(), p_c],
            product_level: "GCOV".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![73, 74],
            source_granule_ids: vec![],
            output_dir: out_dir.clone(),
            output_filename: None,
        })
        .unwrap_err();
        assert!(matches!(
            err_step,
            NisarL2MosaicError::IncompatibleGridSpacing { .. }
        ));
        assert!(err_step.is_geogrid_incompatibility());
        assert!(!out_dir.exists());

        // Sub-pixel phase mismatch
        let err_phase = execute_nisar_l2_mosaic(&NisarL2MosaicRequest {
            input_paths: vec![p_a, p_d],
            product_level: "GCOV".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![73, 74],
            source_granule_ids: vec![],
            output_dir: out_dir.clone(),
            output_filename: None,
        })
        .unwrap_err();
        assert!(matches!(
            err_phase,
            NisarL2MosaicError::IncompatibleGridPhase { .. }
        ));
        assert!(err_phase.is_geogrid_incompatibility());
        assert!(!out_dir.exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_non_l2_level() {
        let err = execute_nisar_l2_mosaic(&NisarL2MosaicRequest {
            input_paths: vec![PathBuf::from("a.h5"), PathBuf::from("b.h5")],
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![73, 74],
            source_granule_ids: vec![],
            output_dir: std::env::temp_dir(),
            output_filename: None,
        })
        .unwrap_err();
        assert!(matches!(err, NisarL2MosaicError::UnsupportedLevel { .. }));
    }

    #[test]
    fn writes_l1_pass_grouped_multiframe_manifest_atomically() {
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
        assert!(!dir.join("multiframe_manifest.json.part").exists());

        let parsed: insar_core::NisarMultiframeManifest =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(parsed.groups.len(), 1);
        assert_eq!(parsed.groups[0].frames, vec![73, 74]);
        assert_eq!(parsed.groups[0].members.len(), 2);
        assert_eq!(parsed.groups[0].status, "pass_grouped_separate");

        let _ = fs::remove_dir_all(&dir);
    }
}
