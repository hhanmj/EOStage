//! True along-track concatenation engine for consecutive same-pass NISAR L1 `RSLC` frames.
//!
//! Combines two or more consecutive same-pass NISAR L1 `RSLC` HDF5 files (`LSAR` or `SSAR`)
//! into a single self-contained, `isce3`/`GAMMA`/`GMTSAR`-compatible HDF5 file:
//! - Enforces strict fail-closed admission gates BEFORE creating any staging file:
//!   * uniform science band (`LSAR`/`SSAR`) and `RSLC` product level
//!   * consistent pass identity (`track`, `direction`, `lookDirection`, `cycle` when present,
//!     contiguous frame numbers without gaps or duplicates)
//!   * parseable `seconds since <UTC>` epochs with exact `i128` nanosecond epoch conversion
//!   * identical `zeroDopplerTimeSpacing` (`dt`, rel diff <= 1e-7)
//!   * sub-threshold azimuth sample-phase alignment (`|delta| <= 1e-2` lines)
//!   * contiguous or overlapping azimuth coverage (no gaps)
//!   * identical frequency set and polarization sets (order-insensitive, matching real NISAR)
//!   * identical `slantRangeSpacing` (`dr`, rel diff <= 1e-7) and integer range-start offset
//!     (`<= 1e-3` samples; zero-pads union range grid if subset windows differ)
//!   * consistent `processedCenterFrequency` and `processedRangeBandwidth` (rel diff <= 1e-7)
//!   * matching native complex storage dtype (`complex64` or `complex32` half-float `CFloat16`)
//!   * consistent `geolocationGrid` EPSG / heights and `orbit` state vector parity
//! - Deterministic primary-anchor ordering (`(aoi_overlap_area_desc, valid_lines_desc,
//!   frame_number_asc, granule_id_asc)`), anchoring phase & reference epoch to the primary frame.
//! - Overlap seam complex cross-correlation check (`coherence` & `phase_diff_rad`) with exact
//!   deterministic midpoint cut (ZERO linear feathering; preserves exact speckle statistics and
//!   interferometric phase variance; bit-exact copy when `|phase_diff| <= 1e-3 rad`).
//! - Bounded-memory row-strip streaming (512-row strips matching native chunk height) so multi-GB
//!   real RSLC frames concatenate cleanly without loading entire rasters into memory.
//! - Complete NISAR L1 RSLC metadata LUT merging:
//!   * `swaths/zeroDopplerTime`, `swaths/frequency{A,B}/slantRange`, `inputDataExceptionMask`,
//!     `validSamplesSubSwath{1..N}` (shifted by range column offset)
//!   * `metadata/orbit/*` (deduplicated strictly sorted, optional `acceleration`)
//!   * `metadata/attitude/*` (deduplicated strictly sorted, quaternion sign continuity
//!     `q_i . q_{i-1} >= 0`, optional `eulerAngles`/`angularVelocity`)
//!   * `metadata/processingInformation/parameters/*` (incl. `referenceTerrainHeight` and
//!     per-frequency `dopplerCentroid`, `fmRate`, `azimuthFMRate`)
//!   * `metadata/geolocationGrid/*` (3D `height x zeroDopplerTime x slantRange` cubes,
//!     handling slight real-data `slantRange` jitter via 1D linear resampling onto primary axis
//!     and strictly monotonic seam-midpoint `zeroDopplerTime` concatenation)
//!   * `metadata/calibrationInformation/*` (`geometry`, `elevationAntennaPattern`,
//!     `noiseEquivalentBackscatter`, `crosstalk`, scalar calibration terms)
//!   * `identification/*` (merged `boundingPolygon`, `zeroDopplerStartTime`/`EndTime`,
//!     `granuleId`, `frameNumber` + provenance arrays, `hasInputDataException` OR,
//!     `listOfFrequencies`, `mosaicConcatFingerprint`)
//!   * HDF5 Dimension Scales rebuilt for `swaths` and `geolocationGrid`
//! - Collision-safe canonical naming (`*_F073-074_..._CONCAT_SUBSET.h5` or
//!   `*_CONCAT_SUBSET-<8hex>.h5` if another distinct file occupies the path), `H5F_ACC_EXCL`
//!   staging, deep readback verification, and atomic rename.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ffi::CString;
use std::os::raw::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use hdf5::types::VarLenUnicode;
use hdf5::{File as H5File, Group as H5Group};
use hdf5_sys::h5d::{H5Dclose, H5Dcreate2, H5Dget_space, H5Dget_type, H5Dread, H5Dwrite};
use hdf5_sys::h5f::{H5Fclose, H5Fcreate, H5F_ACC_EXCL};
use hdf5_sys::h5i::hid_t;
use hdf5_sys::h5p::{
    H5Pclose, H5Pcreate, H5Pset_chunk, H5Pset_deflate, H5P_CLS_DATASET_CREATE, H5P_DEFAULT,
};
use hdf5_sys::h5s::{
    H5S_seloper_t, H5Sclose, H5Screate_simple, H5Sget_simple_extent_dims,
    H5Sget_simple_extent_ndims, H5Sselect_hyperslab,
};
use hdf5_sys::h5t::{
    H5T_class_t, H5T_order_t, H5T_sign_t, H5Tclose, H5Tcopy, H5Tget_class, H5Tget_order,
    H5Tget_sign, H5Tget_size,
};
use insar_core::{
    canonical_nisar_concat_filename, canonical_nisar_concat_stem, collision_safe_nisar_filename,
    format_nisar_frame_span_token, order_nisar_mosaic_anchors, parse_nisar_granule_tokens,
    NisarFrameAnchorMetrics,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::nisar_l2_mosaic::{
    check_target_not_symlink, classify_dataset_scalar_kind, default_buffer_init_bytes,
    detect_product_level_in_file, ensure_real_dir, f16_bits_to_f32, read_dataset_raw_bytes,
    read_explicit_fill_bytes, read_f32_elem, read_f64_1d, read_f64_elem,
    read_frame_identification_frame_number, read_frame_identification_granule_id, unique_nonce_hex,
    validate_safe_filename, validate_safe_output_dir, verify_regular_non_symlink,
    write_dataset_raw_bytes, write_f32_elem, write_f64_1d_with_source, write_f64_elem,
    write_str_attr, write_u32_attr, write_u8_attr, PartGuard, ScalarKind,
};
use crate::nisar_multilevel_subset::{
    copy_metadata_group_recursive, copy_object_attributes, detect_science_band, ensure_group_path,
    read_scalar_string, read_string_list, try_promote_no_clobber_once,
    write_fixed_ascii_list_with_source, write_scalar_string_preserving_kind,
    NoClobberPromoteOutcome,
};

const MAX_CONCAT_GRID_PIXELS: usize = 500_000_000;
const DT_REL_TOL: f64 = 1e-7;
const DR_REL_TOL: f64 = 1e-7;
const FREQ_BW_REL_TOL: f64 = 1e-7;
const AZ_PHASE_SAMPLES_TOL: f64 = 1e-2;
const RG_START_SAMPLES_TOL: f64 = 1e-3;
const EMPIRICAL_SPACING_REL_TOL: f64 = 1e-5;
const ORBIT_DEDUP_DT_S: f64 = 1e-6;
const ORBIT_MAX_POS_DIFF_M: f64 = 1.0;
const ORBIT_MAX_VEL_DIFF_MPS: f64 = 0.1;
const ATTITUDE_DEDUP_DT_S: f64 = 1e-6;
const LUT_DEDUP_DT_S: f64 = 1e-4;
const GEO_SR_RESAMPLE_JITTER_M: f64 = 1.0;
const OVERLAP_MIN_COHERENCE: f64 = 0.8;
const OVERLAP_PHASE_WARN_RAD: f64 = 1e-3;
const CONTAINED_OWNER_PHASE_CONSISTENCY_TOL_RAD: f64 = OVERLAP_PHASE_WARN_RAD * 2.0;
const OVERLAP_MAX_SAMPLE_BANDS: usize = 16;
const OVERLAP_SAMPLE_BAND_ROWS: usize = 64;
const OVERLAP_FULL_CHECK_MAX_PIXELS: usize = 2_000_000;
const STREAM_STRIP_ROWS: usize = 512;

static CONCAT_TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Typed errors returned when L1 RSLC frames cannot be concatenated safely.
#[derive(Clone, Debug, Error, PartialEq)]
pub enum NisarRslcConcatError {
    #[error("NISAR_RSLC_CONCAT_INSUFFICIENT_INPUTS: need at least 2 RSLC HDF5 files, got {count}")]
    InsufficientInputs { count: usize },
    #[error("NISAR_RSLC_CONCAT_UNSUPPORTED_LEVEL: expected RSLC, got '{level}'")]
    UnsupportedLevel { level: String },
    #[error("NISAR_RSLC_CONCAT_MIXED_BAND_OR_LEVEL: expected {expected_band}/{expected_level}, got {actual_band}/{actual_level} in {path}")]
    MixedBandOrLevel {
        expected_band: String,
        expected_level: String,
        actual_band: String,
        actual_level: String,
        path: String,
    },
    #[error("NISAR_RSLC_CONCAT_PASS_MISMATCH: {reason}")]
    PassMismatch { reason: String },
    #[error("NISAR_RSLC_CONCAT_NON_CONTIGUOUS_FRAMES: {reason}")]
    NonContiguousFrames { reason: String },
    #[error("NISAR_RSLC_CONCAT_INCOMPATIBLE_EPOCH: {reason}")]
    IncompatibleEpoch { reason: String },
    #[error("NISAR_RSLC_CONCAT_INCOMPATIBLE_AZIMUTH_SPACING: dt {primary_dt} vs {secondary_dt} (rel diff {rel_diff:.3e})")]
    IncompatibleAzimuthSpacing {
        primary_dt: f64,
        secondary_dt: f64,
        rel_diff: f64,
    },
    #[error("NISAR_RSLC_CONCAT_INCOMPATIBLE_AZIMUTH_PHASE: frame {frame} phase offset {phase_samples:.5} samples exceeds {tol}")]
    IncompatibleAzimuthPhase {
        frame: u32,
        phase_samples: f64,
        tol: f64,
    },
    #[error("NISAR_RSLC_CONCAT_AZIMUTH_GAP: gap between frame {prev_frame} end ({prev_end:.6} s) and frame {next_frame} start ({next_start:.6} s)")]
    AzimuthGap {
        prev_frame: u32,
        prev_end: f64,
        next_frame: u32,
        next_start: f64,
    },
    #[error("NISAR_RSLC_CONCAT_INCOMPATIBLE_RANGE_GRID: frequency '{frequency}': {reason}")]
    IncompatibleRangeGrid { frequency: String, reason: String },
    #[error("NISAR_RSLC_CONCAT_INCOMPATIBLE_SCHEMA: {reason}")]
    IncompatibleSchema { reason: String },
    #[error("NISAR_RSLC_CONCAT_INCOMPATIBLE_ORBIT: {reason}")]
    IncompatibleOrbit { reason: String },
    #[error("NISAR_RSLC_CONCAT_LOW_OVERLAP_COHERENCE: seam F{left_frame}-F{right_frame} freq {frequency} pol {polarization} coherence {coherence:.4} < {min_coherence}")]
    LowOverlapCoherence {
        left_frame: u32,
        right_frame: u32,
        frequency: String,
        polarization: String,
        coherence: f64,
        min_coherence: f64,
    },
    #[error("NISAR_RSLC_CONCAT_GRID_TOO_LARGE: frequency '{frequency}' shape ({rows}, {cols}) exceeds cap {cap}")]
    GridTooLarge {
        frequency: String,
        rows: usize,
        cols: usize,
        cap: usize,
    },
    #[error("NISAR_RSLC_CONCAT_UNSAFE_PATH: {0}")]
    UnsafePath(String),
    #[error("NISAR_RSLC_CONCAT_VERIFY_FAILED: {0}")]
    VerificationFailed(String),
    #[error("NISAR_RSLC_CONCAT_IO: {0}")]
    Io(String),
}

/// Request to concatenate consecutive same-pass NISAR L1 `RSLC` HDF5 files along track.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NisarRslcConcatRequest {
    pub input_paths: Vec<PathBuf>,
    #[serde(default = "default_rslc_level")]
    pub product_level: String,
    pub band: String,
    #[serde(default)]
    pub frame_numbers: Vec<u32>,
    #[serde(default)]
    pub source_granule_ids: Vec<String>,
    /// Optional AOI bounding box `[west, south, east, north]` in WGS84 degrees for
    /// deterministic primary-frame anchor selection (`area_desc, valid_lines_desc, frame_asc, granule_asc`).
    #[serde(default)]
    pub aoi_bbox_wgs84: Option<[f64; 4]>,
    pub output_dir: PathBuf,
    /// Optional explicit output filename (validated as single normal component).
    #[serde(default)]
    pub output_filename: Option<String>,
}

fn default_rslc_level() -> String {
    "RSLC".to_owned()
}

/// Measured complex coherence & seam continuity across one adjacent frame boundary.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NisarRslcSeamStats {
    pub left_frame: u32,
    pub right_frame: u32,
    pub frequency: String,
    pub polarization: String,
    pub overlap_lines: usize,
    pub sampled_pixels: usize,
    pub complex_coherence: f64,
    pub phase_diff_rad: f64,
    pub amp_ratio_right_over_left: f64,
    pub cut_row_global: usize,
    pub phase_correction_applied_rad: f64,
    pub warning: Option<String>,
}

/// Result of a completed, readback-verified L1 RSLC along-track concatenation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NisarRslcConcatResult {
    pub output_path: PathBuf,
    pub output_filename: String,
    pub output_bytes: u64,
    pub collision_renamed: bool,
    pub concat_fingerprint: String,
    pub band: String,
    pub product_level: String,
    pub frame_numbers: Vec<u32>,
    pub frame_span_token: String,
    pub primary_anchor_frame: u32,
    pub primary_anchor_granule_id: String,
    pub anchor_selection_reason: String,
    pub reference_epoch_units: String,
    pub total_azimuth_lines: usize,
    pub frequency_shapes: BTreeMap<String, [usize; 2]>,
    pub bounding_polygon_wkt: String,
    pub orbit_epochs: usize,
    pub attitude_epochs: usize,
    pub geolocation_grid_shape: Option<[usize; 3]>,
    pub datasets_concatenated: Vec<String>,
    pub seam_stats: Vec<NisarRslcSeamStats>,
    pub warnings: Vec<String>,
}

// ============================================================================
// Pure UTC epoch parsing & exact i128 nanosecond offset helpers
// ============================================================================

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Howard Hinnant's civil-to-days algorithm (days since 1970-01-01 UTC).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = month as i64;
    let d = day as i64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Parses `"seconds since YYYY-MM-DD[T ]HH:MM:SS[.frac][Z]"` into exact nanoseconds
/// since the Unix epoch (`1970-01-01T00:00:00Z`).
pub(crate) fn parse_seconds_since_epoch_ns(units: &str) -> Option<i128> {
    let trimmed = units.trim();
    let rest = trimmed
        .strip_prefix("seconds since ")
        .or_else(|| trimmed.strip_prefix("Seconds since "))?;
    let ts = rest.trim().trim_end_matches('Z').trim_end_matches('z');
    let bytes = ts.as_bytes();
    if bytes.len() < 19 {
        return None;
    }
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || (bytes[10] != b'T' && bytes[10] != b't' && bytes[10] != b' ')
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }
    let year: i64 = ts[0..4].parse().ok()?;
    let month: u32 = ts[5..7].parse().ok()?;
    let day: u32 = ts[8..10].parse().ok()?;
    let hour: i64 = ts[11..13].parse().ok()?;
    let min: i64 = ts[14..16].parse().ok()?;
    let sec: i64 = ts[17..19].parse().ok()?;

    if !(1..=12).contains(&month) {
        return None;
    }
    let dim = days_in_month(year, month);
    if day == 0
        || day > dim
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&min)
        || !(0..=59).contains(&sec)
    {
        return None;
    }

    let frac_ns: i128 = if ts.len() > 19 {
        let after = &ts[19..];
        let digits = after.strip_prefix('.')?;
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let mut buf = [b'0'; 9];
        for (i, b) in digits.bytes().take(9).enumerate() {
            buf[i] = b;
        }
        let s = std::str::from_utf8(&buf).ok()?;
        s.parse::<i128>().ok()?
    } else {
        0
    };

    let days = days_from_civil(year, month, day) as i128;
    let total_secs = days
        .checked_mul(86_400)?
        .checked_add((hour as i128) * 3_600 + (min as i128) * 60 + (sec as i128))?;
    total_secs.checked_mul(1_000_000_000)?.checked_add(frac_ns)
}

fn read_dataset_units(group: &H5Group, ds_name: &str) -> Option<String> {
    let ds = group.dataset(ds_name).ok()?;
    read_attr_string(&ds, "units")
}

fn attr_is_single_element_locked(obj_id: hid_t, cname: &CString) -> bool {
    unsafe {
        if hdf5_sys::h5a::H5Aexists(obj_id, cname.as_ptr()) <= 0 {
            return false;
        }
        let aid = hdf5_sys::h5a::H5Aopen(obj_id, cname.as_ptr(), H5P_DEFAULT);
        if aid < 0 {
            return false;
        }
        let space_id = hdf5_sys::h5a::H5Aget_space(aid);
        let single = if space_id >= 0 {
            let sclass = hdf5_sys::h5s::H5Sget_simple_extent_type(space_id);
            let ok = match sclass {
                hdf5_sys::h5s::H5S_class_t::H5S_SCALAR => true,
                hdf5_sys::h5s::H5S_class_t::H5S_SIMPLE => {
                    hdf5_sys::h5s::H5Sget_simple_extent_npoints(space_id) == 1
                }
                _ => false,
            };
            hdf5_sys::h5s::H5Sclose(space_id);
            ok
        } else {
            false
        };
        hdf5_sys::h5a::H5Aclose(aid);
        single
    }
}

fn read_attr_string(obj: &hdf5::Location, attr_name: &str) -> Option<String> {
    let cname = CString::new(attr_name).ok()?;
    // Strict dataspace check before any scalar attribute read (blocks multi-element attributes).
    let is_single = {
        let _h5_lock = hdf5_sys::LOCK.lock();
        attr_is_single_element_locked(obj.id(), &cname)
    };
    if !is_single {
        return None;
    }

    let attr = obj.attr(attr_name).ok()?;
    if let Ok(s) = attr.read_scalar::<VarLenUnicode>() {
        return Some(s.as_str().trim().to_owned());
    }
    if let Ok(s) = attr.read_scalar::<hdf5::types::VarLenAscii>() {
        return Some(s.as_str().trim().to_owned());
    }
    if let Ok(s) = attr.read_scalar::<hdf5::types::FixedAscii<256>>() {
        return Some(s.as_str().trim().to_owned());
    }
    if let Ok(s) = attr.read_scalar::<hdf5::types::FixedUnicode<256>>() {
        return Some(s.as_str().trim().to_owned());
    }
    // Fallback for arbitrary-length fixed-size ASCII scalar attributes.
    let _h5_lock = hdf5_sys::LOCK.lock();
    unsafe {
        if !attr_is_single_element_locked(obj.id(), &cname) {
            return None;
        }
        let aid = hdf5_sys::h5a::H5Aopen(obj.id(), cname.as_ptr(), H5P_DEFAULT);
        if aid < 0 {
            return None;
        }
        let tid = hdf5_sys::h5a::H5Aget_type(aid);
        if tid < 0 {
            hdf5_sys::h5a::H5Aclose(aid);
            return None;
        }
        let cls = hdf5_sys::h5t::H5Tget_class(tid);
        let is_var = hdf5_sys::h5t::H5Tis_variable_str(tid) > 0;
        let out = if cls == hdf5_sys::h5t::H5T_class_t::H5T_STRING && !is_var {
            let sz = hdf5_sys::h5t::H5Tget_size(tid);
            if sz > 0 && sz <= 4096 {
                let mut buf = vec![0u8; sz];
                let rc = hdf5_sys::h5a::H5Aread(aid, tid, buf.as_mut_ptr() as *mut c_void);
                if rc >= 0 {
                    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
                    Some(String::from_utf8_lossy(&buf[..end]).trim().to_owned())
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };
        hdf5_sys::h5t::H5Tclose(tid);
        hdf5_sys::h5a::H5Aclose(aid);
        out
    }
}

fn is_scalar_dataset(ds: &hdf5::Dataset) -> bool {
    let sh = ds.shape();
    sh.is_empty() || (sh.len() == 1 && sh[0] == 1)
}

fn read_scalar_f64(group: &H5Group, name: &str) -> Option<f64> {
    let ds = group.dataset(name).ok()?;
    if !is_scalar_dataset(&ds) {
        return None;
    }
    match classify_dataset_scalar_kind(&ds)? {
        ScalarKind::F64 => ds.read_scalar::<f64>().ok(),
        ScalarKind::F32 => ds.read_scalar::<f32>().ok().map(f64::from),
        _ => None,
    }
}

fn try_read_scalar_i64(group: &H5Group, name: &str) -> Result<Option<i64>, String> {
    let Ok(ds) = group.dataset(name) else {
        return Ok(None);
    };
    if !is_scalar_dataset(&ds) {
        return Err(format!("{name} is not a scalar dataset"));
    }
    match classify_dataset_scalar_kind(&ds) {
        Some(ScalarKind::I64) => ds
            .read_scalar::<i64>()
            .map(Some)
            .map_err(|e| format!("{name} i64 read failed: {e}")),
        Some(ScalarKind::U64) => {
            let v = ds
                .read_scalar::<u64>()
                .map_err(|e| format!("{name} u64 read failed: {e}"))?;
            i64::try_from(v)
                .map(Some)
                .map_err(|_| format!("{name} u64 value ({v}) exceeds i64::MAX"))
        }
        Some(ScalarKind::I32) => ds
            .read_scalar::<i32>()
            .map(|v| Some(i64::from(v)))
            .map_err(|e| format!("{name} i32 read failed: {e}")),
        Some(ScalarKind::U32) => ds
            .read_scalar::<u32>()
            .map(|v| Some(i64::from(v)))
            .map_err(|e| format!("{name} u32 read failed: {e}")),
        Some(ScalarKind::I16) => ds
            .read_scalar::<i16>()
            .map(|v| Some(i64::from(v)))
            .map_err(|e| format!("{name} i16 read failed: {e}")),
        Some(ScalarKind::U16) => ds
            .read_scalar::<u16>()
            .map(|v| Some(i64::from(v)))
            .map_err(|e| format!("{name} u16 read failed: {e}")),
        Some(ScalarKind::I8) => ds
            .read_scalar::<i8>()
            .map(|v| Some(i64::from(v)))
            .map_err(|e| format!("{name} i8 read failed: {e}")),
        Some(ScalarKind::U8) => ds
            .read_scalar::<u8>()
            .map(|v| Some(i64::from(v)))
            .map_err(|e| format!("{name} u8 read failed: {e}")),
        other => Err(format!("{name} has non-integer scalar dtype {other:?}")),
    }
}

#[cfg(test)]
fn read_scalar_i64(group: &H5Group, name: &str) -> Option<i64> {
    try_read_scalar_i64(group, name).ok().flatten()
}

fn read_ident_string(file: &H5File, band: &str, name: &str) -> Option<String> {
    let grp = file
        .group(&format!("/science/{band}/identification"))
        .ok()?;
    let ds = grp.dataset(name).ok()?;
    read_scalar_string(&ds).ok().map(|s| s.trim().to_owned())
}

fn try_read_ident_i64(file: &H5File, band: &str, name: &str) -> Result<Option<i64>, String> {
    let Ok(grp) = file.group(&format!("/science/{band}/identification")) else {
        return Ok(None);
    };
    try_read_scalar_i64(&grp, name)
}

#[cfg(test)]
fn read_ident_i64(file: &H5File, band: &str, name: &str) -> Option<i64> {
    try_read_ident_i64(file, band, name).ok().flatten()
}

fn median_f64(values: &mut [f64]) -> Option<f64> {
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

fn validate_strict_monotonic_axis(vals: &[f64], label: &str) -> Result<f64, String> {
    if vals.len() < 2 {
        return Err(format!("{label}: need >= 2 samples, got {}", vals.len()));
    }
    if !vals.iter().all(|v| v.is_finite()) {
        return Err(format!("{label}: contains non-finite values"));
    }
    let mut diffs = Vec::with_capacity(vals.len() - 1);
    for w in vals.windows(2) {
        let d = w[1] - w[0];
        if d <= 0.0 {
            return Err(format!(
                "{label}: not strictly increasing ({} -> {})",
                w[0], w[1]
            ));
        }
        diffs.push(d);
    }
    median_f64(&mut diffs).ok_or_else(|| format!("{label}: empty diffs"))
}

// ============================================================================
// Half-float f16 encoding for optional constant phase rotation on complex32
// ============================================================================

fn f32_to_f16_bits(val: f32) -> u16 {
    let b = val.to_bits();
    let sign = ((b >> 16) & 0x8000) as u16;
    let exp = ((b >> 23) & 0xff) as i32 - 127 + 15;
    let mant = b & 0x007f_ffff;
    if exp <= 0 {
        if exp < -10 {
            return sign;
        }
        let m = (mant | 0x0080_0000) >> (1 - exp);
        sign | (((m + 0x0000_1000) >> 13) as u16)
    } else if exp >= 31 {
        if (b & 0x7f80_0000) == 0x7f80_0000 && mant != 0 {
            sign | 0x7e00
        } else {
            sign | 0x7c00
        }
    } else {
        sign | ((exp as u16) << 10) | (((mant + 0x0000_1000) >> 13) as u16)
    }
}

fn read_complex_elem(buf: &[u8], idx: usize, kind: ScalarKind) -> Option<(f64, f64)> {
    match kind {
        ScalarKind::Complex32 => {
            let off = idx * 4;
            let re = f16_bits_to_f32(u16::from_le_bytes([buf[off], buf[off + 1]])) as f64;
            let im = f16_bits_to_f32(u16::from_le_bytes([buf[off + 2], buf[off + 3]])) as f64;
            if re.is_finite() && im.is_finite() {
                Some((re, im))
            } else {
                None
            }
        }
        ScalarKind::Complex64 => {
            let off = idx * 8;
            let re =
                f32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]]) as f64;
            let im =
                f32::from_le_bytes([buf[off + 4], buf[off + 5], buf[off + 6], buf[off + 7]]) as f64;
            if re.is_finite() && im.is_finite() {
                Some((re, im))
            } else {
                None
            }
        }
        ScalarKind::Complex128 => {
            let off = idx * 16;
            let re = f64::from_le_bytes(buf[off..off + 8].try_into().ok()?);
            let im = f64::from_le_bytes(buf[off + 8..off + 16].try_into().ok()?);
            if re.is_finite() && im.is_finite() {
                Some((re, im))
            } else {
                None
            }
        }
        _ => None,
    }
}

fn write_complex_elem_rotated(
    buf: &mut [u8],
    idx: usize,
    kind: ScalarKind,
    re: f64,
    im: f64,
    cos_p: f64,
    sin_p: f64,
) {
    let nr = re * cos_p - im * sin_p;
    let ni = re * sin_p + im * cos_p;
    match kind {
        ScalarKind::Complex32 => {
            let off = idx * 4;
            let r16 = f32_to_f16_bits(nr as f32).to_le_bytes();
            let i16 = f32_to_f16_bits(ni as f32).to_le_bytes();
            buf[off..off + 2].copy_from_slice(&r16);
            buf[off + 2..off + 4].copy_from_slice(&i16);
        }
        ScalarKind::Complex64 => {
            let off = idx * 8;
            buf[off..off + 4].copy_from_slice(&(nr as f32).to_le_bytes());
            buf[off + 4..off + 8].copy_from_slice(&(ni as f32).to_le_bytes());
        }
        ScalarKind::Complex128 => {
            let off = idx * 16;
            buf[off..off + 8].copy_from_slice(&nr.to_le_bytes());
            buf[off + 8..off + 16].copy_from_slice(&ni.to_le_bytes());
        }
        _ => {}
    }
}

// ============================================================================
// Hyperslab raw HDF5 read/write helpers (strictly synchronized with hdf5_sys::LOCK)
// ============================================================================

fn read_2d_rows_raw(
    ds: &hdf5::Dataset,
    start_row: usize,
    num_rows: usize,
    start_col: usize,
    num_cols: usize,
    elem_size: usize,
) -> Result<Vec<u8>, String> {
    let total_elems = num_rows
        .checked_mul(num_cols)
        .ok_or_else(|| "hyperslab element overflow".to_owned())?;
    let total_bytes = total_elems
        .checked_mul(elem_size)
        .ok_or_else(|| "hyperslab byte overflow".to_owned())?;
    let mut buf = vec![0u8; total_bytes];
    if total_elems == 0 {
        return Ok(buf);
    }

    let _h5_lock = hdf5_sys::LOCK.lock();
    unsafe {
        let tid = H5Dget_type(ds.id());
        if tid < 0 {
            return Err("H5Dget_type failed on read_2d_rows_raw".to_owned());
        }
        let file_space = H5Dget_space(ds.id());
        if file_space < 0 {
            H5Tclose(tid);
            return Err("H5Dget_space failed on read_2d_rows_raw".to_owned());
        }
        let ndims = H5Sget_simple_extent_ndims(file_space);
        let mut dims = [0u64; 2];
        let ext_ok = if ndims == 2 {
            H5Sget_simple_extent_dims(file_space, dims.as_mut_ptr(), std::ptr::null_mut()) == 2
        } else {
            false
        };
        if !ext_ok {
            H5Sclose(file_space);
            H5Tclose(tid);
            return Err(format!(
                "read_2d_rows_raw expected 2D dataset, got rank {ndims}"
            ));
        }
        let row_end = start_row.checked_add(num_rows);
        let col_end = start_col.checked_add(num_cols);
        if row_end.is_none_or(|e| (e as u64) > dims[0])
            || col_end.is_none_or(|e| (e as u64) > dims[1])
        {
            H5Sclose(file_space);
            H5Tclose(tid);
            return Err(format!(
                "H5Dread hyperslab out of bounds (start=[{start_row},{start_col}], count=[{num_rows},{num_cols}], shape=[{},{}])",
                dims[0], dims[1]
            ));
        }
        let offset = [start_row as u64, start_col as u64];
        let count = [num_rows as u64, num_cols as u64];
        let sel_rc = H5Sselect_hyperslab(
            file_space,
            H5S_seloper_t::H5S_SELECT_SET,
            offset.as_ptr(),
            std::ptr::null(),
            count.as_ptr(),
            std::ptr::null(),
        );
        let mem_space = H5Screate_simple(2, count.as_ptr(), count.as_ptr());
        let rc = if sel_rc >= 0 && mem_space >= 0 {
            H5Dread(
                ds.id(),
                tid,
                mem_space,
                file_space,
                H5P_DEFAULT,
                buf.as_mut_ptr() as *mut c_void,
            )
        } else {
            -1
        };
        if mem_space >= 0 {
            H5Sclose(mem_space);
        }
        H5Sclose(file_space);
        H5Tclose(tid);
        if rc < 0 {
            return Err(format!(
                "H5Dread hyperslab failed (start=[{start_row},{start_col}], count=[{num_rows},{num_cols}])"
            ));
        }
    }
    Ok(buf)
}

fn create_2d_dataset_matching(
    src_ds: &hdf5::Dataset,
    dst_parent: &H5Group,
    name: &str,
    rows: usize,
    cols: usize,
    deflate_level: u32,
) -> Result<hid_t, String> {
    let cname = CString::new(name).map_err(|_| format!("invalid dataset name '{name}'"))?;
    let dims = [rows as u64, cols as u64];
    let _h5_lock = hdf5_sys::LOCK.lock();
    unsafe {
        let src_tid = H5Dget_type(src_ds.id());
        if src_tid < 0 {
            return Err(format!("H5Dget_type failed ({name})"));
        }
        let dst_tid = H5Tcopy(src_tid);
        H5Tclose(src_tid);
        if dst_tid < 0 {
            return Err(format!("H5Tcopy failed ({name})"));
        }
        let space_id = H5Screate_simple(2, dims.as_ptr(), dims.as_ptr());
        if space_id < 0 {
            H5Tclose(dst_tid);
            return Err(format!("H5Screate_simple failed ({name})"));
        }
        let dcpl = H5Pcreate(*H5P_CLS_DATASET_CREATE);
        if dcpl >= 0 && rows > 0 && cols > 0 {
            let chunk = [dims[0].min(512), dims[1].min(512)];
            let _ = H5Pset_chunk(dcpl, 2, chunk.as_ptr());
            if deflate_level > 0 {
                let _ = H5Pset_deflate(dcpl, deflate_level);
            }
        }
        let did = H5Dcreate2(
            dst_parent.id(),
            cname.as_ptr(),
            dst_tid,
            space_id,
            H5P_DEFAULT,
            if dcpl >= 0 { dcpl } else { H5P_DEFAULT },
            H5P_DEFAULT,
        );
        if dcpl >= 0 {
            H5Pclose(dcpl);
        }
        H5Sclose(space_id);
        H5Tclose(dst_tid);
        if did < 0 {
            return Err(format!("H5Dcreate2 failed ({name})"));
        }
        Ok(did)
    }
}

fn write_2d_rows_raw(
    dst_did: hid_t,
    start_row: usize,
    num_rows: usize,
    num_cols: usize,
    buf: &[u8],
) -> Result<(), String> {
    if num_rows == 0 || num_cols == 0 {
        return Ok(());
    }
    let _h5_lock = hdf5_sys::LOCK.lock();
    unsafe {
        let tid = H5Dget_type(dst_did);
        if tid < 0 {
            return Err("H5Dget_type failed on write_2d_rows_raw".to_owned());
        }
        let file_space = H5Dget_space(dst_did);
        if file_space < 0 {
            H5Tclose(tid);
            return Err("H5Dget_space failed on write_2d_rows_raw".to_owned());
        }
        let ndims = H5Sget_simple_extent_ndims(file_space);
        let mut dims = [0u64; 2];
        let ext_ok = if ndims == 2 {
            H5Sget_simple_extent_dims(file_space, dims.as_mut_ptr(), std::ptr::null_mut()) == 2
        } else {
            false
        };
        if !ext_ok {
            H5Sclose(file_space);
            H5Tclose(tid);
            return Err(format!(
                "write_2d_rows_raw expected 2D dataset, got rank {ndims}"
            ));
        }
        if start_row
            .checked_add(num_rows)
            .is_none_or(|e| (e as u64) > dims[0])
            || (num_cols as u64) > dims[1]
        {
            H5Sclose(file_space);
            H5Tclose(tid);
            return Err(format!(
                "H5Dwrite hyperslab out of bounds (start_row={start_row}, count=[{num_rows},{num_cols}], shape=[{},{}])",
                dims[0], dims[1]
            ));
        }
        let offset = [start_row as u64, 0u64];
        let count = [num_rows as u64, num_cols as u64];
        let sel_rc = H5Sselect_hyperslab(
            file_space,
            H5S_seloper_t::H5S_SELECT_SET,
            offset.as_ptr(),
            std::ptr::null(),
            count.as_ptr(),
            std::ptr::null(),
        );
        let mem_space = H5Screate_simple(2, count.as_ptr(), count.as_ptr());
        let rc = if sel_rc >= 0 && mem_space >= 0 {
            H5Dwrite(
                dst_did,
                tid,
                mem_space,
                file_space,
                H5P_DEFAULT,
                buf.as_ptr() as *const c_void,
            )
        } else {
            -1
        };
        if mem_space >= 0 {
            H5Sclose(mem_space);
        }
        H5Sclose(file_space);
        H5Tclose(tid);
        if rc < 0 {
            return Err(format!(
                "H5Dwrite hyperslab failed (start_row={start_row}, count=[{num_rows},{num_cols}])"
            ));
        }
    }
    Ok(())
}

fn write_f64_attr(obj_id: hid_t, name: &str, value: f64) -> Result<(), String> {
    let cname = CString::new(name).map_err(|_| "invalid attr name".to_owned())?;
    let _h5_lock = hdf5_sys::LOCK.lock();
    unsafe {
        if hdf5_sys::h5a::H5Aexists(obj_id, cname.as_ptr()) > 0 {
            let _ = hdf5_sys::h5a::H5Adelete(obj_id, cname.as_ptr());
        }
        let sid = hdf5_sys::h5s::H5Screate(hdf5_sys::h5s::H5S_class_t::H5S_SCALAR);
        if sid < 0 {
            return Err(format!("H5Screate scalar attr failed ({name})"));
        }
        let aid = hdf5_sys::h5a::H5Acreate2(
            obj_id,
            cname.as_ptr(),
            *hdf5_sys::h5t::H5T_NATIVE_DOUBLE,
            sid,
            H5P_DEFAULT,
            H5P_DEFAULT,
        );
        let rc = if aid >= 0 {
            hdf5_sys::h5a::H5Awrite(
                aid,
                *hdf5_sys::h5t::H5T_NATIVE_DOUBLE,
                &value as *const f64 as *const c_void,
            )
        } else {
            -1
        };
        if aid >= 0 {
            hdf5_sys::h5a::H5Aclose(aid);
        }
        H5Sclose(sid);
        if rc < 0 {
            return Err(format!("H5Awrite f64 attr failed ({name})"));
        }
    }
    Ok(())
}

fn write_i64_attr(obj_id: hid_t, name: &str, value: i64) -> Result<(), String> {
    let cname = CString::new(name).map_err(|_| "invalid attr name".to_owned())?;
    let _h5_lock = hdf5_sys::LOCK.lock();
    unsafe {
        if hdf5_sys::h5a::H5Aexists(obj_id, cname.as_ptr()) > 0 {
            let _ = hdf5_sys::h5a::H5Adelete(obj_id, cname.as_ptr());
        }
        let sid = hdf5_sys::h5s::H5Screate(hdf5_sys::h5s::H5S_class_t::H5S_SCALAR);
        if sid < 0 {
            return Err(format!("H5Screate scalar attr failed ({name})"));
        }
        let aid = hdf5_sys::h5a::H5Acreate2(
            obj_id,
            cname.as_ptr(),
            *hdf5_sys::h5t::H5T_NATIVE_INT64,
            sid,
            H5P_DEFAULT,
            H5P_DEFAULT,
        );
        let rc = if aid >= 0 {
            hdf5_sys::h5a::H5Awrite(
                aid,
                *hdf5_sys::h5t::H5T_NATIVE_INT64,
                &value as *const i64 as *const c_void,
            )
        } else {
            -1
        };
        if aid >= 0 {
            hdf5_sys::h5a::H5Aclose(aid);
        }
        H5Sclose(sid);
        if rc < 0 {
            return Err(format!("H5Awrite i64 attr failed ({name})"));
        }
    }
    Ok(())
}

fn set_dataset_as_dim_scale(ds: &hdf5::Dataset, name: &str) -> Result<(), String> {
    crate::nisar_hdf5_dimension_scales::set_scale(ds, name)
        .map_err(|_| format!("H5DSset_scale failed ({name})"))
}

fn attach_dim_scale(
    file: &H5File,
    ds: &hdf5::Dataset,
    scale_path: &str,
    dim_idx: usize,
) -> Result<(), String> {
    crate::nisar_hdf5_dimension_scales::attach_scale(file, ds, scale_path, dim_idx)
        .map_err(|_| format!("H5DSattach_scale failed ({scale_path}, dim={dim_idx})"))
}

fn create_hdf5_staging_excl(dir: &Path, label: &str) -> Result<(PathBuf, H5File), String> {
    ensure_real_dir(dir)?;
    for _ in 0..32 {
        let seq = CONCAT_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let nonce = unique_nonce_hex(label, seq);
        let candidate = dir.join(format!(
            ".{label}.{}.{seq}.{nonce}.part",
            std::process::id()
        ));
        let Some(cpath) = candidate.to_str().and_then(|s| CString::new(s).ok()) else {
            return Err("staging path contains invalid UTF-8 or NUL".to_owned());
        };
        let fid = {
            let _h5_lock = hdf5_sys::LOCK.lock();
            unsafe { H5Fcreate(cpath.as_ptr(), H5F_ACC_EXCL, H5P_DEFAULT, H5P_DEFAULT) }
        };
        if fid >= 0 {
            {
                let _h5_lock = hdf5_sys::LOCK.lock();
                unsafe {
                    H5Fclose(fid);
                }
            }
            let h5 = H5File::open_rw(&candidate)
                .map_err(|err| format!("reopen H5F_ACC_EXCL staging failed: {err}"))?;
            return Ok((candidate, h5));
        }
        if candidate.exists() {
            continue;
        }
        return Err(format!(
            "HDF5 H5F_ACC_EXCL create failed for {}",
            candidate.display()
        ));
    }
    Err("exhausted unique H5F_ACC_EXCL staging filenames".to_owned())
}

// ============================================================================
// Online Welford statistics for complex SLC summary attributes
// ============================================================================

#[derive(Default)]
struct WelfordStats {
    count: u64,
    mean: f64,
    m2: f64,
    min: f64,
    max: f64,
}

impl WelfordStats {
    fn push(&mut self, x: f64) {
        if !x.is_finite() {
            return;
        }
        if self.count == 0 {
            self.min = x;
            self.max = x;
        } else {
            if x < self.min {
                self.min = x;
            }
            if x > self.max {
                self.max = x;
            }
        }
        self.count += 1;
        let delta = x - self.mean;
        self.mean += delta / (self.count as f64);
        let delta2 = x - self.mean;
        self.m2 += delta * delta2;
    }

    fn stddev(&self) -> f64 {
        if self.count > 1 {
            (self.m2 / ((self.count - 1) as f64)).sqrt()
        } else {
            0.0
        }
    }
}

// ============================================================================
// Overlap complex cross-correlation & seam calculation
// ============================================================================

type RawDatasetTriple = (Vec<usize>, Vec<u8>, ScalarKind);
type AlignedTimeAxis = (Vec<f64>, Option<String>, Option<i128>);
type GeolocationMergeOutput = (Option<[usize; 3]>, Option<String>, Vec<String>);

#[allow(clippy::too_many_arguments)]
fn compute_overlap_coherence(
    left_ds: &hdf5::Dataset,
    right_ds: &hdf5::Dataset,
    kind: ScalarKind,
    left_row_start: usize,
    right_row_start: usize,
    overlap_lines: usize,
    left_col_start: usize,
    right_col_start: usize,
    overlap_cols: usize,
) -> Result<(usize, f64, f64, f64), String> {
    if overlap_lines == 0 || overlap_cols == 0 {
        return Ok((0, 0.0, 0.0, 1.0));
    }
    let left_shape = left_ds.shape();
    let right_shape = right_ds.shape();
    if left_shape.len() != 2 || right_shape.len() != 2 {
        return Err("compute_overlap_coherence requires 2D datasets".to_owned());
    }
    if left_row_start
        .checked_add(overlap_lines)
        .is_none_or(|e| e > left_shape[0])
        || left_col_start
            .checked_add(overlap_cols)
            .is_none_or(|e| e > left_shape[1])
        || right_row_start
            .checked_add(overlap_lines)
            .is_none_or(|e| e > right_shape[0])
        || right_col_start
            .checked_add(overlap_cols)
            .is_none_or(|e| e > right_shape[1])
    {
        return Err(format!(
            "overlap coherence window out of bounds: left=([{left_row_start}+{overlap_lines}, {left_col_start}+{overlap_cols}] vs {left_shape:?}), right=([{right_row_start}+{overlap_lines}, {right_col_start}+{overlap_cols}] vs {right_shape:?})"
        ));
    }
    let elem_size = kind.elem_size();
    let total_px = overlap_lines.saturating_mul(overlap_cols);
    let bands: Vec<(usize, usize)> = if total_px <= OVERLAP_FULL_CHECK_MAX_PIXELS {
        // Read in chunks of up to 256 rows
        let mut out = Vec::new();
        let mut r = 0;
        while r < overlap_lines {
            let n = (overlap_lines - r).min(256);
            out.push((r, n));
            r += n;
        }
        out
    } else {
        let mut out = Vec::new();
        let band_h = OVERLAP_SAMPLE_BAND_ROWS.min(overlap_lines);
        let n_bands = OVERLAP_MAX_SAMPLE_BANDS.min(overlap_lines.div_ceil(band_h));
        for b in 0..n_bands {
            let start = if n_bands == 1 {
                0
            } else {
                (b * (overlap_lines - band_h)) / (n_bands - 1)
            };
            out.push((start, band_h));
        }
        out
    };

    let col_stride = if total_px <= OVERLAP_FULL_CHECK_MAX_PIXELS {
        1usize
    } else {
        overlap_cols.div_ceil(4096).max(1)
    };

    let mut sum_re = 0.0_f64;
    let mut sum_im = 0.0_f64;
    let mut sum_l2 = 0.0_f64;
    let mut sum_r2 = 0.0_f64;
    let mut sum_amp_l = 0.0_f64;
    let mut sum_amp_r = 0.0_f64;
    let mut sampled = 0usize;

    for (rel_r, n_rows) in bands {
        let l_start = left_row_start
            .checked_add(rel_r)
            .ok_or_else(|| "left overlap row overflow".to_owned())?;
        let r_start = right_row_start
            .checked_add(rel_r)
            .ok_or_else(|| "right overlap row overflow".to_owned())?;
        let lbuf = read_2d_rows_raw(
            left_ds,
            l_start,
            n_rows,
            left_col_start,
            overlap_cols,
            elem_size,
        )?;
        let rbuf = read_2d_rows_raw(
            right_ds,
            r_start,
            n_rows,
            right_col_start,
            overlap_cols,
            elem_size,
        )?;
        for r in 0..n_rows {
            let row_base = r * overlap_cols;
            let mut c = 0;
            while c < overlap_cols {
                let idx = row_base + c;
                if let (Some((lr, li)), Some((rr, ri))) = (
                    read_complex_elem(&lbuf, idx, kind),
                    read_complex_elem(&rbuf, idx, kind),
                ) {
                    let l2 = lr * lr + li * li;
                    let r2 = rr * rr + ri * ri;
                    if l2 > 0.0 && r2 > 0.0 {
                        // z_left * conj(z_right)
                        sum_re += lr * rr + li * ri;
                        sum_im += li * rr - lr * ri;
                        sum_l2 += l2;
                        sum_r2 += r2;
                        sum_amp_l += l2.sqrt();
                        sum_amp_r += r2.sqrt();
                        sampled += 1;
                    }
                }
                c += col_stride;
            }
        }
    }

    if sampled == 0 || sum_l2 <= 0.0 || sum_r2 <= 0.0 {
        return Ok((0, 0.0, 0.0, 1.0));
    }
    let cross_mag = (sum_re * sum_re + sum_im * sum_im).sqrt();
    let coherence = (cross_mag / (sum_l2 * sum_r2).sqrt()).clamp(0.0, 1.0);
    let phase_diff = sum_im.atan2(sum_re);
    let amp_ratio = if sum_amp_l > 0.0 {
        sum_amp_r / sum_amp_l
    } else {
        1.0
    };
    Ok((sampled, coherence, phase_diff, amp_ratio))
}

// ============================================================================
// WKT bounding polygon parsing & generation
// ============================================================================

fn parse_wkt_bbox(wkt: &str) -> Option<[f64; 4]> {
    let start = wkt.find("((")?;
    let end = wkt[start..].find("))")? + start;
    let body = &wkt[start + 2..end];
    let mut west = f64::INFINITY;
    let mut south = f64::INFINITY;
    let mut east = f64::NEG_INFINITY;
    let mut north = f64::NEG_INFINITY;
    let mut found = false;
    for pair in body.split(',') {
        let mut toks = pair.split_whitespace();
        let lon: f64 = toks.next()?.parse().ok()?;
        let lat: f64 = toks.next()?.parse().ok()?;
        if !lon.is_finite() || !lat.is_finite() {
            return None;
        }
        west = west.min(lon);
        east = east.max(lon);
        south = south.min(lat);
        north = north.max(lat);
        found = true;
    }
    if found {
        Some([west, south, east, north])
    } else {
        None
    }
}

fn bbox_intersection_area(a: [f64; 4], b: [f64; 4]) -> f64 {
    let dx = (a[2].min(b[2]) - a[0].max(b[0])).max(0.0);
    let dy = (a[3].min(b[3]) - a[1].max(b[1])).max(0.0);
    dx * dy
}

fn build_wkt_from_geolocation_grid(
    heights: &[f64],
    cx: &[u8],
    cy: &[u8],
    ny: usize,
    nx: usize,
) -> Option<String> {
    if heights.is_empty() || ny < 2 || nx < 2 {
        return None;
    }
    let h_idx = heights
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| a.abs().total_cmp(&b.abs()))
        .map(|(i, _)| i)?;
    let z = heights[h_idx];
    let base = h_idx * ny * nx;
    let pt = |r: usize, c: usize| -> Option<(f64, f64)> {
        let idx = base + r * nx + c;
        let x = read_f64_elem(cx, idx);
        let y = read_f64_elem(cy, idx);
        if x.is_finite() && y.is_finite() {
            Some((x, y))
        } else {
            None
        }
    };
    let step_y = ((ny - 1) / 16).max(1);
    let step_x = ((nx - 1) / 16).max(1);
    let mut ring: Vec<(f64, f64)> = Vec::new();
    let mut r = 0;
    while r < ny - 1 {
        if let Some(p) = pt(r, 0) {
            ring.push(p);
        }
        r += step_y;
    }
    let mut c = 0;
    while c < nx - 1 {
        if let Some(p) = pt(ny - 1, c) {
            ring.push(p);
        }
        c += step_x;
    }
    let mut r = ny - 1;
    while r > 0 {
        if let Some(p) = pt(r, nx - 1) {
            ring.push(p);
        }
        r = r.saturating_sub(step_y);
    }
    let mut c = nx - 1;
    while c > 0 {
        if let Some(p) = pt(0, c) {
            ring.push(p);
        }
        c = c.saturating_sub(step_x);
    }
    if ring.len() < 3 {
        return None;
    }
    ring.push(ring[0]);
    let coords: Vec<String> = ring
        .iter()
        .map(|(lon, lat)| format!("{lon:.10} {lat:.10} {z:.3}"))
        .collect();
    Some(format!("POLYGON (({}))", coords.join(",")))
}

fn build_wkt_from_union_bbox(b: [f64; 4]) -> String {
    format!(
        "POLYGON (({:.10} {:.10} 0,{:.10} {:.10} 0,{:.10} {:.10} 0,{:.10} {:.10} 0,{:.10} {:.10} 0))",
        b[0], b[1], b[2], b[1], b[2], b[3], b[0], b[3], b[0], b[1]
    )
}

// ============================================================================
// LUT merging helpers (orbit, attitude, doppler/fmRate, calibration, geolocationGrid)
// ============================================================================

struct FrameTimeRows {
    frame_pos: usize,
    is_anchor: bool,
    time: Vec<f64>,
    start_t: f64,
    end_t: f64,
}

/// Builds a strictly sorted, deduplicated list of `(source_frame_pos, source_row_idx, time_val)`
/// choosing the primary anchor frame whenever two frames share a timestamp within `dedup_dt_s`.
fn merge_monotonic_time_index(
    sources: &[FrameTimeRows],
    dedup_dt_s: f64,
) -> Vec<(usize, usize, f64)> {
    let mut all: Vec<(f64, bool, usize, usize)> = Vec::new();
    for src in sources {
        for (row_idx, &t) in src.time.iter().enumerate() {
            if t.is_finite() {
                all.push((t, !src.is_anchor, src.frame_pos, row_idx));
            }
        }
    }
    all.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    let mut out: Vec<(usize, usize, f64)> = Vec::with_capacity(all.len());
    for (t, is_non_anchor, frame_pos, row_idx) in all {
        if let Some(last) = out.last_mut() {
            if (t - last.2).abs() <= dedup_dt_s {
                // Keep whichever entry is already there (anchor sorted first).
                let _ = is_non_anchor;
                continue;
            }
        }
        out.push((frame_pos, row_idx, t));
    }
    out
}

/// Selects the minimal non-contained covering envelope over `[start, end)` integer intervals.
///
/// Sorting by `(start ASC, end DESC, !is_anchor ASC, orig_idx ASC)` guarantees:
/// - `envelope` has strictly increasing `start` (or equal only impossible when `end` strictly increases)
///   and strictly increasing `end`, so every midpoint seam cut `cut = max(s_i, s_{i+1}) + (min(e_i, e_{i+1}) - max(s_i, s_{i+1})) / 2`
///   lies strictly within BOTH adjacent frames' `[start, end]` bounds;
/// - every dominated frame `(dom_idx, cover_idx)` satisfies `cover.start <= dom.start && dom.end <= cover.end`.
fn select_azimuth_envelope(
    intervals: &[(usize, usize, bool, usize)],
) -> (Vec<usize>, Vec<(usize, usize)>) {
    let mut order: Vec<(usize, usize, bool, usize)> = intervals.to_vec();
    order.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| (!a.2).cmp(&(!b.2)))
            .then_with(|| a.3.cmp(&b.3))
    });
    let mut envelope: Vec<(usize, usize, usize)> = Vec::with_capacity(order.len());
    let mut dominated: Vec<(usize, usize)> = Vec::new();
    for (_start, end, _is_anchor, orig_idx) in order {
        if let Some(&(cover_idx, _cover_start, cover_end)) = envelope.last() {
            if end <= cover_end {
                dominated.push((orig_idx, cover_idx));
                continue;
            }
        }
        envelope.push((orig_idx, _start, end));
    }
    let env_indices = envelope.into_iter().map(|(idx, _, _)| idx).collect();
    (env_indices, dominated)
}

/// Computes sorted, disjoint sub-spans of `[target_start, target_end)` that are NOT yet covered
/// by any interval in `covered`. Each returned `(c0, c1)` has `c0 < c1`.
fn uncovered_col_spans(
    target_start: usize,
    target_end: usize,
    covered: &[(usize, usize)],
) -> Vec<(usize, usize)> {
    if target_start >= target_end {
        return Vec::new();
    }
    let mut rem = vec![(target_start, target_end)];
    for &(cs, ce) in covered {
        if cs >= ce {
            continue;
        }
        let mut next = Vec::with_capacity(rem.len() + 1);
        for (rs, re) in rem {
            if ce <= rs || cs >= re {
                next.push((rs, re));
            } else {
                if rs < cs {
                    next.push((rs, cs));
                }
                if ce < re {
                    next.push((ce, re));
                }
            }
        }
        rem = next;
        if rem.is_empty() {
            break;
        }
    }
    rem
}

/// Returns `(donor_frame_idx, fc0, fc1)` wing column spans owned by contained (dominated)
/// frames over `[sub_r0, sub_r1)` outside `owner_span`. SLC, `inputDataExceptionMask`, and
/// `validSamplesSubSwath` all call this helper so donor ownership is strictly identical.
fn compute_wing_donor_spans(
    sub_r0: usize,
    sub_r1: usize,
    owner_span: (usize, usize),
    frames: &[ValidatedFrame],
    fp: &FreqPlan,
    dominated_indices: &[usize],
) -> Vec<(usize, usize, usize)> {
    let mut covered = vec![owner_span];
    let mut donors = Vec::new();
    for &other_idx in dominated_indices {
        let of = &frames[other_idx];
        let o_start = of.az_row_start;
        let o_end = o_start.saturating_add(of.zt_aligned.len());
        if sub_r0 < o_start || sub_r1 > o_end {
            continue;
        }
        let oc_start = fp.frame_col_starts[other_idx];
        let oc_end = oc_start.saturating_add(fp.frame_col_lens[other_idx]);
        for (fc0, fc1) in uncovered_col_spans(oc_start, oc_end, &covered) {
            donors.push((other_idx, fc0, fc1));
            covered.push((fc0, fc1));
        }
    }
    donors
}

/// Builds a strictly monotonic time index using deterministic midpoint cuts across consecutive
/// frames (ideal for `geolocationGrid` whose sample times can have slight cross-frame phase jitter).
/// Filters out strictly contained frames first so outer frames retain their full trailing coverage.
fn merge_seam_cut_time_index(
    sources: &[FrameTimeRows],
    min_sep_s: f64,
) -> Vec<(usize, usize, f64)> {
    if sources.is_empty() {
        return Vec::new();
    }
    let mut order: Vec<usize> = (0..sources.len()).collect();
    order.sort_by(|&a, &b| {
        sources[a]
            .start_t
            .total_cmp(&sources[b].start_t)
            .then_with(|| sources[b].end_t.total_cmp(&sources[a].end_t))
            .then_with(|| (!sources[a].is_anchor).cmp(&(!sources[b].is_anchor)))
            .then_with(|| sources[a].frame_pos.cmp(&sources[b].frame_pos))
    });
    let mut active: Vec<&FrameTimeRows> = Vec::with_capacity(order.len());
    for idx in order {
        let cand = &sources[idx];
        if let Some(last) = active.last() {
            if cand.end_t <= last.end_t + min_sep_s {
                continue;
            }
        }
        active.push(cand);
    }
    let mut cuts: Vec<f64> = Vec::with_capacity(active.len().saturating_sub(1));
    for w in active.windows(2) {
        let overlap_end = w[0].end_t.min(w[1].end_t);
        let overlap_start = w[0].start_t.max(w[1].start_t);
        if overlap_end > overlap_start {
            cuts.push(0.5 * (overlap_start + overlap_end));
        } else {
            cuts.push(0.5 * (w[0].end_t + w[1].start_t));
        }
    }
    let mut out: Vec<(usize, usize, f64)> = Vec::new();
    for (idx, src) in active.iter().enumerate() {
        let lo = if idx == 0 {
            f64::NEG_INFINITY
        } else {
            cuts[idx - 1]
        };
        let hi = if idx + 1 == active.len() {
            f64::INFINITY
        } else {
            cuts[idx]
        };
        for (row_idx, &t) in src.time.iter().enumerate() {
            if !t.is_finite() {
                continue;
            }
            if t < lo || (idx + 1 < active.len() && t >= hi) {
                continue;
            }
            if let Some(last) = out.last() {
                if t <= last.2 + min_sep_s {
                    continue;
                }
            }
            out.push((src.frame_pos, row_idx, t));
        }
    }
    out
}

/// Linearly interpolates a 1D row of values from `src_x` onto `dst_x`, returning `NaN` outside
/// `src_x`'s domain (when `allow_extrap == false`) or clamping tiny edge jitter `<= 1.0 m`.
fn interp_1d_linear_f64(src_x: &[f64], src_y: &[f64], x: f64, clamp_edge_m: f64) -> f64 {
    if src_x.is_empty() || src_y.len() != src_x.len() {
        return f64::NAN;
    }
    if x < src_x[0] {
        return if src_x[0] - x <= clamp_edge_m {
            src_y[0]
        } else {
            f64::NAN
        };
    }
    let last = src_x.len() - 1;
    if x > src_x[last] {
        return if x - src_x[last] <= clamp_edge_m {
            src_y[last]
        } else {
            f64::NAN
        };
    }
    match src_x.binary_search_by(|v| v.total_cmp(&x)) {
        Ok(i) => src_y[i],
        Err(hi) => {
            let lo = hi - 1;
            let dx = src_x[hi] - src_x[lo];
            if dx <= 0.0 {
                return src_y[lo];
            }
            let frac = (x - src_x[lo]) / dx;
            let y0 = src_y[lo];
            let y1 = src_y[hi];
            if !y0.is_finite() || !y1.is_finite() {
                if frac < 0.5 {
                    y0
                } else {
                    y1
                }
            } else {
                y0 + frac * (y1 - y0)
            }
        }
    }
}

/// Builds a merged `slantRange` axis across frames for coarse LUTs (geolocationGrid, dopplerCentroid, etc.).
/// If all frames have matching length and max difference `<= GEO_SR_RESAMPLE_JITTER_M`, preserves the
/// primary anchor's exact `slantRange` vector. Otherwise builds a sorted union grid.
fn build_coarse_slant_range_axis(axes: &[Vec<f64>], anchor_pos: usize) -> (Vec<f64>, bool) {
    let anchor = &axes[anchor_pos];
    let exact_same = axes.iter().all(|a| {
        a.len() == anchor.len()
            && a.iter()
                .zip(anchor.iter())
                .all(|(x, y)| (x - y).abs() <= 1e-9)
    });
    if exact_same {
        return (anchor.clone(), true);
    }
    let jitter_only = axes.iter().all(|a| {
        a.len() == anchor.len()
            && a.iter()
                .zip(anchor.iter())
                .all(|(x, y)| (x - y).abs() <= GEO_SR_RESAMPLE_JITTER_M)
    });
    if jitter_only {
        return (anchor.clone(), false);
    }
    let mut all: Vec<f64> = axes
        .iter()
        .flat_map(|a| a.iter().copied())
        .filter(|v| v.is_finite())
        .collect();
    all.sort_by(|a, b| a.total_cmp(b));
    let mut union: Vec<f64> = Vec::with_capacity(all.len());
    for v in all {
        if let Some(&last) = union.last() {
            if (v - last).abs() <= GEO_SR_RESAMPLE_JITTER_M {
                continue;
            }
        }
        union.push(v);
    }
    (union, false)
}

fn copy_1d_row_from_kind(
    src_buf: &[u8],
    dst_buf: &mut [u8],
    src_idx: usize,
    dst_idx: usize,
    cols: usize,
    kind: ScalarKind,
) {
    let row_bytes = cols * kind.elem_size();
    let s = src_idx * row_bytes;
    let d = dst_idx * row_bytes;
    dst_buf[d..d + row_bytes].copy_from_slice(&src_buf[s..s + row_bytes]);
}

/// Resamples a single 2D/3D LUT row along `slantRange` into `dst_buf` when coarse axes differ.
#[allow(clippy::too_many_arguments)]
fn write_resampled_row_from_kind(
    src_buf: &[u8],
    src_row_base: usize,
    src_sr: &[f64],
    dst_buf: &mut [u8],
    dst_row_base: usize,
    dst_sr: &[f64],
    kind: ScalarKind,
    clamp_edge_m: f64,
) {
    match kind {
        ScalarKind::F64 => {
            let row_vals: Vec<f64> = (0..src_sr.len())
                .map(|c| read_f64_elem(src_buf, src_row_base + c))
                .collect();
            for (c, &x) in dst_sr.iter().enumerate() {
                let v = interp_1d_linear_f64(src_sr, &row_vals, x, clamp_edge_m);
                write_f64_elem(dst_buf, dst_row_base + c, v);
            }
        }
        ScalarKind::F32 => {
            let row_vals: Vec<f64> = (0..src_sr.len())
                .map(|c| read_f32_elem(src_buf, src_row_base + c) as f64)
                .collect();
            for (c, &x) in dst_sr.iter().enumerate() {
                let v = interp_1d_linear_f64(src_sr, &row_vals, x, clamp_edge_m);
                write_f32_elem(dst_buf, dst_row_base + c, v as f32);
            }
        }
        ScalarKind::Complex64 => {
            let row_re: Vec<f64> = (0..src_sr.len())
                .map(|c| {
                    read_complex_elem(src_buf, src_row_base + c, kind)
                        .map(|(r, _)| r)
                        .unwrap_or(f64::NAN)
                })
                .collect();
            let row_im: Vec<f64> = (0..src_sr.len())
                .map(|c| {
                    read_complex_elem(src_buf, src_row_base + c, kind)
                        .map(|(_, i)| i)
                        .unwrap_or(f64::NAN)
                })
                .collect();
            for (c, &x) in dst_sr.iter().enumerate() {
                let re = interp_1d_linear_f64(src_sr, &row_re, x, clamp_edge_m) as f32;
                let im = interp_1d_linear_f64(src_sr, &row_im, x, clamp_edge_m) as f32;
                let off = (dst_row_base + c) * 8;
                dst_buf[off..off + 4].copy_from_slice(&re.to_le_bytes());
                dst_buf[off + 4..off + 8].copy_from_slice(&im.to_le_bytes());
            }
        }
        _ => {}
    }
}

fn validate_uniform_strict_monotonic_axis(
    vals: &[f64],
    expected_step: f64,
    rel_tol: f64,
    label: &str,
) -> Result<(), String> {
    if !expected_step.is_finite() || expected_step <= 0.0 {
        return Err(format!("{label}: invalid expected step {expected_step}"));
    }
    if vals.len() < 2 {
        return Err(format!("{label}: need >= 2 samples, got {}", vals.len()));
    }
    for (i, w) in vals.windows(2).enumerate() {
        let d = w[1] - w[0];
        if !w[0].is_finite() || !w[1].is_finite() || d <= 0.0 {
            return Err(format!(
                "{label}: non-monotonic or non-finite sample at index {i} ({} -> {})",
                w[0], w[1]
            ));
        }
        let rel_err = (d - expected_step).abs() / expected_step;
        if rel_err > rel_tol {
            return Err(format!(
                "{label}: non-uniform step at index {i}: {d:.12} vs expected {expected_step:.12} (rel_err={rel_err:.3e} > {rel_tol:.3e})"
            ));
        }
    }
    Ok(())
}

fn read_time_axis_aligned(
    group: &H5Group,
    ds_name: &str,
    ref_epoch_ns: Option<i128>,
) -> Result<AlignedTimeAxis, String> {
    let raw = read_f64_1d(group, ds_name)?;
    let units = read_dataset_units(group, ds_name).ok_or_else(|| {
        format!("NISAR_RSLC_CONCAT_INCOMPATIBLE_EPOCH: missing 'units' attribute on {ds_name}")
    })?;
    let epoch_ns = parse_seconds_since_epoch_ns(&units).ok_or_else(|| {
        format!(
            "NISAR_RSLC_CONCAT_INCOMPATIBLE_EPOCH: unparseable 'units' attribute '{units}' on {ds_name}"
        )
    })?;
    let ref_ns = ref_epoch_ns.ok_or_else(|| {
        format!("NISAR_RSLC_CONCAT_INCOMPATIBLE_EPOCH: missing reference epoch for {ds_name}")
    })?;
    let delta_ns = epoch_ns.checked_sub(ref_ns).ok_or_else(|| {
        format!("NISAR_RSLC_CONCAT_INCOMPATIBLE_EPOCH: epoch delta overflow on {ds_name}")
    })?;
    let aligned = if delta_ns == 0 {
        raw
    } else {
        let delta_s = (delta_ns as f64) * 1e-9;
        raw.into_iter().map(|t| t + delta_s).collect()
    };
    Ok((aligned, Some(units), Some(epoch_ns)))
}

fn merge_orbit_group(
    files: &[H5File],
    band: &str,
    dst_file: &H5File,
    anchor_pos: usize,
    ref_epoch_ns: i128,
    ref_epoch_units: &str,
) -> Result<(usize, Vec<String>), String> {
    let orbit_rel = format!("science/{band}/RSLC/metadata/orbit");
    let present: Vec<(usize, H5Group)> = files
        .iter()
        .enumerate()
        .filter_map(|(i, f)| f.group(&format!("/{orbit_rel}")).ok().map(|g| (i, g)))
        .collect();
    if present.is_empty() {
        return Ok((0, Vec::new()));
    }

    let mut time_sources = Vec::with_capacity(present.len());
    let mut aligned_times: Vec<Vec<f64>> = Vec::with_capacity(present.len());
    let mut src_pos_map: Vec<usize> = Vec::with_capacity(present.len());
    for (frame_pos, grp) in &present {
        let (t, _, _) = read_time_axis_aligned(grp, "time", Some(ref_epoch_ns))?;
        let start_t = *t.first().ok_or_else(|| "empty orbit/time".to_owned())?;
        let end_t = *t.last().ok_or_else(|| "empty orbit/time".to_owned())?;
        time_sources.push(FrameTimeRows {
            frame_pos: aligned_times.len(),
            is_anchor: *frame_pos == anchor_pos,
            time: t.clone(),
            start_t,
            end_t,
        });
        aligned_times.push(t);
        src_pos_map.push(*frame_pos);
    }

    let merged_idx = merge_monotonic_time_index(&time_sources, ORBIT_DEDUP_DT_S);
    if merged_idx.is_empty() {
        return Err("merged orbit/time is empty".to_owned());
    }
    let merged_time: Vec<f64> = merged_idx.iter().map(|&(_, _, t)| t).collect();

    let dst_root = dst_file
        .group(".")
        .map_err(|e| format!("root group: {e}"))?;
    let dst_grp = ensure_group_path(&dst_root, &orbit_rel)?;
    let anchor_src = present
        .iter()
        .find(|(fp, _)| *fp == anchor_pos)
        .map(|(_, g)| g)
        .unwrap_or(&present[0].1);

    let mut written = Vec::new();
    let time_src_ds = anchor_src
        .dataset("time")
        .map_err(|e| format!("orbit/time missing on anchor: {e}"))?;
    write_f64_1d_with_source(&time_src_ds, &dst_grp, "time", &merged_time)?;
    if let Ok(ds) = dst_grp.dataset("time") {
        write_str_attr(ds.id(), "units", ref_epoch_units)?;
    }
    written.push(format!("/{orbit_rel}/time"));

    // Merge position, velocity, and optional acceleration (all shape (N, 3) f64).
    for vec_name in ["position", "velocity", "acceleration"] {
        if anchor_src.dataset(vec_name).is_err() {
            continue;
        }
        let mut frame_bufs: Vec<(Vec<usize>, Vec<u8>, ScalarKind)> =
            Vec::with_capacity(present.len());
        let mut all_have = true;
        for (_, grp) in &present {
            match grp.dataset(vec_name) {
                Ok(ds) => frame_bufs.push(read_dataset_raw_bytes(&ds)?),
                Err(_) => {
                    all_have = false;
                    break;
                }
            }
        }
        if !all_have {
            continue;
        }
        let (shape0, _, kind0) = &frame_bufs[0];
        if shape0.len() != 2 {
            continue;
        }
        let cols = shape0[1];
        let mut out_buf = vec![0u8; merged_idx.len() * cols * kind0.elem_size()];
        for (dst_r, &(local_pos, src_r, _)) in merged_idx.iter().enumerate() {
            copy_1d_row_from_kind(
                &frame_bufs[local_pos].1,
                &mut out_buf,
                src_r,
                dst_r,
                cols,
                *kind0,
            );
        }
        let src_ds = anchor_src
            .dataset(vec_name)
            .map_err(|e| format!("orbit/{vec_name}: {e}"))?;
        write_dataset_raw_bytes(
            &src_ds,
            &dst_grp,
            vec_name,
            &[merged_idx.len(), cols],
            &out_buf,
            None,
        )?;
        written.push(format!("/{orbit_rel}/{vec_name}"));
    }

    // Copy remaining non-array metadata datasets (orbitType, interpMethod, etc.).
    if let Ok(members) = anchor_src.member_names() {
        for name in members {
            if matches!(
                name.as_str(),
                "time" | "position" | "velocity" | "acceleration"
            ) {
                continue;
            }
            if let Ok(ds) = anchor_src.dataset(&name) {
                if let Ok((shape, bytes, _)) = read_dataset_raw_bytes(&ds) {
                    let _ = write_dataset_raw_bytes(&ds, &dst_grp, &name, &shape, &bytes, None);
                    written.push(format!("/{orbit_rel}/{name}"));
                } else if let Ok(s) = read_scalar_string(&ds) {
                    let _ = write_scalar_string_preserving_kind(&dst_grp, &name, &s);
                    written.push(format!("/{orbit_rel}/{name}"));
                }
            }
        }
    }
    if let Ok(attrs) = anchor_src.attr_names() {
        let _ = copy_object_attributes(anchor_src.id(), dst_grp.id(), &attrs, false);
    }

    Ok((merged_time.len(), written))
}

fn merge_attitude_group(
    files: &[H5File],
    band: &str,
    dst_file: &H5File,
    anchor_pos: usize,
    ref_epoch_ns: i128,
    ref_epoch_units: &str,
) -> Result<(usize, Vec<String>), String> {
    let att_rel = format!("science/{band}/RSLC/metadata/attitude");
    let present: Vec<(usize, H5Group)> = files
        .iter()
        .enumerate()
        .filter_map(|(i, f)| f.group(&format!("/{att_rel}")).ok().map(|g| (i, g)))
        .collect();
    if present.is_empty() {
        return Ok((0, Vec::new()));
    }

    let mut time_sources = Vec::with_capacity(present.len());
    for (local_i, (frame_pos, grp)) in present.iter().enumerate() {
        let (t, _, _) = read_time_axis_aligned(grp, "time", Some(ref_epoch_ns))?;
        let start_t = *t.first().ok_or_else(|| "empty attitude/time".to_owned())?;
        let end_t = *t.last().ok_or_else(|| "empty attitude/time".to_owned())?;
        time_sources.push(FrameTimeRows {
            frame_pos: local_i,
            is_anchor: *frame_pos == anchor_pos,
            time: t,
            start_t,
            end_t,
        });
    }

    let merged_idx = merge_monotonic_time_index(&time_sources, ATTITUDE_DEDUP_DT_S);
    if merged_idx.is_empty() {
        return Err("merged attitude/time is empty".to_owned());
    }
    let merged_time: Vec<f64> = merged_idx.iter().map(|&(_, _, t)| t).collect();

    let dst_root = dst_file
        .group(".")
        .map_err(|e| format!("root group: {e}"))?;
    let dst_grp = ensure_group_path(&dst_root, &att_rel)?;
    let anchor_src = present
        .iter()
        .find(|(fp, _)| *fp == anchor_pos)
        .map(|(_, g)| g)
        .unwrap_or(&present[0].1);

    let mut written = Vec::new();
    let time_src_ds = anchor_src
        .dataset("time")
        .map_err(|e| format!("attitude/time missing on anchor: {e}"))?;
    write_f64_1d_with_source(&time_src_ds, &dst_grp, "time", &merged_time)?;
    if let Ok(ds) = dst_grp.dataset("time") {
        write_str_attr(ds.id(), "units", ref_epoch_units)?;
    }
    written.push(format!("/{att_rel}/time"));

    // Quaternions (N, 4) f64 with hemisphere sign continuity enforcement (q_i . q_{i-1} >= 0).
    if anchor_src.dataset("quaternions").is_ok() {
        let mut frame_bufs: Vec<(Vec<usize>, Vec<u8>, ScalarKind)> =
            Vec::with_capacity(present.len());
        let mut all_have = true;
        for (_, grp) in &present {
            match grp.dataset("quaternions") {
                Ok(ds) => frame_bufs.push(read_dataset_raw_bytes(&ds)?),
                Err(_) => {
                    all_have = false;
                    break;
                }
            }
        }
        if all_have {
            let (shape0, _, kind0) = &frame_bufs[0];
            if shape0.len() == 2 && shape0[1] == 4 && *kind0 == ScalarKind::F64 {
                let mut out_buf = vec![0u8; merged_idx.len() * 4 * 8];
                let mut prev_q: Option<[f64; 4]> = None;
                for (dst_r, &(local_pos, src_r, _)) in merged_idx.iter().enumerate() {
                    let src_b = &frame_bufs[local_pos].1;
                    let mut q = [
                        read_f64_elem(src_b, src_r * 4),
                        read_f64_elem(src_b, src_r * 4 + 1),
                        read_f64_elem(src_b, src_r * 4 + 2),
                        read_f64_elem(src_b, src_r * 4 + 3),
                    ];
                    if let Some(pq) = prev_q {
                        let dot = q[0] * pq[0] + q[1] * pq[1] + q[2] * pq[2] + q[3] * pq[3];
                        if dot < 0.0 {
                            q = [-q[0], -q[1], -q[2], -q[3]];
                        }
                    }
                    prev_q = Some(q);
                    for (c, &qv) in q.iter().enumerate() {
                        write_f64_elem(&mut out_buf, dst_r * 4 + c, qv);
                    }
                }
                let src_ds = anchor_src
                    .dataset("quaternions")
                    .map_err(|e| format!("attitude/quaternions: {e}"))?;
                write_dataset_raw_bytes(
                    &src_ds,
                    &dst_grp,
                    "quaternions",
                    &[merged_idx.len(), 4],
                    &out_buf,
                    None,
                )?;
                written.push(format!("/{att_rel}/quaternions"));
            }
        }
    }

    // Optional eulerAngles (N, 3) and angularVelocity (N, 3).
    for vec_name in ["eulerAngles", "angularVelocity"] {
        if anchor_src.dataset(vec_name).is_err() {
            continue;
        }
        let mut frame_bufs: Vec<(Vec<usize>, Vec<u8>, ScalarKind)> =
            Vec::with_capacity(present.len());
        let mut all_have = true;
        for (_, grp) in &present {
            match grp.dataset(vec_name) {
                Ok(ds) => frame_bufs.push(read_dataset_raw_bytes(&ds)?),
                Err(_) => {
                    all_have = false;
                    break;
                }
            }
        }
        if !all_have {
            continue;
        }
        let (shape0, _, kind0) = &frame_bufs[0];
        if shape0.len() != 2 {
            continue;
        }
        let cols = shape0[1];
        let mut out_buf = vec![0u8; merged_idx.len() * cols * kind0.elem_size()];
        for (dst_r, &(local_pos, src_r, _)) in merged_idx.iter().enumerate() {
            copy_1d_row_from_kind(
                &frame_bufs[local_pos].1,
                &mut out_buf,
                src_r,
                dst_r,
                cols,
                *kind0,
            );
        }
        let src_ds = anchor_src
            .dataset(vec_name)
            .map_err(|e| format!("attitude/{vec_name}: {e}"))?;
        write_dataset_raw_bytes(
            &src_ds,
            &dst_grp,
            vec_name,
            &[merged_idx.len(), cols],
            &out_buf,
            None,
        )?;
        written.push(format!("/{att_rel}/{vec_name}"));
    }

    if let Ok(members) = anchor_src.member_names() {
        for name in members {
            if matches!(
                name.as_str(),
                "time" | "quaternions" | "eulerAngles" | "angularVelocity"
            ) {
                continue;
            }
            if let Ok(ds) = anchor_src.dataset(&name) {
                if let Ok((shape, bytes, _)) = read_dataset_raw_bytes(&ds) {
                    let _ = write_dataset_raw_bytes(&ds, &dst_grp, &name, &shape, &bytes, None);
                    written.push(format!("/{att_rel}/{name}"));
                } else if let Ok(s) = read_scalar_string(&ds) {
                    let _ = write_scalar_string_preserving_kind(&dst_grp, &name, &s);
                    written.push(format!("/{att_rel}/{name}"));
                }
            }
        }
    }
    if let Ok(attrs) = anchor_src.attr_names() {
        let _ = copy_object_attributes(anchor_src.id(), dst_grp.id(), &attrs, false);
    }

    Ok((merged_time.len(), written))
}

/// Generic merger for a group containing `zeroDopplerTime`, optional `slantRange`, and
/// 1D `(nz,)` or 2D `(nz, nr)` LUT datasets (used for `processingInformation/parameters/*`
/// and `calibrationInformation/{geometry,frequency*/elevationAntennaPattern,noiseEquivalentBackscatter}`).
fn merge_2d_lut_group(
    files: &[H5File],
    group_rel: &str,
    dst_file: &H5File,
    anchor_pos: usize,
    ref_epoch_ns: i128,
    ref_epoch_units: &str,
    skip_members: &[&str],
) -> Result<Vec<String>, String> {
    let present: Vec<(usize, H5Group)> = files
        .iter()
        .enumerate()
        .filter_map(|(i, f)| f.group(&format!("/{group_rel}")).ok().map(|g| (i, g)))
        .collect();
    if present.is_empty() {
        return Ok(Vec::new());
    }
    let anchor_local = present
        .iter()
        .position(|(fp, _)| *fp == anchor_pos)
        .unwrap_or(0);
    let anchor_src = &present[anchor_local].1;

    if anchor_src.dataset("zeroDopplerTime").is_err() {
        // Fallback: plain recursive metadata copy from anchor.
        let src_root = present[anchor_local]
            .1
            .group("/")
            .map_err(|e| format!("src root group: {e}"))?;
        let dst_root = dst_file
            .group(".")
            .map_err(|e| format!("root group: {e}"))?;
        let mut written = Vec::new();
        let mut seen = HashSet::new();
        copy_metadata_group_recursive(
            &src_root,
            &dst_root,
            group_rel,
            "",
            &mut written,
            &mut seen,
        )?;
        return Ok(written);
    }

    let mut time_sources = Vec::with_capacity(present.len());
    for (local_i, (frame_pos, grp)) in present.iter().enumerate() {
        let (t, _, _) = read_time_axis_aligned(grp, "zeroDopplerTime", Some(ref_epoch_ns))?;
        let start_t = *t
            .first()
            .ok_or_else(|| format!("empty {group_rel}/zeroDopplerTime"))?;
        let end_t = *t
            .last()
            .ok_or_else(|| format!("empty {group_rel}/zeroDopplerTime"))?;
        time_sources.push(FrameTimeRows {
            frame_pos: local_i,
            is_anchor: *frame_pos == anchor_pos,
            time: t,
            start_t,
            end_t,
        });
    }
    let merged_idx = merge_monotonic_time_index(&time_sources, LUT_DEDUP_DT_S);
    let merged_time: Vec<f64> = merged_idx.iter().map(|&(_, _, t)| t).collect();

    let has_sr = present.iter().all(|(_, g)| g.dataset("slantRange").is_ok());
    let (sr_axes, merged_sr, exact_sr) = if has_sr {
        let mut axes = Vec::with_capacity(present.len());
        for (_, g) in &present {
            axes.push(read_f64_1d(g, "slantRange")?);
        }
        let (ms, exact) = build_coarse_slant_range_axis(&axes, anchor_local);
        (axes, Some(ms), exact)
    } else {
        (Vec::new(), None, true)
    };

    let dst_root = dst_file
        .group(".")
        .map_err(|e| format!("root group: {e}"))?;
    let dst_grp = ensure_group_path(&dst_root, group_rel)?;
    let mut written = Vec::new();

    let zt_src = anchor_src
        .dataset("zeroDopplerTime")
        .map_err(|e| format!("{group_rel}/zeroDopplerTime: {e}"))?;
    write_f64_1d_with_source(&zt_src, &dst_grp, "zeroDopplerTime", &merged_time)?;
    if let Ok(ds) = dst_grp.dataset("zeroDopplerTime") {
        write_str_attr(ds.id(), "units", ref_epoch_units)?;
    }
    written.push(format!("/{group_rel}/zeroDopplerTime"));

    if let Some(ref ms) = merged_sr {
        let sr_src = anchor_src
            .dataset("slantRange")
            .map_err(|e| format!("{group_rel}/slantRange: {e}"))?;
        write_f64_1d_with_source(&sr_src, &dst_grp, "slantRange", ms)?;
        written.push(format!("/{group_rel}/slantRange"));
    }

    if let Ok(members) = anchor_src.member_names() {
        for name in members {
            if name == "zeroDopplerTime"
                || name == "slantRange"
                || skip_members.contains(&name.as_str())
            {
                continue;
            }
            if let Ok(src_ds) = anchor_src.dataset(&name) {
                let shape = src_ds.shape();
                let anchor_nz = time_sources[anchor_local].time.len();
                if shape.len() == 2 && shape[0] == anchor_nz {
                    let Some(ref ms) = merged_sr else {
                        continue;
                    };
                    let mut frame_bufs = Vec::with_capacity(present.len());
                    let mut all_ok = true;
                    for (_, grp) in &present {
                        match grp
                            .dataset(&name)
                            .and_then(|d| read_dataset_raw_bytes(&d).map_err(hdf5::Error::Internal))
                        {
                            Ok(triple) => frame_bufs.push(triple),
                            Err(_) => {
                                all_ok = false;
                                break;
                            }
                        }
                    }
                    if !all_ok {
                        continue;
                    }
                    let kind = frame_bufs[anchor_local].2;
                    let fill_bytes = read_explicit_fill_bytes(&src_ds, kind);
                    let init = default_buffer_init_bytes(kind, fill_bytes.as_deref());
                    let cols = ms.len();
                    let mut out_buf =
                        Vec::with_capacity(merged_idx.len() * cols * kind.elem_size());
                    for _ in 0..(merged_idx.len() * cols) {
                        out_buf.extend_from_slice(&init);
                    }
                    for (dst_r, &(local_pos, src_r, _)) in merged_idx.iter().enumerate() {
                        let (ref fshape, ref fbuf, _) = frame_bufs[local_pos];
                        if exact_sr && fshape[1] == cols {
                            copy_1d_row_from_kind(fbuf, &mut out_buf, src_r, dst_r, cols, kind);
                        } else if !sr_axes.is_empty() {
                            write_resampled_row_from_kind(
                                fbuf,
                                src_r * fshape[1],
                                &sr_axes[local_pos],
                                &mut out_buf,
                                dst_r * cols,
                                ms,
                                kind,
                                GEO_SR_RESAMPLE_JITTER_M,
                            );
                        }
                    }
                    write_dataset_raw_bytes(
                        &src_ds,
                        &dst_grp,
                        &name,
                        &[merged_idx.len(), cols],
                        &out_buf,
                        fill_bytes.as_deref(),
                    )?;
                    written.push(format!("/{group_rel}/{name}"));
                } else if shape.len() == 1 && shape[0] == anchor_nz {
                    let mut frame_bufs = Vec::with_capacity(present.len());
                    let mut all_ok = true;
                    for (_, grp) in &present {
                        match grp.dataset(&name) {
                            Ok(ds) => match read_dataset_raw_bytes(&ds) {
                                Ok(triple) => frame_bufs.push(triple),
                                Err(_) => {
                                    all_ok = false;
                                    break;
                                }
                            },
                            Err(_) => {
                                all_ok = false;
                                break;
                            }
                        }
                    }
                    if !all_ok {
                        continue;
                    }
                    let kind = frame_bufs[anchor_local].2;
                    let elem = kind.elem_size();
                    let mut out_buf = vec![0u8; merged_idx.len() * elem];
                    for (dst_r, &(local_pos, src_r, _)) in merged_idx.iter().enumerate() {
                        let fbuf = &frame_bufs[local_pos].1;
                        out_buf[dst_r * elem..(dst_r + 1) * elem]
                            .copy_from_slice(&fbuf[src_r * elem..(src_r + 1) * elem]);
                    }
                    write_dataset_raw_bytes(
                        &src_ds,
                        &dst_grp,
                        &name,
                        &[merged_idx.len()],
                        &out_buf,
                        None,
                    )?;
                    written.push(format!("/{group_rel}/{name}"));
                } else if let Ok((s, bytes, _)) = read_dataset_raw_bytes(&src_ds) {
                    let _ = write_dataset_raw_bytes(&src_ds, &dst_grp, &name, &s, &bytes, None);
                    written.push(format!("/{group_rel}/{name}"));
                } else if let Ok(s) = read_scalar_string(&src_ds) {
                    let _ = write_scalar_string_preserving_kind(&dst_grp, &name, &s);
                    written.push(format!("/{group_rel}/{name}"));
                }
            }
        }
    }
    if let Ok(attrs) = anchor_src.attr_names() {
        let _ = copy_object_attributes(anchor_src.id(), dst_grp.id(), &attrs, false);
    }
    Ok(written)
}

fn merge_geolocation_grid(
    files: &[H5File],
    band: &str,
    dst_file: &H5File,
    anchor_pos: usize,
    ref_epoch_ns: i128,
    ref_epoch_units: &str,
) -> Result<GeolocationMergeOutput, String> {
    let geo_rel = format!("science/{band}/RSLC/metadata/geolocationGrid");
    let present: Vec<(usize, H5Group)> = files
        .iter()
        .enumerate()
        .filter_map(|(i, f)| f.group(&format!("/{geo_rel}")).ok().map(|g| (i, g)))
        .collect();
    if present.is_empty() {
        return Ok((None, None, Vec::new()));
    }
    let anchor_local = present
        .iter()
        .position(|(fp, _)| *fp == anchor_pos)
        .unwrap_or(0);
    let anchor_src = &present[anchor_local].1;

    let heights = read_f64_1d(anchor_src, "heightAboveEllipsoid")?;
    let nh = heights.len();

    let mut time_sources = Vec::with_capacity(present.len());
    let mut sr_axes = Vec::with_capacity(present.len());
    for (local_i, (frame_pos, grp)) in present.iter().enumerate() {
        let (t, _, _) = read_time_axis_aligned(grp, "zeroDopplerTime", Some(ref_epoch_ns))?;
        let start_t = *t
            .first()
            .ok_or_else(|| "empty geolocationGrid/zeroDopplerTime".to_owned())?;
        let end_t = *t
            .last()
            .ok_or_else(|| "empty geolocationGrid/zeroDopplerTime".to_owned())?;
        time_sources.push(FrameTimeRows {
            frame_pos: local_i,
            is_anchor: *frame_pos == anchor_pos,
            time: t,
            start_t,
            end_t,
        });
        sr_axes.push(read_f64_1d(grp, "slantRange")?);
    }

    let mut merged_idx = merge_seam_cut_time_index(&time_sources, 1e-6);
    if merged_idx.is_empty() {
        return Err("merged geolocationGrid/zeroDopplerTime is empty".to_owned());
    }
    // Identify contained (non-active) geolocation frames that may contribute wider slant-range
    // wings inside the active frames' azimuth span.
    let active_local_set: HashSet<usize> = merged_idx.iter().map(|&(lp, _, _)| lp).collect();
    let contained_local_indices: Vec<usize> = (0..present.len())
        .filter(|i| !active_local_set.contains(i))
        .collect();
    let active_local_indices: Vec<usize> = (0..present.len())
        .filter(|i| active_local_set.contains(i))
        .collect();

    // If a contained frame extends strictly wider in slant-range than the active envelope, retain
    // its geolocation timestamps between covering samples so wing coordinates are populated instead
    // of being left NaN at the covering frame's coarser timestamps.
    if !contained_local_indices.is_empty() && !active_local_indices.is_empty() {
        let active_sr_min = active_local_indices
            .iter()
            .filter_map(|&i| sr_axes[i].first().copied())
            .fold(f64::INFINITY, f64::min);
        let active_sr_max = active_local_indices
            .iter()
            .filter_map(|&i| sr_axes[i].last().copied())
            .fold(f64::NEG_INFINITY, f64::max);
        let active_t_min = merged_idx.first().map(|e| e.2).unwrap_or(f64::INFINITY);
        let active_t_max = merged_idx.last().map(|e| e.2).unwrap_or(f64::NEG_INFINITY);
        let mut extra_rows: Vec<(usize, usize, f64)> = Vec::new();
        for &cont_pos in &contained_local_indices {
            let c_sr_min = sr_axes[cont_pos].first().copied().unwrap_or(f64::INFINITY);
            let c_sr_max = sr_axes[cont_pos]
                .last()
                .copied()
                .unwrap_or(f64::NEG_INFINITY);
            let wider_wing = c_sr_min < active_sr_min - GEO_SR_RESAMPLE_JITTER_M
                || c_sr_max > active_sr_max + GEO_SR_RESAMPLE_JITTER_M;
            if !wider_wing {
                continue;
            }
            for (row_idx, &t) in time_sources[cont_pos].time.iter().enumerate() {
                if t.is_finite() && t >= active_t_min - 1e-6 && t <= active_t_max + 1e-6 {
                    extra_rows.push((cont_pos, row_idx, t));
                }
            }
        }
        if !extra_rows.is_empty() {
            let mut combined = merged_idx;
            combined.extend(extra_rows);
            combined.sort_by(|a, b| {
                a.2.total_cmp(&b.2)
                    .then_with(|| {
                        (!active_local_set.contains(&a.0)).cmp(&(!active_local_set.contains(&b.0)))
                    })
                    .then_with(|| a.0.cmp(&b.0))
                    .then_with(|| a.1.cmp(&b.1))
            });
            let mut deduped: Vec<(usize, usize, f64)> = Vec::with_capacity(combined.len());
            for entry in combined {
                if let Some(last) = deduped.last_mut() {
                    if entry.2 <= last.2 + 1e-6 {
                        if !active_local_set.contains(&last.0)
                            && active_local_set.contains(&entry.0)
                        {
                            *last = entry;
                        }
                        continue;
                    }
                }
                deduped.push(entry);
            }
            merged_idx = deduped;
        }
    }

    let merged_time: Vec<f64> = merged_idx.iter().map(|&(_, _, t)| t).collect();
    let ny = merged_time.len();
    let (merged_sr, exact_sr) = build_coarse_slant_range_axis(&sr_axes, anchor_local);
    let nx = merged_sr.len();

    let dst_root = dst_file
        .group(".")
        .map_err(|e| format!("root group: {e}"))?;
    let dst_grp = ensure_group_path(&dst_root, &geo_rel)?;
    let mut written = Vec::new();

    // Write dimension-scale axes first and keep their IDs to attach DIMENSION_LIST.
    let h_src = anchor_src
        .dataset("heightAboveEllipsoid")
        .map_err(|e| format!("geo height: {e}"))?;
    write_f64_1d_with_source(&h_src, &dst_grp, "heightAboveEllipsoid", &heights)?;
    let zt_src = anchor_src
        .dataset("zeroDopplerTime")
        .map_err(|e| format!("geo zt: {e}"))?;
    write_f64_1d_with_source(&zt_src, &dst_grp, "zeroDopplerTime", &merged_time)?;
    if let Ok(ds) = dst_grp.dataset("zeroDopplerTime") {
        write_str_attr(ds.id(), "units", ref_epoch_units)?;
    }
    let sr_src = anchor_src
        .dataset("slantRange")
        .map_err(|e| format!("geo sr: {e}"))?;
    write_f64_1d_with_source(&sr_src, &dst_grp, "slantRange", &merged_sr)?;

    let h_ds = dst_grp
        .dataset("heightAboveEllipsoid")
        .map_err(|e| format!("geo h reopen: {e}"))?;
    let zt_ds = dst_grp
        .dataset("zeroDopplerTime")
        .map_err(|e| format!("geo zt reopen: {e}"))?;
    let sr_ds = dst_grp
        .dataset("slantRange")
        .map_err(|e| format!("geo sr reopen: {e}"))?;
    let _ = set_dataset_as_dim_scale(&h_ds, "heightAboveEllipsoid");
    let _ = set_dataset_as_dim_scale(&zt_ds, "zeroDopplerTime");
    let _ = set_dataset_as_dim_scale(&sr_ds, "slantRange");
    written.push(format!("/{geo_rel}/heightAboveEllipsoid"));
    written.push(format!("/{geo_rel}/zeroDopplerTime"));
    written.push(format!("/{geo_rel}/slantRange"));

    // Preserve epsg scalar.
    if let Ok(epsg_src) = anchor_src.dataset("epsg") {
        if let Ok((s, b, _)) = read_dataset_raw_bytes(&epsg_src) {
            write_dataset_raw_bytes(&epsg_src, &dst_grp, "epsg", &s, &b, None)?;
            written.push(format!("/{geo_rel}/epsg"));
        }
    }

    let mut cx_out: Option<Vec<u8>> = None;
    let mut cy_out: Option<Vec<u8>> = None;

    if let Ok(members) = anchor_src.member_names() {
        for name in members {
            if matches!(
                name.as_str(),
                "heightAboveEllipsoid" | "zeroDopplerTime" | "slantRange" | "epsg"
            ) {
                continue;
            }
            let Ok(src_ds) = anchor_src.dataset(&name) else {
                continue;
            };
            let shape = src_ds.shape();
            let is_primary_coord = matches!(name.as_str(), "coordinateX" | "coordinateY");
            if shape.len() != 3 || shape[0] != nh {
                if is_primary_coord {
                    return Err(format!(
                        "INCOMPATIBLE_SCHEMA: geolocationGrid/{name} anchor shape {shape:?} incompatible with height dim {nh}"
                    ));
                }
                continue;
            }
            let mut frame_bufs = Vec::with_capacity(present.len());
            let mut missing_frame: Option<usize> = None;
            for (local_i, (frame_pos, grp)) in present.iter().enumerate() {
                let ds = match grp.dataset(&name) {
                    Ok(d) => d,
                    Err(_) => {
                        missing_frame = Some(*frame_pos);
                        if is_primary_coord {
                            return Err(format!(
                                "INCOMPATIBLE_SCHEMA: geolocationGrid/{name} missing in frame {frame_pos}"
                            ));
                        }
                        break;
                    }
                };
                // Validate dtype before raw byte reading so unsupported non-F32/F64 dtypes
                // (e.g. Int32/UInt16/String) fail closed as IncompatibleSchema instead of
                // being silently skipped.
                let ds_kind = classify_dataset_scalar_kind(&ds);
                if !matches!(ds_kind, Some(ScalarKind::F64 | ScalarKind::F32)) {
                    return Err(format!(
                        "INCOMPATIBLE_SCHEMA: geolocationGrid/{name} frame {frame_pos} has unsupported dtype {ds_kind:?}"
                    ));
                }
                let expected_ny = time_sources[local_i].time.len();
                let expected_nx = sr_axes[local_i].len();
                let ds_shape = ds.shape();
                if ds_shape.len() != 3
                    || ds_shape[0] != nh
                    || ds_shape[1] != expected_ny
                    || ds_shape[2] != expected_nx
                {
                    return Err(format!(
                        "INCOMPATIBLE_SCHEMA: geolocationGrid/{name} frame {frame_pos} shape {ds_shape:?} incompatible with expected ({nh}, {expected_ny}, {expected_nx})"
                    ));
                }
                let triple = read_dataset_raw_bytes(&ds)
                    .map_err(|e| format!("geolocationGrid/{name} frame {frame_pos}: {e}"))?;
                frame_bufs.push(triple);
            }
            if missing_frame.is_some() {
                continue;
            }
            let kind = frame_bufs[anchor_local].2;
            if !matches!(kind, ScalarKind::F64 | ScalarKind::F32) {
                return Err(format!(
                    "INCOMPATIBLE_SCHEMA: geolocationGrid/{name} has unsupported dtype {kind:?}"
                ));
            }
            for (local_i, (cshape, cbuf, ckind)) in frame_bufs.iter().enumerate() {
                let frame_pos = present[local_i].0;
                let expected_ny = time_sources[local_i].time.len();
                let expected_nx = sr_axes[local_i].len();
                if cshape.len() != 3 {
                    return Err(format!(
                        "INCOMPATIBLE_SCHEMA: geolocationGrid/{name} frame {frame_pos} rank {} != 3",
                        cshape.len()
                    ));
                }
                if cshape[0] != nh || cshape[1] != expected_ny || cshape[2] != expected_nx {
                    return Err(format!(
                        "INCOMPATIBLE_SCHEMA: geolocationGrid/{name} frame {frame_pos} shape {cshape:?} incompatible with expected ({nh}, {expected_ny}, {expected_nx})"
                    ));
                }
                if *ckind != kind {
                    return Err(format!(
                        "INCOMPATIBLE_SCHEMA: geolocationGrid/{name} frame {frame_pos} dtype mismatch: expected {kind:?}, got {ckind:?}"
                    ));
                }
                let expected_bytes = cshape[0]
                    .checked_mul(cshape[1])
                    .and_then(|v| v.checked_mul(cshape[2]))
                    .and_then(|v| v.checked_mul(ckind.elem_size()))
                    .ok_or_else(|| {
                        format!(
                            "INCOMPATIBLE_SCHEMA: geolocationGrid/{name} frame {frame_pos} byte size overflow"
                        )
                    })?;
                if cbuf.len() < expected_bytes {
                    return Err(format!(
                        "INCOMPATIBLE_SCHEMA: geolocationGrid/{name} frame {frame_pos} buffer truncated ({} < {expected_bytes})",
                        cbuf.len()
                    ));
                }
            }
            let fill_bytes = read_explicit_fill_bytes(&src_ds, kind);
            let init = default_buffer_init_bytes(kind, fill_bytes.as_deref());
            let total_elems = nh
                .checked_mul(ny)
                .and_then(|v| v.checked_mul(nx))
                .ok_or_else(|| "geolocationGrid 3D overflow".to_owned())?;
            let mut out_buf = Vec::with_capacity(total_elems * kind.elem_size());
            for _ in 0..total_elems {
                out_buf.extend_from_slice(&init);
            }
            for h in 0..nh {
                for (dst_r, &(local_pos, src_r, row_t)) in merged_idx.iter().enumerate() {
                    let dst_base = (h * ny + dst_r) * nx;
                    if active_local_set.contains(&local_pos) {
                        let (ref fshape, ref fbuf, _) = frame_bufs[local_pos];
                        let src_ny = fshape[1];
                        let src_nx = fshape[2];
                        let src_base = (h * src_ny + src_r) * src_nx;
                        if exact_sr && src_nx == nx {
                            let rb = nx * kind.elem_size();
                            out_buf[dst_base * kind.elem_size()..dst_base * kind.elem_size() + rb]
                                .copy_from_slice(
                                    &fbuf[src_base * kind.elem_size()
                                        ..src_base * kind.elem_size() + rb],
                                );
                        } else {
                            write_resampled_row_from_kind(
                                fbuf,
                                src_base,
                                &sr_axes[local_pos],
                                &mut out_buf,
                                dst_base,
                                &merged_sr,
                                kind,
                                GEO_SR_RESAMPLE_JITTER_M,
                            );
                        }
                    } else {
                        // Retained contained-wing timestamp: linearly interpolate covering active
                        // frame(s) along time so interior columns stay smooth and finite.
                        let bracketing = active_local_indices.iter().copied().find(|&ap| {
                            let a_src = &time_sources[ap];
                            a_src.start_t - 1e-6 <= row_t && row_t <= a_src.end_t + 1e-6
                        });
                        let pair_interp: Option<(usize, usize, usize, usize, f64)> =
                            if let Some(ap) = bracketing {
                                let a_times = &time_sources[ap].time;
                                let (tr0, tr1, frac) =
                                    match a_times.binary_search_by(|v| v.total_cmp(&row_t)) {
                                        Ok(i) => (i, i, 0.0),
                                        Err(0) => (0, 0, 0.0),
                                        Err(hi) if hi >= a_times.len() => {
                                            let last = a_times.len() - 1;
                                            (last, last, 0.0)
                                        }
                                        Err(hi) => {
                                            let lo = hi - 1;
                                            let dt = a_times[hi] - a_times[lo];
                                            let f = if dt > 0.0 {
                                                ((row_t - a_times[lo]) / dt).clamp(0.0, 1.0)
                                            } else {
                                                0.0
                                            };
                                            (lo, hi, f)
                                        }
                                    };
                                Some((ap, tr0, ap, tr1, frac))
                            } else {
                                let prev = active_local_indices
                                    .iter()
                                    .copied()
                                    .filter(|&ap| time_sources[ap].end_t <= row_t)
                                    .max_by(|&a, &b| {
                                        time_sources[a].end_t.total_cmp(&time_sources[b].end_t)
                                    });
                                let next = active_local_indices
                                    .iter()
                                    .copied()
                                    .filter(|&ap| time_sources[ap].start_t >= row_t)
                                    .min_by(|&a, &b| {
                                        time_sources[a].start_t.total_cmp(&time_sources[b].start_t)
                                    });
                                match (prev, next) {
                                    (Some(p), Some(n)) => {
                                        let t0 = time_sources[p].end_t;
                                        let t1 = time_sources[n].start_t;
                                        let dt = t1 - t0;
                                        let f = if dt > 0.0 {
                                            ((row_t - t0) / dt).clamp(0.0, 1.0)
                                        } else {
                                            0.0
                                        };
                                        Some((p, time_sources[p].time.len() - 1, n, 0, f))
                                    }
                                    (Some(p), None) => {
                                        let last = time_sources[p].time.len() - 1;
                                        Some((p, last, p, last, 0.0))
                                    }
                                    (None, Some(n)) => Some((n, 0, n, 0, 0.0)),
                                    (None, None) => None,
                                }
                            };
                        if let Some((ap0, r0, ap1, r1, frac)) = pair_interp {
                            let (ref sh0, ref buf0, _) = frame_bufs[ap0];
                            let (ref sh1, ref buf1, _) = frame_bufs[ap1];
                            let base0 = (h * sh0[1] + r0) * sh0[2];
                            let base1 = (h * sh1[1] + r1) * sh1[2];
                            let sr0 = &sr_axes[ap0];
                            let sr1 = &sr_axes[ap1];
                            match kind {
                                ScalarKind::F64 => {
                                    let y0: Vec<f64> = (0..sh0[2])
                                        .map(|cc| read_f64_elem(buf0, base0 + cc))
                                        .collect();
                                    let y1: Vec<f64> = (0..sh1[2])
                                        .map(|cc| read_f64_elem(buf1, base1 + cc))
                                        .collect();
                                    for (c, &x) in merged_sr.iter().enumerate() {
                                        let v0 = interp_1d_linear_f64(
                                            sr0,
                                            &y0,
                                            x,
                                            GEO_SR_RESAMPLE_JITTER_M,
                                        );
                                        let v1 = interp_1d_linear_f64(
                                            sr1,
                                            &y1,
                                            x,
                                            GEO_SR_RESAMPLE_JITTER_M,
                                        );
                                        let val = if v0.is_finite() && v1.is_finite() {
                                            v0 + frac * (v1 - v0)
                                        } else if v0.is_finite() {
                                            v0
                                        } else {
                                            v1
                                        };
                                        if val.is_finite() {
                                            write_f64_elem(&mut out_buf, dst_base + c, val);
                                        }
                                    }
                                }
                                ScalarKind::F32 => {
                                    let y0: Vec<f64> = (0..sh0[2])
                                        .map(|cc| read_f32_elem(buf0, base0 + cc) as f64)
                                        .collect();
                                    let y1: Vec<f64> = (0..sh1[2])
                                        .map(|cc| read_f32_elem(buf1, base1 + cc) as f64)
                                        .collect();
                                    for (c, &x) in merged_sr.iter().enumerate() {
                                        let v0 = interp_1d_linear_f64(
                                            sr0,
                                            &y0,
                                            x,
                                            GEO_SR_RESAMPLE_JITTER_M,
                                        );
                                        let v1 = interp_1d_linear_f64(
                                            sr1,
                                            &y1,
                                            x,
                                            GEO_SR_RESAMPLE_JITTER_M,
                                        );
                                        let val = if v0.is_finite() && v1.is_finite() {
                                            v0 + frac * (v1 - v0)
                                        } else if v0.is_finite() {
                                            v0
                                        } else {
                                            v1
                                        };
                                        if val.is_finite() {
                                            write_f32_elem(&mut out_buf, dst_base + c, val as f32);
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    // Fill any non-finite uncovered slant-range wings from contained frames whose
                    // zeroDopplerTime span covers this row's timestamp.
                    if !contained_local_indices.is_empty() {
                        let row_t = merged_time[dst_r];
                        for &cont_pos in &contained_local_indices {
                            let c_src = &time_sources[cont_pos];
                            if row_t + 1e-6 < c_src.start_t || row_t - 1e-6 > c_src.end_t {
                                continue;
                            }
                            let c_times = &c_src.time;
                            let (tr0, tr1, tfrac) =
                                match c_times.binary_search_by(|v| v.total_cmp(&row_t)) {
                                    Ok(i) => (i, i, 0.0),
                                    Err(0) => (0, 0, 0.0),
                                    Err(hi) if hi >= c_times.len() => {
                                        let last = c_times.len() - 1;
                                        (last, last, 0.0)
                                    }
                                    Err(hi) => {
                                        let lo = hi - 1;
                                        let dt = c_times[hi] - c_times[lo];
                                        let frac = if dt > 0.0 {
                                            ((row_t - c_times[lo]) / dt).clamp(0.0, 1.0)
                                        } else {
                                            0.0
                                        };
                                        (lo, hi, frac)
                                    }
                                };
                            let (ref cshape, ref cbuf, ckind) = frame_bufs[cont_pos];
                            if cshape.len() != 3 || cshape[0] != nh || ckind != kind {
                                continue;
                            }
                            let c_ny = cshape[1];
                            let c_nx = cshape[2];
                            let c_sr = &sr_axes[cont_pos];
                            if c_ny == 0
                                || tr0 >= c_ny
                                || tr1 >= c_ny
                                || c_sr.is_empty()
                                || c_nx != c_sr.len()
                            {
                                continue;
                            }
                            let c_base0 = (h * c_ny + tr0) * c_nx;
                            let c_base1 = (h * c_ny + tr1) * c_nx;
                            match kind {
                                ScalarKind::F64 => {
                                    let mut y0 = Vec::with_capacity(c_nx);
                                    let mut y1 = Vec::with_capacity(c_nx);
                                    for cc in 0..c_nx {
                                        y0.push(read_f64_elem(cbuf, c_base0 + cc));
                                        y1.push(read_f64_elem(cbuf, c_base1 + cc));
                                    }
                                    for (c, &x) in merged_sr.iter().enumerate() {
                                        if read_f64_elem(&out_buf, dst_base + c).is_finite() {
                                            continue;
                                        }
                                        let v0 = interp_1d_linear_f64(
                                            c_sr,
                                            &y0,
                                            x,
                                            GEO_SR_RESAMPLE_JITTER_M,
                                        );
                                        let v1 = interp_1d_linear_f64(
                                            c_sr,
                                            &y1,
                                            x,
                                            GEO_SR_RESAMPLE_JITTER_M,
                                        );
                                        let val = if v0.is_finite() && v1.is_finite() {
                                            v0 + tfrac * (v1 - v0)
                                        } else if v0.is_finite() {
                                            v0
                                        } else {
                                            v1
                                        };
                                        if val.is_finite() {
                                            write_f64_elem(&mut out_buf, dst_base + c, val);
                                        }
                                    }
                                }
                                ScalarKind::F32 => {
                                    let mut y0 = Vec::with_capacity(c_nx);
                                    let mut y1 = Vec::with_capacity(c_nx);
                                    for cc in 0..c_nx {
                                        y0.push(read_f32_elem(cbuf, c_base0 + cc) as f64);
                                        y1.push(read_f32_elem(cbuf, c_base1 + cc) as f64);
                                    }
                                    for (c, &x) in merged_sr.iter().enumerate() {
                                        if read_f32_elem(&out_buf, dst_base + c).is_finite() {
                                            continue;
                                        }
                                        let v0 = interp_1d_linear_f64(
                                            c_sr,
                                            &y0,
                                            x,
                                            GEO_SR_RESAMPLE_JITTER_M,
                                        );
                                        let v1 = interp_1d_linear_f64(
                                            c_sr,
                                            &y1,
                                            x,
                                            GEO_SR_RESAMPLE_JITTER_M,
                                        );
                                        let val = if v0.is_finite() && v1.is_finite() {
                                            v0 + tfrac * (v1 - v0)
                                        } else if v0.is_finite() {
                                            v0
                                        } else {
                                            v1
                                        };
                                        if val.is_finite() {
                                            write_f32_elem(&mut out_buf, dst_base + c, val as f32);
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                }
            }
            write_dataset_raw_bytes(
                &src_ds,
                &dst_grp,
                &name,
                &[nh, ny, nx],
                &out_buf,
                fill_bytes.as_deref(),
            )?;
            if let Ok(dst_ds) = dst_grp.dataset(&name) {
                let _ = attach_dim_scale(
                    dst_file,
                    &dst_ds,
                    &format!("/{geo_rel}/heightAboveEllipsoid"),
                    0,
                );
                let _ =
                    attach_dim_scale(dst_file, &dst_ds, &format!("/{geo_rel}/zeroDopplerTime"), 1);
                let _ = attach_dim_scale(dst_file, &dst_ds, &format!("/{geo_rel}/slantRange"), 2);
            }
            if name == "coordinateX" && kind == ScalarKind::F64 {
                cx_out = Some(out_buf);
            } else if name == "coordinateY" && kind == ScalarKind::F64 {
                cy_out = Some(out_buf);
            }
            written.push(format!("/{geo_rel}/{name}"));
        }
    }

    if let Ok(attrs) = anchor_src.attr_names() {
        let _ = copy_object_attributes(anchor_src.id(), dst_grp.id(), &attrs, false);
    }

    let poly_wkt = match (cx_out.as_deref(), cy_out.as_deref()) {
        (Some(cx), Some(cy)) => build_wkt_from_geolocation_grid(&heights, cx, cy, ny, nx),
        _ => None,
    };

    Ok((Some([nh, ny, nx]), poly_wkt, written))
}

// ============================================================================
// Collision-safe canonical output path resolution
// ============================================================================

fn existing_file_matches_identity(path: &Path, expected_identity: &str) -> bool {
    let Ok(f) = H5File::open(path) else {
        return false;
    };
    for band in ["LSAR", "SSAR"] {
        if let Some(id) = read_ident_string(&f, band, "eostage_concat_identity") {
            if id == expected_identity {
                return true;
            }
        }
    }
    false
}

fn candidate_concat_paths(
    output_dir: &Path,
    canonical_stem: &str,
    explicit_filename: Option<&str>,
    identity: &str,
) -> Result<Vec<(PathBuf, String, bool)>, NisarRslcConcatError> {
    let (base_stem, base_name) = if let Some(name) = explicit_filename {
        validate_safe_filename(name).map_err(NisarRslcConcatError::UnsafePath)?;
        let stem = name
            .strip_suffix(".h5")
            .or_else(|| name.strip_suffix(".H5"))
            .unwrap_or(name);
        (stem.to_owned(), name.to_owned())
    } else {
        (canonical_stem.to_owned(), format!("{canonical_stem}.h5"))
    };
    let mut out = vec![(output_dir.join(&base_name), base_name, false)];
    for len in [8usize, 12, 16, 24] {
        let short = &identity[..len.min(identity.len())];
        let alt_name = collision_safe_nisar_filename(&base_stem, short);
        out.push((output_dir.join(&alt_name), alt_name, true));
    }
    let nonce = unique_nonce_hex("concat", CONCAT_TEMP_SEQ.fetch_add(1, Ordering::Relaxed));
    let alt_name = collision_safe_nisar_filename(&base_stem, &nonce[..8]);
    out.push((output_dir.join(&alt_name), alt_name, true));
    Ok(out)
}

type FreqIdentitySummary = (f64, f64, f64, usize, Vec<String>, Vec<String>);

const PAYLOAD_SHA256_ATTR: &str = "eostage_concat_payload_sha256";
const PAYLOAD_SHA256_DOMAIN: &[u8] = b"eostage-nisar-rslc-payload-v1\0";

struct ConcatOutputExpectations {
    band: String,
    expected_az: usize,
    require_list_of_frequencies: bool,
    require_orbit: bool,
    expected_orbit_epochs: Option<usize>,
    require_attitude: bool,
    expected_attitude_epochs: Option<usize>,
    require_geolocation: bool,
    expected_geo_shape: Option<[usize; 3]>,
    require_processing_information: bool,
    require_calibration_information: bool,
    expected_payload_sha256: Option<String>,
}

struct VerifiedConcatSummary {
    orbit_epochs: usize,
    attitude_epochs: usize,
    geo_shape: Option<[usize; 3]>,
}

fn hash_dataset_if_present(
    file: &H5File,
    path: &str,
    hasher: &mut Sha256,
) -> Result<(), NisarRslcConcatError> {
    let Ok(ds) = file.dataset(path) else {
        hasher.update(b"absent:");
        hasher.update(path.as_bytes());
        hasher.update(b"\0");
        return Ok(());
    };
    let (sh, bytes, kind) = read_dataset_raw_bytes(&ds).map_err(|e| {
        NisarRslcConcatError::VerificationFailed(format!("hash read {path} failed: {e}"))
    })?;
    hasher.update(b"present:");
    hasher.update(path.as_bytes());
    hasher.update(b"\0");
    hasher.update([kind as u8]);
    hasher.update((sh.len() as u64).to_le_bytes());
    for d in sh {
        hasher.update((d as u64).to_le_bytes());
    }
    hasher.update((bytes.len() as u64).to_le_bytes());
    hasher.update(&bytes);
    Ok(())
}

fn collect_group_dataset_paths(
    group: &H5Group,
    prefix: &str,
    out: &mut Vec<String>,
) -> Result<(), NisarRslcConcatError> {
    let mut names = group.member_names().map_err(|e| {
        NisarRslcConcatError::VerificationFailed(format!("list members of {prefix}: {e}"))
    })?;
    names.sort();
    for name in names {
        let full = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        if let Ok(sub) = group.group(&name) {
            collect_group_dataset_paths(&sub, &full, out)?;
        } else if group.dataset(&name).is_ok() {
            out.push(full);
        } else {
            return Err(NisarRslcConcatError::VerificationFailed(format!(
                "metadata member {full} cannot be opened as a group or dataset"
            )));
        }
    }
    Ok(())
}

unsafe fn h5_type_is_fixed_non_vlen(tid: hdf5_sys::h5i::hid_t) -> Result<bool, String> {
    use hdf5_sys::h5t::{
        H5T_class_t, H5Tclose, H5Tget_class, H5Tget_member_type, H5Tget_nmembers, H5Tget_super,
        H5Tis_variable_str,
    };
    let cls = H5Tget_class(tid);
    match cls {
        H5T_class_t::H5T_INTEGER
        | H5T_class_t::H5T_FLOAT
        | H5T_class_t::H5T_BITFIELD
        | H5T_class_t::H5T_OPAQUE
        | H5T_class_t::H5T_TIME => Ok(true),
        H5T_class_t::H5T_STRING => {
            let is_var = H5Tis_variable_str(tid);
            if is_var < 0 {
                return Err("H5Tis_variable_str failed".to_owned());
            }
            Ok(is_var == 0)
        }
        H5T_class_t::H5T_ENUM | H5T_class_t::H5T_ARRAY => {
            let super_tid = H5Tget_super(tid);
            if super_tid < 0 {
                return Err("H5Tget_super failed".to_owned());
            }
            let res = h5_type_is_fixed_non_vlen(super_tid);
            H5Tclose(super_tid);
            res
        }
        H5T_class_t::H5T_COMPOUND => {
            let n = H5Tget_nmembers(tid);
            if n < 0 {
                return Err("H5Tget_nmembers failed".to_owned());
            }
            let n_u32 =
                u32::try_from(n).map_err(|_| "compound member count overflow".to_owned())?;
            for i in 0..n_u32 {
                let mtid = H5Tget_member_type(tid, i);
                if mtid < 0 {
                    return Err(format!("H5Tget_member_type({i}) failed"));
                }
                let ok = h5_type_is_fixed_non_vlen(mtid);
                H5Tclose(mtid);
                if !ok? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        _ => Ok(false),
    }
}

fn dataset_is_vlen_string(ds: &hdf5::Dataset, path: &str) -> Result<bool, NisarRslcConcatError> {
    let _h5_lock = hdf5_sys::LOCK.lock();
    unsafe {
        let tid = H5Dget_type(ds.id());
        if tid < 0 {
            return Err(NisarRslcConcatError::VerificationFailed(format!(
                "H5Dget_type failed on metadata dataset {path}"
            )));
        }
        let cls = hdf5_sys::h5t::H5Tget_class(tid);
        let res = if cls == hdf5_sys::h5t::H5T_class_t::H5T_STRING {
            let is_var = hdf5_sys::h5t::H5Tis_variable_str(tid);
            if is_var < 0 {
                Err(NisarRslcConcatError::VerificationFailed(format!(
                    "H5Tis_variable_str failed on metadata dataset {path}"
                )))
            } else {
                Ok(is_var > 0)
            }
        } else {
            Ok(false)
        };
        H5Tclose(tid);
        res
    }
}

fn read_fixed_metadata_raw_bytes(
    ds: &hdf5::Dataset,
    path: &str,
) -> Result<(i32, usize, Vec<usize>, Vec<u8>), NisarRslcConcatError> {
    let sh = ds.shape();
    let npoints = sh
        .iter()
        .try_fold(1usize, |acc, &d| acc.checked_mul(d))
        .ok_or_else(|| {
            NisarRslcConcatError::VerificationFailed(format!(
                "metadata dataset {path} shape overflow: {sh:?}"
            ))
        })?;
    let _h5_lock = hdf5_sys::LOCK.lock();
    unsafe {
        let tid = H5Dget_type(ds.id());
        if tid < 0 {
            return Err(NisarRslcConcatError::VerificationFailed(format!(
                "H5Dget_type failed on metadata dataset {path}"
            )));
        }
        let cls = hdf5_sys::h5t::H5Tget_class(tid);
        let is_fixed = match h5_type_is_fixed_non_vlen(tid) {
            Ok(v) => v,
            Err(err) => {
                H5Tclose(tid);
                return Err(NisarRslcConcatError::VerificationFailed(format!(
                    "type check failed on metadata dataset {path}: {err}"
                )));
            }
        };
        if !is_fixed {
            H5Tclose(tid);
            return Err(NisarRslcConcatError::VerificationFailed(format!(
                "unsupported variable-length or non-fixed metadata dataset {path} (class={cls:?})"
            )));
        }
        let elem_size = hdf5_sys::h5t::H5Tget_size(tid);
        if elem_size == 0 {
            H5Tclose(tid);
            return Err(NisarRslcConcatError::VerificationFailed(format!(
                "metadata dataset {path} has zero element size"
            )));
        }
        let Some(byte_len) = npoints.checked_mul(elem_size) else {
            H5Tclose(tid);
            return Err(NisarRslcConcatError::VerificationFailed(format!(
                "metadata dataset {path} byte size overflow ({npoints} * {elem_size})"
            )));
        };
        let mut buf = vec![0u8; byte_len];
        if byte_len > 0 {
            let rc = H5Dread(
                ds.id(),
                tid,
                hdf5_sys::h5s::H5S_ALL,
                hdf5_sys::h5s::H5S_ALL,
                hdf5_sys::h5p::H5P_DEFAULT,
                buf.as_mut_ptr().cast(),
            );
            H5Tclose(tid);
            if rc < 0 {
                return Err(NisarRslcConcatError::VerificationFailed(format!(
                    "H5Dread failed on fixed-size metadata dataset {path}"
                )));
            }
        } else {
            H5Tclose(tid);
        }
        Ok((cls as i32, elem_size, sh, buf))
    }
}

fn hash_metadata_dataset(
    file: &H5File,
    path: &str,
    hasher: &mut Sha256,
) -> Result<(), NisarRslcConcatError> {
    let ds = file.dataset(path).map_err(|e| {
        NisarRslcConcatError::VerificationFailed(format!("open metadata dataset {path}: {e}"))
    })?;
    hasher.update(b"meta:");
    hasher.update(path.as_bytes());
    hasher.update(b"\0");
    if let Some(_kind) = classify_dataset_scalar_kind(&ds) {
        let (sh, bytes, kind) = read_dataset_raw_bytes(&ds).map_err(|e| {
            NisarRslcConcatError::VerificationFailed(format!("hash read {path} failed: {e}"))
        })?;
        hasher.update(b"num:");
        hasher.update([kind as u8]);
        hasher.update((sh.len() as u64).to_le_bytes());
        for d in sh {
            hasher.update((d as u64).to_le_bytes());
        }
        hasher.update((bytes.len() as u64).to_le_bytes());
        hasher.update(&bytes);
    } else if dataset_is_vlen_string(&ds, path)? {
        let sh = ds.shape();
        if let Ok(items) = read_string_list(&ds) {
            hasher.update(b"vlenstrlist:");
            hasher.update((sh.len() as u64).to_le_bytes());
            for d in sh {
                hasher.update((d as u64).to_le_bytes());
            }
            hasher.update((items.len() as u64).to_le_bytes());
            for it in items {
                hasher.update((it.len() as u64).to_le_bytes());
                hasher.update(it.as_bytes());
            }
        } else if let Ok(s) = read_scalar_string(&ds) {
            hasher.update(b"vlenstr:");
            hasher.update((sh.len() as u64).to_le_bytes());
            for d in sh {
                hasher.update((d as u64).to_le_bytes());
            }
            hasher.update((s.len() as u64).to_le_bytes());
            hasher.update(s.as_bytes());
        } else {
            return Err(NisarRslcConcatError::VerificationFailed(format!(
                "failed to read variable-length string metadata dataset {path}"
            )));
        }
    } else {
        let (cls_id, elem_size, sh, bytes) = read_fixed_metadata_raw_bytes(&ds, path)?;
        hasher.update(b"fixed:");
        hasher.update(cls_id.to_le_bytes());
        hasher.update((elem_size as u64).to_le_bytes());
        hasher.update((sh.len() as u64).to_le_bytes());
        for d in sh {
            hasher.update((d as u64).to_le_bytes());
        }
        hasher.update((bytes.len() as u64).to_le_bytes());
        hasher.update(&bytes);
    }
    Ok(())
}

fn group_has_content(file: &H5File, path: &str) -> bool {
    let Ok(grp) = file.group(path) else {
        return false;
    };
    grp.member_names().is_ok_and(|names| !names.is_empty())
}

fn compute_concat_payload_sha256_on_file(
    file: &H5File,
    band: &str,
    freq_plans: &[FreqPlan],
) -> Result<String, NisarRslcConcatError> {
    let mut hasher = Sha256::new();
    hasher.update(PAYLOAD_SHA256_DOMAIN);
    hasher.update(band.as_bytes());
    hasher.update(b"\0");

    // Swaths zeroDopplerTime
    let zt_path = format!("/science/{band}/RSLC/swaths/zeroDopplerTime");
    hash_dataset_if_present(file, &zt_path, &mut hasher)?;

    // Every frequency slantRange + polarization 2D raw bytes (chunked slab reads)
    for fp in freq_plans {
        let sr_path = format!("/science/{band}/RSLC/swaths/{}/slantRange", fp.name);
        hash_dataset_if_present(file, &sr_path, &mut hasher)?;
        for pol in &fp.pols {
            let pol_path = format!("/science/{band}/RSLC/swaths/{}/{pol}", fp.name);
            let ds = file.dataset(&pol_path).map_err(|e| {
                NisarRslcConcatError::VerificationFailed(format!("missing {pol_path}: {e}"))
            })?;
            let sh = ds.shape();
            if sh.len() != 2 {
                return Err(NisarRslcConcatError::VerificationFailed(format!(
                    "{pol_path} expected 2D shape, got {sh:?}"
                )));
            }
            let kind = classify_dataset_scalar_kind(&ds).ok_or_else(|| {
                NisarRslcConcatError::VerificationFailed(format!(
                    "{pol_path} unsupported scalar kind"
                ))
            })?;
            let elem_sz = kind.elem_size();
            hasher.update(b"pol:");
            hasher.update(pol_path.as_bytes());
            hasher.update(b"\0");
            hasher.update([kind as u8]);
            hasher.update((sh[0] as u64).to_le_bytes());
            hasher.update((sh[1] as u64).to_le_bytes());
            let (rows, cols) = (sh[0], sh[1]);
            let chunk_rows = 256usize;
            let mut r = 0usize;
            while r < rows {
                let len = (rows - r).min(chunk_rows);
                let slab = read_2d_rows_raw(&ds, r, len, 0, cols, elem_sz).map_err(|e| {
                    NisarRslcConcatError::VerificationFailed(format!(
                        "hash slab {pol_path} [{r}..{}]: {e}",
                        r + len
                    ))
                })?;
                hasher.update(&slab);
                r += len;
            }
        }
    }

    // Core identification & metadata LUT datasets
    let ident_list_path = format!("/science/{band}/identification/listOfFrequencies");
    if let Ok(ds) = file.dataset(&ident_list_path) {
        if let Ok(items) = read_string_list(&ds) {
            hasher.update(b"lof:");
            hasher.update((items.len() as u64).to_le_bytes());
            for it in items {
                hasher.update(it.as_bytes());
                hasher.update(b"\0");
            }
        } else {
            hasher.update(b"lof:unreadable\0");
        }
    } else {
        hasher.update(b"lof:absent\0");
    }
    // Deterministically traverse and hash EVERY dataset under /science/{band}/RSLC/metadata
    // in sorted path order (covering orbit, attitude, geolocationGrid, processingInformation,
    // calibrationInformation, dopplerCentroid, fmRate, crosstalk, nes0, timing, etc.).
    let meta_root = format!("/science/{band}/RSLC/metadata");
    if let Ok(meta_grp) = file.group(&meta_root) {
        let mut meta_paths = Vec::new();
        collect_group_dataset_paths(&meta_grp, &meta_root, &mut meta_paths)?;
        meta_paths.sort();
        hasher.update(b"meta_count:");
        hasher.update((meta_paths.len() as u64).to_le_bytes());
        for path in meta_paths {
            hash_metadata_dataset(file, &path, &mut hasher)?;
        }
    } else {
        hasher.update(b"meta:absent\0");
    }

    Ok(format!("{:x}", hasher.finalize()))
}

fn read_ident_string_list_non_empty(file: &H5File, band: &str, name: &str) -> bool {
    let Ok(grp) = file.group(&format!("/science/{band}/identification")) else {
        return false;
    };
    let Ok(ds) = grp.dataset(name) else {
        return false;
    };
    let Ok(list) = read_string_list(&ds) else {
        return false;
    };
    list.iter().any(|s| !s.trim().is_empty())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ExceptionMaskDtype {
    kind: ScalarKind,
    elem_size: usize,
    order: i32,
}

fn inspect_exception_mask_dtype(
    ds: &hdf5::Dataset,
    label: &str,
) -> Result<ExceptionMaskDtype, String> {
    let _h5_lock = hdf5_sys::LOCK.lock();
    let (cls, sign, elem_size, order) = unsafe {
        let tid = H5Dget_type(ds.id());
        if tid < 0 {
            return Err(format!("H5Dget_type failed for {label}"));
        }
        let cls = H5Tget_class(tid);
        let sign = H5Tget_sign(tid);
        let elem_size = H5Tget_size(tid);
        let order = H5Tget_order(tid);
        H5Tclose(tid);
        (cls, sign, elem_size, order)
    };
    if cls != H5T_class_t::H5T_INTEGER {
        return Err(format!(
            "unsupported inputDataExceptionMask class {cls:?} for {label} (expected unsigned integer)"
        ));
    }
    if sign != H5T_sign_t::H5T_SGN_NONE {
        return Err(format!(
            "unsupported signed inputDataExceptionMask dtype ({sign:?}) for {label} (expected unsigned integer)"
        ));
    }
    if order != H5T_order_t::H5T_ORDER_LE && order != H5T_order_t::H5T_ORDER_BE {
        return Err(format!(
            "unsupported inputDataExceptionMask byte order ({order:?}) for {label}"
        ));
    }
    let kind = match elem_size {
        1 => ScalarKind::U8,
        2 => ScalarKind::U16,
        4 => ScalarKind::U32,
        8 => ScalarKind::U64,
        _ => {
            return Err(format!(
                "unsupported inputDataExceptionMask element size {elem_size} bytes for {label} (supported: 1, 2, 4, 8)"
            ));
        }
    };
    Ok(ExceptionMaskDtype {
        kind,
        elem_size,
        order: order as i32,
    })
}

fn sha256_file_streaming(path: &Path) -> Result<(u64, [u8; 32]), NisarRslcConcatError> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).map_err(|e| {
        NisarRslcConcatError::Io(format!(
            "open input file for digest {}: {e}",
            path.display()
        ))
    })?;
    let mut hasher = Sha256::new();
    let mut total_bytes: u64 = 0;
    let mut buf = [0u8; 256 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(|e| {
            NisarRslcConcatError::Io(format!(
                "read input file for digest {}: {e}",
                path.display()
            ))
        })?;
        if n == 0 {
            break;
        }
        total_bytes = total_bytes.checked_add(n as u64).ok_or_else(|| {
            NisarRslcConcatError::Io(format!(
                "input file byte counter overflow: {}",
                path.display()
            ))
        })?;
        hasher.update(&buf[..n]);
    }
    Ok((total_bytes, hasher.finalize().into()))
}

#[allow(clippy::too_many_arguments)]
fn compute_concat_identity(
    band: &str,
    source_ids: &[String],
    frames: &[u32],
    source_file_digests: &[(u64, [u8; 32])],
    aoi_bbox_wgs84: Option<[f64; 4]>,
    ref_epoch_units: &str,
    az_start: f64,
    az_end: f64,
    total_az: usize,
    ref_dt: f64,
    freq_schemas: &BTreeMap<String, FreqIdentitySummary>,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"eostage-nisar-rslc-concat-v3\0");
    hasher.update(band.as_bytes());
    hasher.update(b"\0");
    for (id, f) in source_ids.iter().zip(frames.iter()) {
        hasher.update(format!("{f}:{id};").as_bytes());
    }
    for (file_len, file_sha256) in source_file_digests {
        hasher.update(b"src:");
        hasher.update(file_len.to_le_bytes());
        hasher.update(file_sha256);
    }
    match aoi_bbox_wgs84 {
        Some(b) => hasher
            .update(format!("aoi={:.8},{:.8},{:.8},{:.8};", b[0], b[1], b[2], b[3]).as_bytes()),
        None => hasher.update(b"aoi=none;"),
    }
    hasher.update(
        format!("epoch={ref_epoch_units};az={az_start:.12}:{az_end:.12}:{total_az}:{ref_dt:.12};")
            .as_bytes(),
    );
    for (freq, (sr0, sr_end, dr, cols, pols, dtypes)) in freq_schemas {
        hasher.update(
            format!(
                "freq={freq}:{sr0:.9}:{sr_end:.9}:{dr:.12}:{cols}:{}:{};",
                pols.join(","),
                dtypes.join(",")
            )
            .as_bytes(),
        );
    }
    let digest = hasher.finalize();
    format!("{digest:x}")
}

// ============================================================================
// Main public entry point
// ============================================================================

struct ValidatedFrame {
    frame_number: u32,
    granule_id: String,
    zt_aligned: Vec<f64>,
    zt_start: f64,
    zt_end: f64,
    az_row_start: usize,
    ident_start_utc: Option<String>,
    ident_end_utc: Option<String>,
    has_input_exception: u8,
    is_full_frame: bool,
    bbox_wgs84: Option<[f64; 4]>,
}

struct FreqPlan {
    name: String,
    pols: Vec<String>,
    pol_kinds: BTreeMap<String, ScalarKind>,
    exception_mask_dtype: Option<ExceptionMaskDtype>,
    merged_sr: Vec<f64>,
    frame_col_starts: Vec<usize>,
    frame_col_lens: Vec<usize>,
}

/// Concatenates two or more consecutive same-pass NISAR L1 `RSLC` HDF5 files along track.
///
/// Validates ALL preconditions before creating any staging file (zero side effects on failure).
/// Writes to an exclusively created `H5F_ACC_EXCL` staging file, runs deep readback
/// verification, and atomically promotes to a collision-safe canonical `*_CONCAT_SUBSET.h5`.
pub fn execute_nisar_rslc_concat(
    req: &NisarRslcConcatRequest,
) -> Result<NisarRslcConcatResult, NisarRslcConcatError> {
    if req.input_paths.len() < 2 {
        return Err(NisarRslcConcatError::InsufficientInputs {
            count: req.input_paths.len(),
        });
    }
    let req_level = req.product_level.trim().to_ascii_uppercase();
    if req_level != "RSLC" {
        return Err(NisarRslcConcatError::UnsupportedLevel { level: req_level });
    }
    validate_safe_output_dir(&req.output_dir).map_err(NisarRslcConcatError::UnsafePath)?;
    if let Some(ref explicit) = req.output_filename {
        validate_safe_filename(explicit).map_err(NisarRslcConcatError::UnsafePath)?;
    }

    // Open all source files read-only.
    let mut raw_files: Vec<H5File> = Vec::with_capacity(req.input_paths.len());
    for p in &req.input_paths {
        let f = H5File::open(p).map_err(|err| {
            NisarRslcConcatError::Io(format!("open failed for {}: {err}", p.display()))
        })?;
        raw_files.push(f);
    }

    // 1. Strict declared band & unique HDF5 science root check across all inputs.
    let declared_band_norm = match req.band.trim().to_ascii_uppercase().as_str() {
        "S" | "S-BAND" | "SSAR" => Some("SSAR"),
        "L" | "L-BAND" | "LSAR" => Some("LSAR"),
        "" => None,
        other => {
            return Err(NisarRslcConcatError::Io(format!(
                "NISAR_SCIENCE_ROOT_BAND_INVALID: 无效的波段声明 '{other}'，仅支持 L/LSAR 或 S/SSAR"
            )));
        }
    };
    let primary_band = match detect_science_band(&raw_files[0], &req.band) {
        Ok(b) => b,
        Err(err) if err.starts_with("NISAR_SCIENCE_ROOT_BAND_MISMATCH") => {
            if let (Some(expected), Ok(actual)) =
                (declared_band_norm, detect_science_band(&raw_files[0], ""))
            {
                return Err(NisarRslcConcatError::MixedBandOrLevel {
                    expected_band: expected.to_owned(),
                    expected_level: "RSLC".to_owned(),
                    actual_band: actual,
                    actual_level: "RSLC".to_owned(),
                    path: req.input_paths[0].display().to_string(),
                });
            }
            return Err(NisarRslcConcatError::Io(err));
        }
        Err(err) => return Err(NisarRslcConcatError::Io(err)),
    };
    let primary_level = detect_product_level_in_file(&raw_files[0], &primary_band, "RSLC");
    if primary_level != "RSLC" {
        return Err(NisarRslcConcatError::UnsupportedLevel {
            level: primary_level,
        });
    }
    for (i, f) in raw_files.iter().enumerate().skip(1) {
        let band = detect_science_band(f, "").map_err(NisarRslcConcatError::Io)?;
        let level = detect_product_level_in_file(f, &band, "RSLC");
        if band != primary_band || level != "RSLC" {
            return Err(NisarRslcConcatError::MixedBandOrLevel {
                expected_band: primary_band,
                expected_level: "RSLC".to_owned(),
                actual_band: band,
                actual_level: level,
                path: req.input_paths[i].display().to_string(),
            });
        }
    }

    // 2. Identification pass check & chronological ordering by ascending frame number.
    let mut entries: Vec<(usize, u32, String)> = Vec::with_capacity(raw_files.len());
    for (i, f) in raw_files.iter().enumerate() {
        let gid = req
            .source_granule_ids
            .get(i)
            .cloned()
            .filter(|s| !s.is_empty())
            .or_else(|| read_frame_identification_granule_id(f, &primary_band))
            .unwrap_or_else(|| {
                req.input_paths[i]
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("NISAR_RSLC")
                    .to_owned()
            });
        let fnum = req
            .frame_numbers
            .get(i)
            .copied()
            .or_else(|| read_frame_identification_frame_number(f, &primary_band))
            .or_else(|| parse_nisar_granule_tokens(&gid).map(|t| t.frame))
            .ok_or_else(|| NisarRslcConcatError::PassMismatch {
                reason: format!("missing frameNumber for {gid}"),
            })?;
        entries.push((i, fnum, gid));
    }
    entries.sort_by_key(|&(_, fnum, ref gid)| (fnum, gid.clone()));

    // Check contiguous frame numbers (no duplicates, no gaps).
    for w in entries.windows(2) {
        if w[1].1 == w[0].1 {
            return Err(NisarRslcConcatError::NonContiguousFrames {
                reason: format!("duplicate frame number {}", w[0].1),
            });
        }
        if w[1].1 != w[0].1.saturating_add(1) {
            return Err(NisarRslcConcatError::NonContiguousFrames {
                reason: format!("gap between frame {} and frame {}", w[0].1, w[1].1),
            });
        }
    }

    // Reorder file handles chronologically.
    let ordered_files: Vec<&H5File> = entries.iter().map(|(i, _, _)| &raw_files[*i]).collect();

    // Check pass identity attributes across all frames.
    let ref_track = try_read_ident_i64(ordered_files[0], &primary_band, "trackNumber")
        .map_err(|reason| NisarRslcConcatError::IncompatibleSchema { reason })?;
    let ref_pass = read_ident_string(ordered_files[0], &primary_band, "orbitPassDirection");
    let ref_look = read_ident_string(ordered_files[0], &primary_band, "lookDirection");
    let ref_cycle = try_read_ident_i64(ordered_files[0], &primary_band, "cycleNumber")
        .map_err(|reason| NisarRslcConcatError::IncompatibleSchema { reason })?;
    let ref_tok = parse_nisar_granule_tokens(&entries[0].2);
    for (pos, f) in ordered_files.iter().enumerate().skip(1) {
        let trk = try_read_ident_i64(f, &primary_band, "trackNumber")
            .map_err(|reason| NisarRslcConcatError::IncompatibleSchema { reason })?;
        if ref_track.is_some() && trk.is_some() && ref_track != trk {
            return Err(NisarRslcConcatError::PassMismatch {
                reason: format!("trackNumber mismatch {:?} vs {:?}", ref_track, trk),
            });
        }
        let pass = read_ident_string(f, &primary_band, "orbitPassDirection");
        if ref_pass.is_some() && pass.is_some() && ref_pass != pass {
            return Err(NisarRslcConcatError::PassMismatch {
                reason: format!("orbitPassDirection mismatch {:?} vs {:?}", ref_pass, pass),
            });
        }
        let look = read_ident_string(f, &primary_band, "lookDirection");
        if ref_look.is_some() && look.is_some() && ref_look != look {
            return Err(NisarRslcConcatError::PassMismatch {
                reason: format!("lookDirection mismatch {:?} vs {:?}", ref_look, look),
            });
        }
        let cyc = try_read_ident_i64(f, &primary_band, "cycleNumber")
            .map_err(|reason| NisarRslcConcatError::IncompatibleSchema { reason })?;
        if ref_cycle.is_some() && cyc.is_some() && ref_cycle != cyc {
            return Err(NisarRslcConcatError::PassMismatch {
                reason: format!("cycleNumber mismatch {:?} vs {:?}", ref_cycle, cyc),
            });
        }
        if let (Some(rt), Some(ct)) = (&ref_tok, parse_nisar_granule_tokens(&entries[pos].2)) {
            if rt.band != ct.band
                || rt.cycle != ct.cycle
                || rt.track != ct.track
                || rt.direction != ct.direction
                || rt.product_level != ct.product_level
                || rt.bandwidth_or_mode != ct.bandwidth_or_mode
                || (!rt.polarization_mode.is_empty()
                    && !ct.polarization_mode.is_empty()
                    && rt.polarization_mode != ct.polarization_mode)
            {
                return Err(NisarRslcConcatError::PassMismatch {
                    reason: format!(
                        "granule token mismatch: {} vs {}",
                        entries[0].2, entries[pos].2
                    ),
                });
            }
        }
    }

    // 3. Read & validate swaths/zeroDopplerTime, epochs, spacing, and anchor metrics.
    let mut raw_zt_list: Vec<Vec<f64>> = Vec::with_capacity(ordered_files.len());
    let mut epoch_units_list: Vec<String> = Vec::with_capacity(ordered_files.len());
    let mut epoch_ns_list: Vec<i128> = Vec::with_capacity(ordered_files.len());
    let mut dt_list: Vec<f64> = Vec::with_capacity(ordered_files.len());
    let mut anchor_candidates: Vec<NisarFrameAnchorMetrics> =
        Vec::with_capacity(ordered_files.len());
    let mut bbox_list: Vec<Option<[f64; 4]>> = Vec::with_capacity(ordered_files.len());

    for (pos, f) in ordered_files.iter().enumerate() {
        let swaths_path = format!("/science/{primary_band}/RSLC/swaths");
        let swaths_grp =
            f.group(&swaths_path)
                .map_err(|err| NisarRslcConcatError::IncompatibleSchema {
                    reason: format!("missing {swaths_path} in {}: {err}", entries[pos].2),
                })?;
        let zt = read_f64_1d(&swaths_grp, "zeroDopplerTime")
            .map_err(|e| NisarRslcConcatError::IncompatibleSchema { reason: e })?;
        let emp_dt = validate_strict_monotonic_axis(&zt, "swaths/zeroDopplerTime")
            .map_err(|e| NisarRslcConcatError::IncompatibleEpoch { reason: e })?;
        let dt_attr = read_scalar_f64(&swaths_grp, "zeroDopplerTimeSpacing").unwrap_or(emp_dt);
        if !dt_attr.is_finite() || dt_attr <= 0.0 {
            return Err(NisarRslcConcatError::IncompatibleAzimuthSpacing {
                primary_dt: emp_dt,
                secondary_dt: dt_attr,
                rel_diff: f64::INFINITY,
            });
        }
        let emp_rel = (emp_dt - dt_attr).abs() / dt_attr;
        if emp_rel > EMPIRICAL_SPACING_REL_TOL {
            return Err(NisarRslcConcatError::IncompatibleAzimuthSpacing {
                primary_dt: dt_attr,
                secondary_dt: emp_dt,
                rel_diff: emp_rel,
            });
        }
        // Full per-sample uniformity check across every consecutive zeroDopplerTime pair.
        validate_uniform_strict_monotonic_axis(&zt, dt_attr, 1e-4, "swaths/zeroDopplerTime")
            .map_err(|reason| NisarRslcConcatError::IncompatibleSchema { reason })?;
        let units = read_dataset_units(&swaths_grp, "zeroDopplerTime").ok_or_else(|| {
            NisarRslcConcatError::IncompatibleEpoch {
                reason: format!("missing zeroDopplerTime units in {}", entries[pos].2),
            }
        })?;
        let epoch_ns = parse_seconds_since_epoch_ns(&units).ok_or_else(|| {
            NisarRslcConcatError::IncompatibleEpoch {
                reason: format!(
                    "unparseable zeroDopplerTime units '{units}' in {}",
                    entries[pos].2
                ),
            }
        })?;

        let poly_bbox =
            read_ident_string(f, &primary_band, "boundingPolygon").and_then(|w| parse_wkt_bbox(&w));
        let aoi_area = match (req.aoi_bbox_wgs84, poly_bbox) {
            (Some(aoi), Some(pb)) => bbox_intersection_area(aoi, pb),
            _ => 0.0,
        };
        anchor_candidates.push(NisarFrameAnchorMetrics {
            frame_index: pos,
            frame_number: entries[pos].1,
            granule_id: entries[pos].2.clone(),
            aoi_overlap_area: aoi_area,
            valid_pixel_count: zt.len(),
        });
        bbox_list.push(poly_bbox);
        raw_zt_list.push(zt);
        epoch_units_list.push(units);
        epoch_ns_list.push(epoch_ns);
        dt_list.push(dt_attr);
    }

    // Owner-mandated deterministic primary anchor selection.
    let anchor_order = order_nisar_mosaic_anchors(&anchor_candidates);
    let anchor_pos = anchor_order.ordered_indices[0];
    let ref_epoch_ns = epoch_ns_list[anchor_pos];
    let ref_epoch_units = epoch_units_list[anchor_pos].clone();
    let ref_dt = dt_list[anchor_pos];

    // Validate azimuth spacing parity, align all times to reference epoch, check phase & gaps.
    let mut frames: Vec<ValidatedFrame> = Vec::with_capacity(ordered_files.len());
    for pos in 0..ordered_files.len() {
        let rel_diff = (dt_list[pos] - ref_dt).abs() / ref_dt;
        if rel_diff > DT_REL_TOL {
            return Err(NisarRslcConcatError::IncompatibleAzimuthSpacing {
                primary_dt: ref_dt,
                secondary_dt: dt_list[pos],
                rel_diff,
            });
        }
        let delta_ns = epoch_ns_list[pos] - ref_epoch_ns;
        let zt_aligned: Vec<f64> = if delta_ns == 0 {
            raw_zt_list[pos].clone()
        } else {
            let delta_s = (delta_ns as f64) * 1e-9;
            raw_zt_list[pos].iter().map(|&t| t + delta_s).collect()
        };
        let zt_start = zt_aligned[0];
        let zt_end = *zt_aligned.last().unwrap_or(&zt_start);
        let has_exc =
            match try_read_ident_i64(ordered_files[pos], &primary_band, "hasInputDataException")
                .map_err(|reason| NisarRslcConcatError::IncompatibleSchema { reason })?
            {
                Some(v) => {
                    u8::try_from(v).map_err(|_| NisarRslcConcatError::IncompatibleSchema {
                        reason: format!(
                            "hasInputDataException out of u8 range ({v}) in {}",
                            entries[pos].2
                        ),
                    })?
                }
                None => 0u8,
            };
        let is_full = read_ident_string(ordered_files[pos], &primary_band, "isFullFrame")
            .map(|s| s.eq_ignore_ascii_case("true"))
            .unwrap_or(true);
        frames.push(ValidatedFrame {
            frame_number: entries[pos].1,
            granule_id: entries[pos].2.clone(),
            zt_aligned,
            zt_start,
            zt_end,
            az_row_start: 0,
            ident_start_utc: read_ident_string(
                ordered_files[pos],
                &primary_band,
                "zeroDopplerStartTime",
            ),
            ident_end_utc: read_ident_string(
                ordered_files[pos],
                &primary_band,
                "zeroDopplerEndTime",
            ),
            has_input_exception: has_exc,
            is_full_frame: is_full,
            bbox_wgs84: bbox_list[pos],
        });
    }

    let t0 = frames
        .iter()
        .map(|f| f.zt_start)
        .fold(f64::INFINITY, f64::min);
    if !t0.is_finite() {
        return Err(NisarRslcConcatError::IncompatibleEpoch {
            reason: "non-finite minimum zeroDopplerTime start".to_owned(),
        });
    }
    for frame in &mut frames {
        let offset_lines = (frame.zt_start - t0) / ref_dt;
        let nearest = offset_lines.round();
        let phase_err = (offset_lines - nearest).abs();
        if phase_err > AZ_PHASE_SAMPLES_TOL {
            return Err(NisarRslcConcatError::IncompatibleAzimuthPhase {
                frame: frame.frame_number,
                phase_samples: offset_lines - nearest,
                tol: AZ_PHASE_SAMPLES_TOL,
            });
        }
        if !nearest.is_finite() || nearest < 0.0 || nearest > (usize::MAX as f64) {
            return Err(NisarRslcConcatError::NonContiguousFrames {
                reason: format!(
                    "frame {} has invalid azimuth start index {nearest}",
                    frame.frame_number
                ),
            });
        }
        frame.az_row_start = nearest as usize;
        if frame
            .az_row_start
            .checked_add(frame.zt_aligned.len())
            .is_none()
        {
            return Err(NisarRslcConcatError::NonContiguousFrames {
                reason: format!(
                    "frame {} azimuth end index overflows usize",
                    frame.frame_number
                ),
            });
        }
    }

    // Check azimuth gaps against the running maximum covered end time ordered by zt_start,
    // so an intermediate fully-contained frame never triggers a false gap against a later frame.
    let mut time_order: Vec<usize> = (0..frames.len()).collect();
    time_order.sort_by(|&a, &b| {
        frames[a]
            .zt_start
            .total_cmp(&frames[b].zt_start)
            .then_with(|| frames[b].zt_end.total_cmp(&frames[a].zt_end))
            .then_with(|| frames[a].frame_number.cmp(&frames[b].frame_number))
    });
    let mut max_covered_end = frames[time_order[0]].zt_end;
    let mut max_covered_frame = frames[time_order[0]].frame_number;
    for &idx in time_order.iter().skip(1) {
        if frames[idx].zt_start > max_covered_end + ref_dt * 1.01 {
            return Err(NisarRslcConcatError::AzimuthGap {
                prev_frame: max_covered_frame,
                prev_end: max_covered_end,
                next_frame: frames[idx].frame_number,
                next_start: frames[idx].zt_start,
            });
        }
        if frames[idx].zt_end > max_covered_end {
            max_covered_end = frames[idx].zt_end;
            max_covered_frame = frames[idx].frame_number;
        }
    }

    let mut total_az = 0usize;
    for f in &frames {
        let end = f
            .az_row_start
            .checked_add(f.zt_aligned.len())
            .ok_or_else(|| NisarRslcConcatError::IncompatibleSchema {
                reason: "merged azimuth length overflow".to_owned(),
            })?;
        total_az = total_az.max(end);
    }
    if total_az < 2 {
        return Err(NisarRslcConcatError::IncompatibleSchema {
            reason: "merged azimuth length < 2".to_owned(),
        });
    }

    // 4. Validate identical frequency set, polarization sets, range grids, center freq/bw, dtypes.
    let mut freq_sets: Vec<BTreeSet<String>> = Vec::with_capacity(ordered_files.len());
    for f in &ordered_files {
        let sw_grp = f
            .group(&format!("/science/{primary_band}/RSLC/swaths"))
            .map_err(|e| NisarRslcConcatError::IncompatibleSchema {
                reason: format!("swaths missing: {e}"),
            })?;
        let mut s = BTreeSet::new();
        for m in sw_grp.member_names().unwrap_or_default() {
            if m.starts_with("frequency") && sw_grp.group(&m).is_ok() {
                s.insert(m);
            }
        }
        if s.is_empty() {
            return Err(NisarRslcConcatError::IncompatibleSchema {
                reason: "no frequency groups under swaths".to_owned(),
            });
        }
        freq_sets.push(s);
    }
    for (pos, s) in freq_sets.iter().enumerate().skip(1) {
        if s != &freq_sets[0] {
            return Err(NisarRslcConcatError::IncompatibleSchema {
                reason: format!(
                    "frequency mismatch: {:?} vs {:?} in {}",
                    freq_sets[0], s, frames[pos].granule_id
                ),
            });
        }
    }

    let mut freq_plans: Vec<FreqPlan> = Vec::new();
    let mut freq_schema_fp: BTreeMap<String, FreqIdentitySummary> = BTreeMap::new();
    for freq_name in &freq_sets[0] {
        let mut sr_lists: Vec<Vec<f64>> = Vec::with_capacity(ordered_files.len());
        let mut dr_list: Vec<f64> = Vec::with_capacity(ordered_files.len());
        let mut pol_sets: Vec<BTreeSet<String>> = Vec::with_capacity(ordered_files.len());
        let mut ref_cf: Option<Option<f64>> = None;
        let mut ref_bw: Option<Option<f64>> = None;

        for (pos, f) in ordered_files.iter().enumerate() {
            let fg_path = format!("/science/{primary_band}/RSLC/swaths/{freq_name}");
            let fg = f
                .group(&fg_path)
                .map_err(|e| NisarRslcConcatError::IncompatibleSchema {
                    reason: format!("missing {fg_path}: {e}"),
                })?;
            let sr = read_f64_1d(&fg, "slantRange").map_err(|e| {
                NisarRslcConcatError::IncompatibleRangeGrid {
                    frequency: freq_name.clone(),
                    reason: e,
                }
            })?;
            let emp_dr = validate_strict_monotonic_axis(&sr, "slantRange").map_err(|e| {
                NisarRslcConcatError::IncompatibleRangeGrid {
                    frequency: freq_name.clone(),
                    reason: e,
                }
            })?;
            let dr_attr = read_scalar_f64(&fg, "slantRangeSpacing").unwrap_or(emp_dr);
            if !dr_attr.is_finite() || dr_attr <= 0.0 {
                return Err(NisarRslcConcatError::IncompatibleRangeGrid {
                    frequency: freq_name.clone(),
                    reason: format!("invalid slantRangeSpacing {dr_attr}"),
                });
            }
            validate_uniform_strict_monotonic_axis(&sr, dr_attr, 1e-4, "slantRange").map_err(
                |e| NisarRslcConcatError::IncompatibleRangeGrid {
                    frequency: freq_name.clone(),
                    reason: e,
                },
            )?;
            let cf_opt = read_scalar_f64(&fg, "processedCenterFrequency");
            if let Some(cf) = cf_opt {
                if !cf.is_finite() || cf <= 0.0 {
                    return Err(NisarRslcConcatError::IncompatibleRangeGrid {
                        frequency: freq_name.clone(),
                        reason: format!(
                            "invalid processedCenterFrequency {cf} in {}",
                            frames[pos].granule_id
                        ),
                    });
                }
            }
            match (ref_cf, cf_opt) {
                (None, val) => ref_cf = Some(val),
                (Some(Some(rcf)), Some(cf)) => {
                    if (cf - rcf).abs() / rcf.max(1.0) > FREQ_BW_REL_TOL {
                        return Err(NisarRslcConcatError::IncompatibleRangeGrid {
                            frequency: freq_name.clone(),
                            reason: format!(
                                "processedCenterFrequency mismatch {rcf} vs {cf} in {}",
                                frames[pos].granule_id
                            ),
                        });
                    }
                }
                (Some(None), None) => {}
                (Some(expected), actual) => {
                    return Err(NisarRslcConcatError::IncompatibleRangeGrid {
                        frequency: freq_name.clone(),
                        reason: format!(
                            "processedCenterFrequency presence mismatch {:?} vs {:?} in {}",
                            expected, actual, frames[pos].granule_id
                        ),
                    });
                }
            }
            let bw_opt = read_scalar_f64(&fg, "processedRangeBandwidth");
            if let Some(bw) = bw_opt {
                if !bw.is_finite() || bw <= 0.0 {
                    return Err(NisarRslcConcatError::IncompatibleRangeGrid {
                        frequency: freq_name.clone(),
                        reason: format!(
                            "invalid processedRangeBandwidth {bw} in {}",
                            frames[pos].granule_id
                        ),
                    });
                }
            }
            match (ref_bw, bw_opt) {
                (None, val) => ref_bw = Some(val),
                (Some(Some(rbw)), Some(bw)) => {
                    if (bw - rbw).abs() / rbw.max(1.0) > FREQ_BW_REL_TOL {
                        return Err(NisarRslcConcatError::IncompatibleRangeGrid {
                            frequency: freq_name.clone(),
                            reason: format!(
                                "processedRangeBandwidth mismatch {rbw} vs {bw} in {}",
                                frames[pos].granule_id
                            ),
                        });
                    }
                }
                (Some(None), None) => {}
                (Some(expected), actual) => {
                    return Err(NisarRslcConcatError::IncompatibleRangeGrid {
                        frequency: freq_name.clone(),
                        reason: format!(
                            "processedRangeBandwidth presence mismatch {:?} vs {:?} in {}",
                            expected, actual, frames[pos].granule_id
                        ),
                    });
                }
            }

            let pols: BTreeSet<String> = if let Ok(ds) = fg.dataset("listOfPolarizations") {
                read_string_list(&ds)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|p| p.trim().to_ascii_uppercase())
                    .filter(|p| !p.is_empty())
                    .collect()
            } else {
                fg.member_names()
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|m| {
                        matches!(
                            m.as_str(),
                            "HH" | "HV" | "VH" | "VV" | "RH" | "RV" | "LH" | "LV"
                        )
                    })
                    .collect()
            };
            if pols.is_empty() {
                return Err(NisarRslcConcatError::IncompatibleSchema {
                    reason: format!(
                        "empty polarization list for {freq_name} in {}",
                        frames[pos].granule_id
                    ),
                });
            }
            sr_lists.push(sr);
            dr_list.push(dr_attr);
            pol_sets.push(pols);
        }

        // Check polarization set parity (order-insensitive!)
        for (pos, ps) in pol_sets.iter().enumerate().skip(1) {
            if ps != &pol_sets[0] {
                return Err(NisarRslcConcatError::IncompatibleSchema {
                    reason: format!(
                        "polarization mismatch for {freq_name}: {:?} vs {:?} in {}",
                        pol_sets[0], ps, frames[pos].granule_id
                    ),
                });
            }
        }
        let pols: Vec<String> = pol_sets[0].iter().cloned().collect();

        // Check slantRange spacing parity & integer start offset
        let ref_dr = dr_list[anchor_pos];
        for (pos, &dr) in dr_list.iter().enumerate() {
            if (dr - ref_dr).abs() / ref_dr > DR_REL_TOL {
                return Err(NisarRslcConcatError::IncompatibleRangeGrid {
                    frequency: freq_name.clone(),
                    reason: format!(
                        "slantRangeSpacing mismatch {ref_dr} vs {dr} in {}",
                        frames[pos].granule_id
                    ),
                });
            }
        }
        let min_sr = sr_lists.iter().map(|s| s[0]).fold(f64::INFINITY, f64::min);
        let max_sr = sr_lists
            .iter()
            .map(|s| *s.last().unwrap_or(&s[0]))
            .fold(f64::NEG_INFINITY, f64::max);
        let mut frame_col_starts = Vec::with_capacity(sr_lists.len());
        let mut frame_col_lens = Vec::with_capacity(sr_lists.len());
        for (pos, sr) in sr_lists.iter().enumerate() {
            let offset_samples = (sr[0] - min_sr) / ref_dr;
            let nearest = offset_samples.round();
            if (offset_samples - nearest).abs() > RG_START_SAMPLES_TOL {
                return Err(NisarRslcConcatError::IncompatibleRangeGrid {
                    frequency: freq_name.clone(),
                    reason: format!(
                        "slantRange start phase offset {:.5} samples in {} exceeds {}",
                        offset_samples - nearest,
                        frames[pos].granule_id,
                        RG_START_SAMPLES_TOL
                    ),
                });
            }
            if !nearest.is_finite() || nearest < 0.0 || nearest > (usize::MAX as f64) {
                return Err(NisarRslcConcatError::IncompatibleRangeGrid {
                    frequency: freq_name.clone(),
                    reason: format!(
                        "slantRange start index {nearest} out of bounds in {}",
                        frames[pos].granule_id
                    ),
                });
            }
            frame_col_starts.push(nearest as usize);
            frame_col_lens.push(sr.len());
        }
        let span_cols_f = ((max_sr - min_sr) / ref_dr).round();
        if !span_cols_f.is_finite() || span_cols_f < 0.0 || span_cols_f >= (usize::MAX as f64) {
            return Err(NisarRslcConcatError::IncompatibleRangeGrid {
                frequency: freq_name.clone(),
                reason: format!("slantRange span out of bounds: {span_cols_f}"),
            });
        }
        let total_cols = (span_cols_f as usize).checked_add(1).ok_or_else(|| {
            NisarRslcConcatError::IncompatibleRangeGrid {
                frequency: freq_name.clone(),
                reason: "slantRange total_cols overflow".to_owned(),
            }
        })?;
        let max_end_col = frame_col_starts
            .iter()
            .zip(frame_col_lens.iter())
            .map(|(s, l)| s + l)
            .max()
            .unwrap_or(total_cols);
        let out_cols = total_cols.max(max_end_col);

        let total_pixels =
            total_az
                .checked_mul(out_cols)
                .ok_or_else(|| NisarRslcConcatError::GridTooLarge {
                    frequency: freq_name.clone(),
                    rows: total_az,
                    cols: out_cols,
                    cap: MAX_CONCAT_GRID_PIXELS,
                })?;
        if total_pixels > MAX_CONCAT_GRID_PIXELS {
            return Err(NisarRslcConcatError::GridTooLarge {
                frequency: freq_name.clone(),
                rows: total_az,
                cols: out_cols,
                cap: MAX_CONCAT_GRID_PIXELS,
            });
        }

        // Exact merged slantRange vector (preserve bit-exact source if all identical).
        let all_identical_sr = sr_lists.iter().all(|s| {
            s.len() == sr_lists[anchor_pos].len()
                && s.iter()
                    .zip(sr_lists[anchor_pos].iter())
                    .all(|(a, b)| (a - b).abs() <= 1e-12)
        });
        let merged_sr = if all_identical_sr {
            sr_lists[anchor_pos].clone()
        } else {
            let mut v: Vec<f64> = (0..out_cols)
                .map(|c| min_sr + (c as f64) * ref_dr)
                .collect();
            for (pos, sr) in sr_lists.iter().enumerate() {
                let cs = frame_col_starts[pos];
                for (j, &val) in sr.iter().enumerate() {
                    if cs + j < v.len() {
                        v[cs + j] = val;
                    }
                }
            }
            v
        };

        // Full per-sample slantRange alignment validation across ALL frames and ALL columns.
        let sr_sample_tol = ref_dr * RG_START_SAMPLES_TOL;
        for (pos, sr) in sr_lists.iter().enumerate() {
            let cs = frame_col_starts[pos];
            for (j, &val) in sr.iter().enumerate() {
                let Some(&target) = merged_sr.get(cs + j) else {
                    return Err(NisarRslcConcatError::IncompatibleRangeGrid {
                        frequency: freq_name.clone(),
                        reason: format!(
                            "slantRange index {} out of merged bounds in {}",
                            cs + j,
                            frames[pos].granule_id
                        ),
                    });
                };
                if (val - target).abs() > sr_sample_tol {
                    return Err(NisarRslcConcatError::IncompatibleRangeGrid {
                        frequency: freq_name.clone(),
                        reason: format!(
                            "slantRange mismatch at sample {j} ({val:.6} vs {target:.6}, diff {:.6} m > {sr_sample_tol:.6} m) in {}",
                            (val - target).abs(),
                            frames[pos].granule_id
                        ),
                    });
                }
            }
        }

        // Check every polarization exists with matching complex64/complex32 dtype and valid shape.
        let mut pol_kinds: BTreeMap<String, ScalarKind> = BTreeMap::new();
        for pol in &pols {
            let mut ref_kind: Option<ScalarKind> = None;
            for (pos, f) in ordered_files.iter().enumerate() {
                let ds_path = format!("/science/{primary_band}/RSLC/swaths/{freq_name}/{pol}");
                let ds =
                    f.dataset(&ds_path)
                        .map_err(|e| NisarRslcConcatError::IncompatibleSchema {
                            reason: format!("missing {ds_path} in {}: {e}", frames[pos].granule_id),
                        })?;
                let shape = ds.shape();
                if shape.len() != 2
                    || shape[0] != frames[pos].zt_aligned.len()
                    || shape[1] != frame_col_lens[pos]
                {
                    return Err(NisarRslcConcatError::IncompatibleSchema {
                        reason: format!(
                            "unexpected shape {shape:?} for {ds_path} in {} (expected [{}, {}])",
                            frames[pos].granule_id,
                            frames[pos].zt_aligned.len(),
                            frame_col_lens[pos]
                        ),
                    });
                }
                let kind = classify_dataset_scalar_kind(&ds).ok_or_else(|| {
                    NisarRslcConcatError::IncompatibleSchema {
                        reason: format!(
                            "unsupported dtype for {ds_path} in {}",
                            frames[pos].granule_id
                        ),
                    }
                })?;
                if !kind.is_complex() {
                    return Err(NisarRslcConcatError::IncompatibleSchema {
                        reason: format!("expected complex dtype for {ds_path}, got {kind:?}"),
                    });
                }
                if let Some(rk) = ref_kind {
                    if rk != kind {
                        return Err(NisarRslcConcatError::IncompatibleSchema {
                            reason: format!(
                                "dtype mismatch for {ds_path}: {rk:?} vs {kind:?} in {}",
                                frames[pos].granule_id
                            ),
                        });
                    }
                } else {
                    ref_kind = Some(kind);
                }
            }
            pol_kinds.insert(pol.clone(), ref_kind.unwrap());
        }

        // Validate inputDataExceptionMask shape and exact HDF5 datatype parity BEFORE staging.
        let mask_path =
            format!("/science/{primary_band}/RSLC/swaths/{freq_name}/inputDataExceptionMask");
        let exception_mask_dtype = if ordered_files.iter().all(|f| f.dataset(&mask_path).is_ok()) {
            let mut ref_mask_dtype: Option<ExceptionMaskDtype> = None;
            for (pos, f) in ordered_files.iter().enumerate() {
                let ds = f.dataset(&mask_path).map_err(|e| {
                    NisarRslcConcatError::IncompatibleSchema {
                        reason: format!("missing {mask_path} in {}: {e}", frames[pos].granule_id),
                    }
                })?;
                let shape = ds.shape();
                if shape.len() != 2
                    || shape[0] != frames[pos].zt_aligned.len()
                    || shape[1] != frame_col_lens[pos]
                {
                    return Err(NisarRslcConcatError::IncompatibleSchema {
                        reason: format!(
                            "unexpected shape {shape:?} for {mask_path} in {} (expected [{}, {}])",
                            frames[pos].granule_id,
                            frames[pos].zt_aligned.len(),
                            frame_col_lens[pos]
                        ),
                    });
                }
                let label = format!("{mask_path} in {}", frames[pos].granule_id);
                let dtype = inspect_exception_mask_dtype(&ds, &label)
                    .map_err(|reason| NisarRslcConcatError::IncompatibleSchema { reason })?;
                if let Some(ref_dt) = ref_mask_dtype {
                    if ref_dt != dtype {
                        return Err(NisarRslcConcatError::IncompatibleSchema {
                            reason: format!(
                                "inputDataExceptionMask dtype mismatch for {mask_path}: {ref_dt:?} vs {dtype:?} in {}",
                                frames[pos].granule_id
                            ),
                        });
                    }
                } else {
                    ref_mask_dtype = Some(dtype);
                }
            }
            ref_mask_dtype
        } else {
            None
        };

        let dtype_labels: Vec<String> =
            pols.iter().map(|p| format!("{:?}", pol_kinds[p])).collect();
        freq_schema_fp.insert(
            freq_name.clone(),
            (
                merged_sr[0],
                *merged_sr.last().unwrap_or(&merged_sr[0]),
                ref_dr,
                out_cols,
                pols.clone(),
                dtype_labels,
            ),
        );
        freq_plans.push(FreqPlan {
            name: freq_name.clone(),
            pols,
            pol_kinds,
            exception_mask_dtype,
            merged_sr,
            frame_col_starts,
            frame_col_lens,
        });
    }

    // 5. Geolocation EPSG / heights & Orbit state vector parity check BEFORE staging!
    let mut ref_epsg: Option<i64> = None;
    let mut ref_heights: Option<Vec<f64>> = None;
    for (pos, f) in ordered_files.iter().enumerate() {
        let geo_path = format!("/science/{primary_band}/RSLC/metadata/geolocationGrid");
        if let Ok(geo) = f.group(&geo_path) {
            if let Some(epsg) = try_read_scalar_i64(&geo, "epsg")
                .map_err(|reason| NisarRslcConcatError::IncompatibleSchema { reason })?
            {
                if let Some(re) = ref_epsg {
                    if re != epsg {
                        return Err(NisarRslcConcatError::IncompatibleSchema {
                            reason: format!(
                                "geolocationGrid EPSG mismatch {re} vs {epsg} in {}",
                                frames[pos].granule_id
                            ),
                        });
                    }
                } else {
                    ref_epsg = Some(epsg);
                }
            }
            if let Ok(heights) = read_f64_1d(&geo, "heightAboveEllipsoid") {
                if let Some(ref rh) = ref_heights {
                    if rh.len() != heights.len()
                        || rh
                            .iter()
                            .zip(heights.iter())
                            .any(|(a, b)| (a - b).abs() > 1e-6)
                    {
                        return Err(NisarRslcConcatError::IncompatibleSchema {
                            reason: format!(
                                "geolocationGrid heightAboveEllipsoid mismatch in {}",
                                frames[pos].granule_id
                            ),
                        });
                    }
                } else {
                    ref_heights = Some(heights);
                }
            }
        }
    }

    // Check orbit epoch parity across overlapping state vectors.
    if let Ok(anchor_orb) =
        ordered_files[anchor_pos].group(&format!("/science/{primary_band}/RSLC/metadata/orbit"))
    {
        if let (Ok((anchor_t, _, _)), Ok(anchor_pos_ds), Ok(anchor_vel_ds)) = (
            read_time_axis_aligned(&anchor_orb, "time", Some(ref_epoch_ns)),
            anchor_orb.dataset("position"),
            anchor_orb.dataset("velocity"),
        ) {
            if let (Ok((_, ap_bytes, ScalarKind::F64)), Ok((_, av_bytes, ScalarKind::F64))) = (
                read_dataset_raw_bytes(&anchor_pos_ds),
                read_dataset_raw_bytes(&anchor_vel_ds),
            ) {
                for (pos, f) in ordered_files.iter().enumerate() {
                    if pos == anchor_pos {
                        continue;
                    }
                    let Ok(orb) = f.group(&format!("/science/{primary_band}/RSLC/metadata/orbit"))
                    else {
                        continue;
                    };
                    let Ok((ot, _, _)) = read_time_axis_aligned(&orb, "time", Some(ref_epoch_ns))
                    else {
                        continue;
                    };
                    let (Ok(p_ds), Ok(v_ds)) = (orb.dataset("position"), orb.dataset("velocity"))
                    else {
                        continue;
                    };
                    let (Ok((_, fp_bytes, ScalarKind::F64)), Ok((_, fv_bytes, ScalarKind::F64))) =
                        (read_dataset_raw_bytes(&p_ds), read_dataset_raw_bytes(&v_ds))
                    else {
                        continue;
                    };
                    for (ai, &ta) in anchor_t.iter().enumerate() {
                        for (bi, &tb) in ot.iter().enumerate() {
                            if (ta - tb).abs() <= ORBIT_DEDUP_DT_S {
                                let dp2 = (0..3)
                                    .map(|c| {
                                        let d = read_f64_elem(&ap_bytes, ai * 3 + c)
                                            - read_f64_elem(&fp_bytes, bi * 3 + c);
                                        d * d
                                    })
                                    .sum::<f64>();
                                let dp = dp2.sqrt();
                                if dp > ORBIT_MAX_POS_DIFF_M {
                                    return Err(NisarRslcConcatError::IncompatibleOrbit {
                                        reason: format!(
                                            "orbit position diff {dp:.3} m > {ORBIT_MAX_POS_DIFF_M} m at t={ta:.3} s in {}",
                                            frames[pos].granule_id
                                        ),
                                    });
                                }
                                let dv2 = (0..3)
                                    .map(|c| {
                                        let d = read_f64_elem(&av_bytes, ai * 3 + c)
                                            - read_f64_elem(&fv_bytes, bi * 3 + c);
                                        d * d
                                    })
                                    .sum::<f64>();
                                let dv = dv2.sqrt();
                                if dv > ORBIT_MAX_VEL_DIFF_MPS {
                                    return Err(NisarRslcConcatError::IncompatibleOrbit {
                                        reason: format!(
                                            "orbit velocity diff {dv:.4} m/s > {ORBIT_MAX_VEL_DIFF_MPS} m/s at t={ta:.3} s in {}",
                                            frames[pos].granule_id
                                        ),
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // 6. Partition frames into minimal covering azimuth envelope + contained (dominated) frames,
    //    then pre-compute strictly in-bounds overlap seam cuts and complex coherence / phase
    //    corrections BEFORE staging!
    let az_intervals: Vec<(usize, usize, bool, usize)> = frames
        .iter()
        .enumerate()
        .map(|(idx, f)| {
            let end = f.az_row_start.saturating_add(f.zt_aligned.len());
            (f.az_row_start, end, idx == anchor_pos, idx)
        })
        .collect();
    let (envelope, dominated) = select_azimuth_envelope(&az_intervals);
    debug_assert!(!envelope.is_empty());

    let mut seam_cuts: Vec<usize> = Vec::with_capacity(envelope.len().saturating_sub(1));
    for w in envelope.windows(2) {
        let left_idx = w[0];
        let right_idx = w[1];
        let left_start = frames[left_idx].az_row_start;
        let left_end = left_start
            .checked_add(frames[left_idx].zt_aligned.len())
            .ok_or_else(|| NisarRslcConcatError::NonContiguousFrames {
                reason: "left frame azimuth end overflow".to_owned(),
            })?;
        let right_start = frames[right_idx].az_row_start;
        let right_end = right_start
            .checked_add(frames[right_idx].zt_aligned.len())
            .ok_or_else(|| NisarRslcConcatError::NonContiguousFrames {
                reason: "right frame azimuth end overflow".to_owned(),
            })?;
        let ov_start = left_start.max(right_start);
        let ov_end = left_end.min(right_end);
        let cut = if ov_end > ov_start {
            ov_start + (ov_end - ov_start) / 2
        } else {
            right_start.min(left_end)
        };
        seam_cuts.push(cut.min(total_az));
    }

    let mut row_owner: Vec<usize> = vec![envelope[0]; total_az];
    for (r, slot) in row_owner.iter_mut().enumerate() {
        let mut chosen = envelope[0];
        for (pos, &cut) in seam_cuts.iter().enumerate() {
            if r >= cut {
                chosen = envelope[pos + 1];
            }
        }
        *slot = chosen;
    }

    // Build contiguous row-ownership ranges per envelope frame so every contained (dominated)
    // frame is verified against EVERY envelope frame that actually owns rows overlapping it.
    let mut env_owned_ranges: Vec<(usize, usize, usize)> = Vec::with_capacity(envelope.len());
    {
        let mut r = 0usize;
        while r < total_az {
            let ow = row_owner[r];
            let mut end = r + 1;
            while end < total_az && row_owner[end] == ow {
                end += 1;
            }
            env_owned_ranges.push((ow, r, end));
            r = end;
        }
    }

    let dominated_indices: Vec<usize> = dominated.iter().map(|&(d, _)| d).collect();

    let mut seam_stats: Vec<NisarRslcSeamStats> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    // Per-(freq, pol, frame_pos) constant phase rotation to apply (0.0 for anchor & real NISAR).
    let mut frame_phase_rot: BTreeMap<(String, String), Vec<f64>> = BTreeMap::new();

    for fp in &freq_plans {
        for pol in &fp.pols {
            let kind = fp.pol_kinds[pol];
            let ds_path = format!("/science/{primary_band}/RSLC/swaths/{}/{pol}", fp.name);
            let mut env_pair_dphi: Vec<f64> = vec![0.0; envelope.len().saturating_sub(1)];

            for seam_i in 0..envelope.len().saturating_sub(1) {
                let left_idx = envelope[seam_i];
                let right_idx = envelope[seam_i + 1];
                let left_start = frames[left_idx].az_row_start;
                let left_end = left_start.saturating_add(frames[left_idx].zt_aligned.len());
                let right_start = frames[right_idx].az_row_start;
                let right_end = right_start.saturating_add(frames[right_idx].zt_aligned.len());
                let ov_start = left_start.max(right_start);
                let ov_end = left_end.min(right_end);
                if ov_end <= ov_start {
                    continue;
                }
                let ov_lines = ov_end - ov_start;
                let left_col_start = fp.frame_col_starts[left_idx];
                let left_col_end = left_col_start.saturating_add(fp.frame_col_lens[left_idx]);
                let right_col_start = fp.frame_col_starts[right_idx];
                let right_col_end = right_col_start.saturating_add(fp.frame_col_lens[right_idx]);
                let ov_col_start = left_col_start.max(right_col_start);
                let ov_col_end = left_col_end.min(right_col_end);
                if ov_col_end <= ov_col_start {
                    continue;
                }
                let left_ds = ordered_files[left_idx]
                    .dataset(&ds_path)
                    .map_err(|e| NisarRslcConcatError::Io(format!("{ds_path}: {e}")))?;
                let right_ds = ordered_files[right_idx]
                    .dataset(&ds_path)
                    .map_err(|e| NisarRslcConcatError::Io(format!("{ds_path}: {e}")))?;
                let (sampled, coh, phase_diff, amp_ratio) = compute_overlap_coherence(
                    &left_ds,
                    &right_ds,
                    kind,
                    ov_start - left_start,
                    ov_start - right_start,
                    ov_lines,
                    ov_col_start - left_col_start,
                    ov_col_start - right_col_start,
                    ov_col_end - ov_col_start,
                )
                .map_err(NisarRslcConcatError::Io)?;

                let mut warn_msg = None;
                let mut applied_corr = 0.0;
                if sampled > 0 {
                    if coh < OVERLAP_MIN_COHERENCE {
                        return Err(NisarRslcConcatError::LowOverlapCoherence {
                            left_frame: frames[left_idx].frame_number,
                            right_frame: frames[right_idx].frame_number,
                            frequency: fp.name.clone(),
                            polarization: pol.clone(),
                            coherence: coh,
                            min_coherence: OVERLAP_MIN_COHERENCE,
                        });
                    }
                    if phase_diff.abs() > OVERLAP_PHASE_WARN_RAD {
                        let msg = format!(
                            "seam F{}-F{} {}/{pol}: |phase_diff|={:.4e} rad > {OVERLAP_PHASE_WARN_RAD} (coh={coh:.5}); applying constant phase offset",
                            frames[left_idx].frame_number, frames[right_idx].frame_number, fp.name, phase_diff
                        );
                        warnings.push(msg.clone());
                        warn_msg = Some(msg);
                        applied_corr = phase_diff;
                        // phase_diff = arg(left * conj(right)), so multiplying right by e^{+i*phase_diff} aligns right to left
                        env_pair_dphi[seam_i] = phase_diff;
                    }
                }
                seam_stats.push(NisarRslcSeamStats {
                    left_frame: frames[left_idx].frame_number,
                    right_frame: frames[right_idx].frame_number,
                    frequency: fp.name.clone(),
                    polarization: pol.clone(),
                    overlap_lines: ov_lines,
                    sampled_pixels: sampled,
                    complex_coherence: coh,
                    phase_diff_rad: phase_diff,
                    amp_ratio_right_over_left: amp_ratio,
                    cut_row_global: seam_cuts[seam_i],
                    phase_correction_applied_rad: applied_corr,
                    warning: warn_msg,
                });
            }

            // Propagate cumulative phase offset along the envelope anchored temporarily at env[0].
            let mut rots = vec![0.0_f64; frames.len()];
            for i in 1..envelope.len() {
                rots[envelope[i]] = rots[envelope[i - 1]] + env_pair_dphi[i - 1];
            }

            // Verify overlap consistency for every contained (dominated) frame against EVERY
            // envelope frame that owns rows overlapping it. Fail closed if a contained frame
            // has zero verified shared finite/non-zero overlap samples!
            for &(dom_idx, fallback_cover_idx) in &dominated {
                let dom_start = frames[dom_idx].az_row_start;
                let dom_end = dom_start.saturating_add(frames[dom_idx].zt_aligned.len());
                let dom_col_start = fp.frame_col_starts[dom_idx];
                let dom_col_end = dom_col_start.saturating_add(fp.frame_col_lens[dom_idx]);
                let dom_ds = ordered_files[dom_idx]
                    .dataset(&ds_path)
                    .map_err(|e| NisarRslcConcatError::Io(format!("{ds_path}: {e}")))?;

                let mut total_dom_sampled = 0usize;
                let mut best_align: Option<(usize, f64)> = None;
                let mut ref_owner_rot: Option<(u32, f64)> = None;
                let mut checked_any_owner = false;

                for &(ow_idx, ow_r0, ow_r1) in &env_owned_ranges {
                    let ov_start = ow_r0.max(dom_start);
                    let ov_end = ow_r1.min(dom_end);
                    if ov_end <= ov_start {
                        continue;
                    }
                    checked_any_owner = true;
                    let ov_lines = ov_end - ov_start;
                    let ow_start = frames[ow_idx].az_row_start;
                    let ow_col_start = fp.frame_col_starts[ow_idx];
                    let ow_col_end = ow_col_start.saturating_add(fp.frame_col_lens[ow_idx]);
                    let ov_col_start = ow_col_start.max(dom_col_start);
                    let ov_col_end = ow_col_end.min(dom_col_end);
                    let contributes_wing = dom_col_start < ow_col_start || dom_col_end > ow_col_end;
                    if ov_col_end <= ov_col_start {
                        if contributes_wing {
                            return Err(NisarRslcConcatError::IncompatibleSchema {
                                reason: format!(
                                    "contained frame F{} has zero shared slant-range overlap with owning frame F{} for {}/{pol}",
                                    frames[dom_idx].frame_number,
                                    frames[ow_idx].frame_number,
                                    fp.name
                                ),
                            });
                        }
                        continue;
                    }
                    let ow_ds = ordered_files[ow_idx]
                        .dataset(&ds_path)
                        .map_err(|e| NisarRslcConcatError::Io(format!("{ds_path}: {e}")))?;
                    let (sampled, coh, phase_diff, amp_ratio) = compute_overlap_coherence(
                        &ow_ds,
                        &dom_ds,
                        kind,
                        ov_start - ow_start,
                        ov_start - dom_start,
                        ov_lines,
                        ov_col_start - ow_col_start,
                        ov_col_start - dom_col_start,
                        ov_col_end - ov_col_start,
                    )
                    .map_err(NisarRslcConcatError::Io)?;

                    if sampled == 0 {
                        if contributes_wing {
                            return Err(NisarRslcConcatError::IncompatibleSchema {
                                reason: format!(
                                    "contained frame F{} has zero verified shared overlap samples with owning frame F{} for {}/{pol}",
                                    frames[dom_idx].frame_number,
                                    frames[ow_idx].frame_number,
                                    fp.name
                                ),
                            });
                        }
                        continue;
                    }
                    total_dom_sampled = total_dom_sampled.saturating_add(sampled);

                    if coh < OVERLAP_MIN_COHERENCE {
                        return Err(NisarRslcConcatError::LowOverlapCoherence {
                            left_frame: frames[ow_idx].frame_number,
                            right_frame: frames[dom_idx].frame_number,
                            frequency: fp.name.clone(),
                            polarization: pol.clone(),
                            coherence: coh,
                            min_coherence: OVERLAP_MIN_COHERENCE,
                        });
                    }
                    let mut warn_msg = None;
                    let mut applied_corr = 0.0;
                    if phase_diff.abs() > OVERLAP_PHASE_WARN_RAD {
                        let msg = format!(
                            "seam F{}-F{} {}/{pol}: contained overlap ({ov_lines} lines) |phase_diff|={:.4e} rad > {OVERLAP_PHASE_WARN_RAD} (coh={coh:.5}); applying constant phase offset",
                            frames[ow_idx].frame_number, frames[dom_idx].frame_number, fp.name, phase_diff
                        );
                        warnings.push(msg.clone());
                        warn_msg = Some(msg);
                        applied_corr = phase_diff;
                    }
                    let measured_target_rot = rots[ow_idx] + phase_diff;
                    if let Some((ref_frame_num, ref_rot)) = ref_owner_rot {
                        let raw_diff = measured_target_rot - ref_rot;
                        let wrapped = (raw_diff + std::f64::consts::PI)
                            .rem_euclid(2.0 * std::f64::consts::PI)
                            - std::f64::consts::PI;
                        if wrapped.abs() > CONTAINED_OWNER_PHASE_CONSISTENCY_TOL_RAD {
                            return Err(NisarRslcConcatError::IncompatibleSchema {
                                reason: format!(
                                    "contained frame F{} phase mismatch across owning frames F{ref_frame_num} and F{} for {}/{pol}: delta={wrapped:.4e} rad exceeds tolerance {CONTAINED_OWNER_PHASE_CONSISTENCY_TOL_RAD}",
                                    frames[dom_idx].frame_number,
                                    frames[ow_idx].frame_number,
                                    fp.name
                                ),
                            });
                        }
                    } else {
                        ref_owner_rot = Some((frames[ow_idx].frame_number, measured_target_rot));
                    }
                    if best_align.is_none_or(|(best_s, _)| sampled > best_s) {
                        let target_rot = if phase_diff.abs() > OVERLAP_PHASE_WARN_RAD {
                            measured_target_rot
                        } else {
                            rots[ow_idx]
                        };
                        best_align = Some((sampled, target_rot));
                    }
                    let cut_row_global = if dom_start > ow_start {
                        ov_end
                    } else {
                        ov_start
                    }
                    .min(total_az);
                    seam_stats.push(NisarRslcSeamStats {
                        left_frame: frames[ow_idx].frame_number,
                        right_frame: frames[dom_idx].frame_number,
                        frequency: fp.name.clone(),
                        polarization: pol.clone(),
                        overlap_lines: ov_lines,
                        sampled_pixels: sampled,
                        complex_coherence: coh,
                        phase_diff_rad: phase_diff,
                        amp_ratio_right_over_left: amp_ratio,
                        cut_row_global,
                        phase_correction_applied_rad: applied_corr,
                        warning: warn_msg,
                    });
                }

                if total_dom_sampled == 0 {
                    return Err(NisarRslcConcatError::IncompatibleSchema {
                        reason: format!(
                            "contained frame F{} has zero verified shared overlap samples with covering frame(s) (checked={checked_any_owner}) for {}/{pol}",
                            frames[dom_idx].frame_number, fp.name
                        ),
                    });
                }
                rots[dom_idx] = best_align
                    .map(|(_, rot)| rot)
                    .unwrap_or(rots[fallback_cover_idx]);
            }

            // Re-anchor strictly at `anchor_pos` so the primary anchor is always bit-exact (0.0 rad).
            let anchor_rot = rots[anchor_pos];
            if anchor_rot != 0.0 {
                for r in &mut rots {
                    *r -= anchor_rot;
                }
            }
            frame_phase_rot.insert((fp.name.clone(), pol.clone()), rots);
        }
    }

    // Check canonical naming & complete artifact identity BEFORE staging.
    let sorted_frames: Vec<u32> = frames.iter().map(|f| f.frame_number).collect();
    let frame_span_token = format_nisar_frame_span_token(&sorted_frames);
    let source_ids_sorted: Vec<String> = frames.iter().map(|f| f.granule_id.clone()).collect();
    let canonical_stem = canonical_nisar_concat_stem(&frames[0].granule_id, &sorted_frames);
    let default_filename = canonical_nisar_concat_filename(&frames[0].granule_id, &sorted_frames);
    let _ = default_filename;
    let az_end_global = frames
        .iter()
        .map(|f| f.zt_end)
        .fold(f64::NEG_INFINITY, f64::max);
    let source_file_digests: Vec<(u64, [u8; 32])> = entries
        .iter()
        .map(|(i, _, _)| sha256_file_streaming(&req.input_paths[*i]))
        .collect::<Result<Vec<_>, _>>()?;
    let concat_fp = compute_concat_identity(
        &primary_band,
        &source_ids_sorted,
        &sorted_frames,
        &source_file_digests,
        req.aoi_bbox_wgs84,
        &ref_epoch_units,
        t0,
        az_end_global,
        total_az,
        ref_dt,
        &freq_schema_fp,
    );
    let candidates = candidate_concat_paths(
        &req.output_dir,
        &canonical_stem,
        req.output_filename.as_deref(),
        &concat_fp,
    )?;
    let require_list_of_frequencies = ordered_files
        .iter()
        .any(|f| read_ident_string_list_non_empty(f, &primary_band, "listOfFrequencies"));
    let require_orbit = ordered_files.iter().any(|f| {
        f.group(&format!("/science/{primary_band}/RSLC/metadata/orbit"))
            .is_ok()
    });
    let require_attitude = ordered_files.iter().any(|f| {
        f.group(&format!("/science/{primary_band}/RSLC/metadata/attitude"))
            .is_ok()
    });
    let require_geolocation = ordered_files.iter().any(|f| {
        f.group(&format!(
            "/science/{primary_band}/RSLC/metadata/geolocationGrid"
        ))
        .is_ok()
    });
    let require_processing_information = ordered_files.iter().any(|f| {
        group_has_content(
            f,
            &format!("/science/{primary_band}/RSLC/metadata/processingInformation"),
        )
    });
    let require_calibration_information = ordered_files.iter().any(|f| {
        group_has_content(
            f,
            &format!("/science/{primary_band}/RSLC/metadata/calibrationInformation"),
        )
    });
    let reuse_expectations = ConcatOutputExpectations {
        band: primary_band.clone(),
        expected_az: total_az,
        require_list_of_frequencies,
        require_orbit,
        expected_orbit_epochs: None,
        require_attitude,
        expected_attitude_epochs: None,
        require_geolocation,
        expected_geo_shape: None,
        require_processing_information,
        require_calibration_information,
        expected_payload_sha256: None,
    };
    // If any candidate already holds the exact same eostage_concat_identity (binding
    // ordered constituent input file SHA-256 digests, granule IDs, AOI bbox, and
    // merged grid schema) AND passes verify_concat_output, reuse it cleanly;
    // otherwise skip it so we build a fresh verified staging file and promote via
    // no-clobber to a suffixed filename (never reusing or overwriting a stale or corrupt file).
    for (cand_path, cand_name, is_alt) in &candidates {
        if cand_path.exists() || cand_path.symlink_metadata().is_ok() {
            check_target_not_symlink(cand_path).map_err(NisarRslcConcatError::UnsafePath)?;
            if existing_file_matches_identity(cand_path, &concat_fp)
                && verify_regular_non_symlink(cand_path).is_ok()
            {
                if let Ok(summary) =
                    verify_concat_output(cand_path, &freq_plans, &reuse_expectations)
                {
                    let meta =
                        verify_regular_non_symlink(cand_path).map_err(NisarRslcConcatError::Io)?;
                    let mut freq_shapes_out = BTreeMap::new();
                    for fp in &freq_plans {
                        freq_shapes_out.insert(fp.name.clone(), [total_az, fp.merged_sr.len()]);
                    }
                    let bounding_polygon_wkt = read_ident_string(
                        &H5File::open(cand_path)
                            .map_err(|e| NisarRslcConcatError::Io(e.to_string()))?,
                        &primary_band,
                        "boundingPolygon",
                    )
                    .unwrap_or_default();
                    return Ok(NisarRslcConcatResult {
                        output_path: cand_path.clone(),
                        output_filename: cand_name.clone(),
                        output_bytes: meta.len(),
                        collision_renamed: *is_alt,
                        concat_fingerprint: concat_fp,
                        band: primary_band,
                        product_level: "RSLC".to_owned(),
                        frame_numbers: sorted_frames,
                        frame_span_token,
                        primary_anchor_frame: frames[anchor_pos].frame_number,
                        primary_anchor_granule_id: frames[anchor_pos].granule_id.clone(),
                        anchor_selection_reason: anchor_order.selection_reason,
                        reference_epoch_units: ref_epoch_units,
                        total_azimuth_lines: total_az,
                        frequency_shapes: freq_shapes_out,
                        bounding_polygon_wkt,
                        orbit_epochs: summary.orbit_epochs,
                        attitude_epochs: summary.attitude_epochs,
                        geolocation_grid_shape: summary.geo_shape,
                        datasets_concatenated: Vec::new(),
                        seam_stats,
                        warnings,
                    });
                }
            }
        }
    }

    // ========================================================================
    // ALL validation passed! Now allocate H5F_ACC_EXCL staging file.
    // ========================================================================
    let (tmp_path, dst_file) = create_hdf5_staging_excl(&req.output_dir, "nisar_rslc_concat")
        .map_err(NisarRslcConcatError::Io)?;
    let mut guard = PartGuard::new(tmp_path.clone());
    let mut datasets_concatenated: Vec<String> = Vec::new();
    let mut freq_shapes_out: BTreeMap<String, [usize; 2]> = BTreeMap::new();

    // 7. Write merged /science/{B}/RSLC/swaths/zeroDopplerTime + zeroDopplerTimeSpacing
    let mut merged_zt: Vec<f64> = Vec::with_capacity(total_az);
    for (r, &pos) in row_owner.iter().enumerate() {
        let local = r.saturating_sub(frames[pos].az_row_start);
        if local < frames[pos].zt_aligned.len() {
            merged_zt.push(frames[pos].zt_aligned[local]);
        } else {
            merged_zt.push(t0 + (r as f64) * ref_dt);
        }
    }
    let dst_root = dst_file
        .group(".")
        .map_err(|e| NisarRslcConcatError::Io(e.to_string()))?;
    let swaths_rel = format!("science/{primary_band}/RSLC/swaths");
    let dst_swaths = ensure_group_path(&dst_root, &swaths_rel).map_err(NisarRslcConcatError::Io)?;
    let anchor_swaths = ordered_files[anchor_pos]
        .group(&format!("/{swaths_rel}"))
        .map_err(|e| NisarRslcConcatError::Io(e.to_string()))?;
    let zt_src_ds = anchor_swaths
        .dataset("zeroDopplerTime")
        .map_err(|e| NisarRslcConcatError::Io(e.to_string()))?;
    write_f64_1d_with_source(&zt_src_ds, &dst_swaths, "zeroDopplerTime", &merged_zt)
        .map_err(NisarRslcConcatError::Io)?;
    let dst_zt_ds = dst_swaths
        .dataset("zeroDopplerTime")
        .map_err(|e| NisarRslcConcatError::Io(e.to_string()))?;
    write_str_attr(dst_zt_ds.id(), "units", &ref_epoch_units).map_err(NisarRslcConcatError::Io)?;
    let _ = set_dataset_as_dim_scale(&dst_zt_ds, "zeroDopplerTime");
    datasets_concatenated.push(format!("/{swaths_rel}/zeroDopplerTime"));

    if let Ok(dts_src) = anchor_swaths.dataset("zeroDopplerTimeSpacing") {
        let (_, b, _) = read_dataset_raw_bytes(&dts_src).map_err(NisarRslcConcatError::Io)?;
        write_dataset_raw_bytes(
            &dts_src,
            &dst_swaths,
            "zeroDopplerTimeSpacing",
            &[],
            &b,
            None,
        )
        .map_err(NisarRslcConcatError::Io)?;
    }

    // 8. Stream complex SLC layers, exception masks, validSamplesSubSwath{1..N}, and frequency metadata.
    for fp in &freq_plans {
        let freq_rel = format!("{swaths_rel}/{}", fp.name);
        let dst_fg = ensure_group_path(&dst_root, &freq_rel).map_err(NisarRslcConcatError::Io)?;
        let anchor_fg = ordered_files[anchor_pos]
            .group(&format!("/{freq_rel}"))
            .map_err(|e| NisarRslcConcatError::Io(e.to_string()))?;
        let out_cols = fp.merged_sr.len();
        freq_shapes_out.insert(fp.name.clone(), [total_az, out_cols]);

        // slantRange dimension scale
        let sr_src_ds = anchor_fg
            .dataset("slantRange")
            .map_err(|e| NisarRslcConcatError::Io(e.to_string()))?;
        write_f64_1d_with_source(&sr_src_ds, &dst_fg, "slantRange", &fp.merged_sr)
            .map_err(NisarRslcConcatError::Io)?;
        let dst_sr_ds = dst_fg
            .dataset("slantRange")
            .map_err(|e| NisarRslcConcatError::Io(e.to_string()))?;
        let _ = set_dataset_as_dim_scale(&dst_sr_ds, "slantRange");
        datasets_concatenated.push(format!("/{freq_rel}/slantRange"));

        // Stream each polarization in bounded 512-row strips
        for pol in &fp.pols {
            let kind = fp.pol_kinds[pol];
            let elem_size = kind.elem_size();
            let rots = &frame_phase_rot[&(fp.name.clone(), pol.clone())];
            let src_anchor_pol = anchor_fg
                .dataset(pol)
                .map_err(|e| NisarRslcConcatError::Io(e.to_string()))?;
            let dst_pol_did =
                create_2d_dataset_matching(&src_anchor_pol, &dst_fg, pol, total_az, out_cols, 4)
                    .map_err(NisarRslcConcatError::Io)?;

            let mut re_stats = WelfordStats::default();
            let mut im_stats = WelfordStats::default();

            // Write contiguous runs belonging to each owning frame
            let mut r = 0usize;
            while r < total_az {
                let owner = row_owner[r];
                let mut run_end = r + 1;
                while run_end < total_az && row_owner[run_end] == owner {
                    run_end += 1;
                }
                let src_pol = ordered_files[owner]
                    .dataset(&format!("/{freq_rel}/{pol}"))
                    .map_err(|e| NisarRslcConcatError::Io(e.to_string()))?;
                let col_start = fp.frame_col_starts[owner];
                let col_len = fp.frame_col_lens[owner];
                let dphi = rots[owner];
                let apply_rot = dphi.abs() > 1e-12;
                let (cos_p, sin_p) = (dphi.cos(), dphi.sin());

                let mut cur = r;
                let has_uncovered_cols =
                    col_start > 0 || col_start.saturating_add(col_len) < out_cols;
                while cur < run_end {
                    let n_rows = (run_end - cur).min(STREAM_STRIP_ROWS);
                    let local_start =
                        cur.checked_sub(frames[owner].az_row_start).ok_or_else(|| {
                            NisarRslcConcatError::Io(format!(
                                "row {cur} precedes owner frame {} start {}",
                                frames[owner].frame_number, frames[owner].az_row_start
                            ))
                        })?;
                    let owner_nrows = frames[owner].zt_aligned.len();
                    if local_start
                        .checked_add(n_rows)
                        .is_none_or(|e| e > owner_nrows)
                    {
                        return Err(NisarRslcConcatError::Io(format!(
                            "strip [{local_start}+{n_rows}] exceeds owner frame {} nrows {owner_nrows}",
                            frames[owner].frame_number
                        )));
                    }
                    let strip_src =
                        read_2d_rows_raw(&src_pol, local_start, n_rows, 0, col_len, elem_size)
                            .map_err(NisarRslcConcatError::Io)?;

                    let out_buf = if col_start == 0 && col_len == out_cols && !apply_rot {
                        strip_src
                    } else {
                        let total_strip_bytes = n_rows
                            .checked_mul(out_cols)
                            .and_then(|v| v.checked_mul(elem_size))
                            .ok_or_else(|| {
                                NisarRslcConcatError::Io("SLC strip byte size overflow".to_owned())
                            })?;
                        let mut buf = vec![0u8; total_strip_bytes];
                        for rr in 0..n_rows {
                            let s_off = rr * col_len * elem_size;
                            let d_off = (rr * out_cols + col_start) * elem_size;
                            buf[d_off..d_off + col_len * elem_size]
                                .copy_from_slice(&strip_src[s_off..s_off + col_len * elem_size]);
                            if apply_rot {
                                for c in 0..col_len {
                                    let idx = rr * out_cols + col_start + c;
                                    if let Some((re, im)) = read_complex_elem(&buf, idx, kind) {
                                        write_complex_elem_rotated(
                                            &mut buf, idx, kind, re, im, cos_p, sin_p,
                                        );
                                    }
                                }
                            }
                        }

                        // Fill any uncovered slant-range columns on rows covered by ANY contained
                        // (dominated) frame whose azimuth span intersects this strip — even when
                        // another envelope frame took ownership of those rows across a seam!
                        if has_uncovered_cols && !dominated_indices.is_empty() {
                            let strip_end = cur + n_rows;
                            let mut cuts: Vec<usize> = vec![cur, strip_end];
                            for &other_idx in &dominated_indices {
                                let of = &frames[other_idx];
                                let o_start = of.az_row_start;
                                let o_end = o_start.saturating_add(of.zt_aligned.len());
                                let r0 = o_start.max(cur);
                                let r1 = o_end.min(strip_end);
                                if r0 < r1 {
                                    cuts.push(r0);
                                    cuts.push(r1);
                                }
                            }
                            cuts.sort_unstable();
                            cuts.dedup();
                            let owner_span = (col_start, col_start + col_len);
                            for rw in cuts.windows(2) {
                                let sub_r0 = rw[0];
                                let sub_r1 = rw[1];
                                if sub_r0 >= sub_r1 {
                                    continue;
                                }
                                let sub_n = sub_r1 - sub_r0;
                                let wing_donors = compute_wing_donor_spans(
                                    sub_r0,
                                    sub_r1,
                                    owner_span,
                                    &frames,
                                    fp,
                                    &dominated_indices,
                                );
                                for (other_idx, fc0, fc1) in wing_donors {
                                    let of = &frames[other_idx];
                                    let o_start = of.az_row_start;
                                    let oc_start = fp.frame_col_starts[other_idx];
                                    let other_ds = ordered_files[other_idx]
                                        .dataset(&format!("/{freq_rel}/{pol}"))
                                        .map_err(|e| NisarRslcConcatError::Io(e.to_string()))?;
                                    let o_dphi = rots[other_idx];
                                    let o_rot = o_dphi.abs() > 1e-12;
                                    let (o_cos, o_sin) = (o_dphi.cos(), o_dphi.sin());
                                    let o_local_r = sub_r0 - o_start;
                                    let fc_len = fc1 - fc0;
                                    let fill_src = read_2d_rows_raw(
                                        &other_ds,
                                        o_local_r,
                                        sub_n,
                                        fc0 - oc_start,
                                        fc_len,
                                        elem_size,
                                    )
                                    .map_err(NisarRslcConcatError::Io)?;
                                    for sr in 0..sub_n {
                                        let dst_rr = (sub_r0 - cur) + sr;
                                        let s_off = sr * fc_len * elem_size;
                                        let d_off = (dst_rr * out_cols + fc0) * elem_size;
                                        buf[d_off..d_off + fc_len * elem_size].copy_from_slice(
                                            &fill_src[s_off..s_off + fc_len * elem_size],
                                        );
                                        if o_rot {
                                            for c in 0..fc_len {
                                                let idx = dst_rr * out_cols + fc0 + c;
                                                if let Some((re, im)) =
                                                    read_complex_elem(&buf, idx, kind)
                                                {
                                                    write_complex_elem_rotated(
                                                        &mut buf, idx, kind, re, im, o_cos, o_sin,
                                                    );
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        buf
                    };

                    // Sample Welford statistics (stride for huge real frames so stats stay fast)
                    let stat_stride = if total_az * out_cols > 10_000_000 {
                        64
                    } else {
                        1
                    };
                    let n_elems = n_rows * out_cols;
                    let mut idx = 0;
                    while idx < n_elems {
                        if let Some((re, im)) = read_complex_elem(&out_buf, idx, kind) {
                            re_stats.push(re);
                            im_stats.push(im);
                        }
                        idx += stat_stride;
                    }

                    if let Err(e) = write_2d_rows_raw(dst_pol_did, cur, n_rows, out_cols, &out_buf)
                    {
                        let _h5_lock = hdf5_sys::LOCK.lock();
                        unsafe {
                            H5Dclose(dst_pol_did);
                        }
                        return Err(NisarRslcConcatError::Io(e));
                    }
                    cur += n_rows;
                }
                r = run_end;
            }

            // Copy attributes outside LOCK, update stats, attach dim scales, close dataset.
            let attrs = src_anchor_pol.attr_names().unwrap_or_default();
            if !attrs.is_empty() {
                let _ = copy_object_attributes(src_anchor_pol.id(), dst_pol_did, &attrs, true);
            }
            if re_stats.count > 0 {
                let _ = write_f64_attr(dst_pol_did, "min_real_value", re_stats.min);
                let _ = write_f64_attr(dst_pol_did, "max_real_value", re_stats.max);
                let _ = write_f64_attr(dst_pol_did, "mean_real_value", re_stats.mean);
                let _ = write_f64_attr(dst_pol_did, "sample_stddev_real", re_stats.stddev());
                let _ = write_f64_attr(dst_pol_did, "min_imag_value", im_stats.min);
                let _ = write_f64_attr(dst_pol_did, "max_imag_value", im_stats.max);
                let _ = write_f64_attr(dst_pol_did, "mean_imag_value", im_stats.mean);
                let _ = write_f64_attr(dst_pol_did, "sample_stddev_imag", im_stats.stddev());
            }
            {
                let _h5_lock = hdf5_sys::LOCK.lock();
                unsafe {
                    H5Dclose(dst_pol_did);
                }
            }
            if let Ok(dst_pol_ds) = dst_fg.dataset(pol) {
                let _ = attach_dim_scale(
                    &dst_file,
                    &dst_pol_ds,
                    &format!("/{swaths_rel}/zeroDopplerTime"),
                    0,
                );
                let _ = attach_dim_scale(
                    &dst_file,
                    &dst_pol_ds,
                    &format!("/{freq_rel}/slantRange"),
                    1,
                );
            }
            datasets_concatenated.push(format!("/{freq_rel}/{pol}"));
        }

        // Stream inputDataExceptionMask using the validated native unsigned integer element size.
        if let Some(mask_dtype) = fp.exception_mask_dtype {
            let mask_elem_size = mask_dtype.elem_size;
            let src_anchor_m = anchor_fg
                .dataset("inputDataExceptionMask")
                .map_err(|e| NisarRslcConcatError::Io(e.to_string()))?;
            let mask_fill_bytes = read_explicit_fill_bytes(&src_anchor_m, mask_dtype.kind)
                .filter(|b| b.len() == mask_elem_size)
                .unwrap_or_else(|| vec![0u8; mask_elem_size]);
            let fill_is_zero = mask_fill_bytes.iter().all(|&b| b == 0);
            let dst_m_did = create_2d_dataset_matching(
                &src_anchor_m,
                &dst_fg,
                "inputDataExceptionMask",
                total_az,
                out_cols,
                4,
            )
            .map_err(NisarRslcConcatError::Io)?;
            let mut r = 0usize;
            while r < total_az {
                let owner = row_owner[r];
                let mut run_end = r + 1;
                while run_end < total_az && row_owner[run_end] == owner {
                    run_end += 1;
                }
                let src_m = ordered_files[owner]
                    .dataset(&format!("/{freq_rel}/inputDataExceptionMask"))
                    .map_err(|e| NisarRslcConcatError::Io(e.to_string()))?;
                let col_start = fp.frame_col_starts[owner];
                let col_len = fp.frame_col_lens[owner];
                let mut cur = r;
                let has_uncovered_cols =
                    col_start > 0 || col_start.saturating_add(col_len) < out_cols;
                while cur < run_end {
                    let n_rows = (run_end - cur).min(STREAM_STRIP_ROWS);
                    let local_start =
                        cur.checked_sub(frames[owner].az_row_start).ok_or_else(|| {
                            NisarRslcConcatError::Io(format!(
                                "mask row {cur} precedes owner frame {} start {}",
                                frames[owner].frame_number, frames[owner].az_row_start
                            ))
                        })?;
                    let owner_nrows = frames[owner].zt_aligned.len();
                    if local_start
                        .checked_add(n_rows)
                        .is_none_or(|e| e > owner_nrows)
                    {
                        return Err(NisarRslcConcatError::Io(format!(
                            "mask strip [{local_start}+{n_rows}] exceeds owner frame {} nrows {owner_nrows}",
                            frames[owner].frame_number
                        )));
                    }
                    let strip_src =
                        read_2d_rows_raw(&src_m, local_start, n_rows, 0, col_len, mask_elem_size)
                            .map_err(NisarRslcConcatError::Io)?;
                    let out_buf = if col_start == 0 && col_len == out_cols {
                        strip_src
                    } else {
                        let total_elems = n_rows.checked_mul(out_cols).ok_or_else(|| {
                            NisarRslcConcatError::Io(
                                "inputDataExceptionMask element count overflow".to_owned(),
                            )
                        })?;
                        let total_bytes =
                            total_elems.checked_mul(mask_elem_size).ok_or_else(|| {
                                NisarRslcConcatError::Io(
                                    "inputDataExceptionMask buffer byte size overflow".to_owned(),
                                )
                            })?;
                        let row_copy_bytes =
                            col_len.checked_mul(mask_elem_size).ok_or_else(|| {
                                NisarRslcConcatError::Io(
                                    "inputDataExceptionMask row copy size overflow".to_owned(),
                                )
                            })?;
                        let mut buf = if fill_is_zero {
                            vec![0u8; total_bytes]
                        } else {
                            let mut initialized = Vec::with_capacity(total_bytes);
                            for _ in 0..total_elems {
                                initialized.extend_from_slice(&mask_fill_bytes);
                            }
                            initialized
                        };
                        for rr in 0..n_rows {
                            let s_off = rr.checked_mul(row_copy_bytes).ok_or_else(|| {
                                NisarRslcConcatError::Io(
                                    "inputDataExceptionMask source offset overflow".to_owned(),
                                )
                            })?;
                            let d_off = rr
                                .checked_mul(out_cols)
                                .and_then(|v| v.checked_add(col_start))
                                .and_then(|v| v.checked_mul(mask_elem_size))
                                .ok_or_else(|| {
                                    NisarRslcConcatError::Io(
                                        "inputDataExceptionMask destination offset overflow"
                                            .to_owned(),
                                    )
                                })?;
                            buf[d_off..d_off + row_copy_bytes]
                                .copy_from_slice(&strip_src[s_off..s_off + row_copy_bytes]);
                        }
                        if has_uncovered_cols && !dominated_indices.is_empty() {
                            let strip_end = cur + n_rows;
                            let mut cuts: Vec<usize> = vec![cur, strip_end];
                            for &other_idx in &dominated_indices {
                                let of = &frames[other_idx];
                                let o_start = of.az_row_start;
                                let o_end = o_start.saturating_add(of.zt_aligned.len());
                                let r0 = o_start.max(cur);
                                let r1 = o_end.min(strip_end);
                                if r0 < r1 {
                                    cuts.push(r0);
                                    cuts.push(r1);
                                }
                            }
                            cuts.sort_unstable();
                            cuts.dedup();
                            let owner_span = (col_start, col_start + col_len);
                            for rw in cuts.windows(2) {
                                let sub_r0 = rw[0];
                                let sub_r1 = rw[1];
                                if sub_r0 >= sub_r1 {
                                    continue;
                                }
                                let sub_n = sub_r1 - sub_r0;
                                let wing_donors = compute_wing_donor_spans(
                                    sub_r0,
                                    sub_r1,
                                    owner_span,
                                    &frames,
                                    fp,
                                    &dominated_indices,
                                );
                                for (other_idx, fc0, fc1) in wing_donors {
                                    let of = &frames[other_idx];
                                    let o_start = of.az_row_start;
                                    let oc_start = fp.frame_col_starts[other_idx];
                                    let Ok(other_m) = ordered_files[other_idx]
                                        .dataset(&format!("/{freq_rel}/inputDataExceptionMask"))
                                    else {
                                        continue;
                                    };
                                    let o_local_r = sub_r0 - o_start;
                                    let fc_len = fc1 - fc0;
                                    let fill_bytes =
                                        fc_len.checked_mul(mask_elem_size).ok_or_else(|| {
                                            NisarRslcConcatError::Io(
                                                "mask fill byte size overflow".to_owned(),
                                            )
                                        })?;
                                    let fill_src = read_2d_rows_raw(
                                        &other_m,
                                        o_local_r,
                                        sub_n,
                                        fc0 - oc_start,
                                        fc_len,
                                        mask_elem_size,
                                    )
                                    .map_err(NisarRslcConcatError::Io)?;
                                    for sr in 0..sub_n {
                                        let dst_rr = (sub_r0 - cur) + sr;
                                        let s_off = sr * fill_bytes;
                                        let d_off = (dst_rr * out_cols + fc0) * mask_elem_size;
                                        buf[d_off..d_off + fill_bytes]
                                            .copy_from_slice(&fill_src[s_off..s_off + fill_bytes]);
                                    }
                                }
                            }
                        }
                        buf
                    };
                    if let Err(e) = write_2d_rows_raw(dst_m_did, cur, n_rows, out_cols, &out_buf) {
                        let _h5_lock = hdf5_sys::LOCK.lock();
                        unsafe {
                            H5Dclose(dst_m_did);
                        }
                        return Err(NisarRslcConcatError::Io(e));
                    }
                    cur += n_rows;
                }
                r = run_end;
            }
            let attrs = src_anchor_m.attr_names().unwrap_or_default();
            if !attrs.is_empty() {
                let _ = copy_object_attributes(src_anchor_m.id(), dst_m_did, &attrs, true);
            }
            {
                let _h5_lock = hdf5_sys::LOCK.lock();
                unsafe {
                    H5Dclose(dst_m_did);
                }
            }
            if let Ok(dst_m_ds) = dst_fg.dataset("inputDataExceptionMask") {
                let _ = attach_dim_scale(
                    &dst_file,
                    &dst_m_ds,
                    &format!("/{swaths_rel}/zeroDopplerTime"),
                    0,
                );
                let _ =
                    attach_dim_scale(&dst_file, &dst_m_ds, &format!("/{freq_rel}/slantRange"), 1);
            }
            datasets_concatenated.push(format!("/{freq_rel}/inputDataExceptionMask"));
        }

        // Merge validSamplesSubSwath{1..N}, shifting valid column indices by col_start.
        let mut max_subswaths = 0usize;
        for f in &ordered_files {
            if let Ok(g) = f.group(&format!("/{freq_rel}")) {
                if let Some(n) = try_read_scalar_i64(&g, "numberOfSubSwaths")
                    .map_err(|reason| NisarRslcConcatError::IncompatibleSchema { reason })?
                {
                    let n_usize = usize::try_from(n).map_err(|_| {
                        NisarRslcConcatError::IncompatibleSchema {
                            reason: format!("numberOfSubSwaths out of range ({n})"),
                        }
                    })?;
                    max_subswaths = max_subswaths.max(n_usize);
                }
            }
        }
        for s_idx in 1..=max_subswaths.max(1) {
            let name = format!("validSamplesSubSwath{s_idx}");
            if anchor_fg.dataset(&name).is_err() {
                continue;
            }
            let mut per_frame: Vec<Option<RawDatasetTriple>> =
                Vec::with_capacity(ordered_files.len());
            for f in &ordered_files {
                let item = f
                    .dataset(&format!("/{freq_rel}/{name}"))
                    .ok()
                    .and_then(|ds| read_dataset_raw_bytes(&ds).ok());
                per_frame.push(item);
            }
            let src_anchor_vs = anchor_fg
                .dataset(&name)
                .map_err(|e| NisarRslcConcatError::Io(e.to_string()))?;
            let kind = classify_dataset_scalar_kind(&src_anchor_vs).unwrap_or(ScalarKind::U32);
            let elem = kind.elem_size();
            let mut out_buf = vec![0u8; total_az * 2 * elem];
            for (r, &owner) in row_owner.iter().enumerate() {
                let local = r.saturating_sub(frames[owner].az_row_start);
                let shift = fp.frame_col_starts[owner] as u64;
                if let Some((ref sh, ref buf, fkind)) = per_frame[owner] {
                    if sh.len() == 2 && sh[1] == 2 && local < sh[0] {
                        let read_val = |col: usize| -> Result<i64, String> {
                            let off = (local * 2 + col) * fkind.elem_size();
                            match fkind {
                                ScalarKind::U32 => Ok(i64::from(u32::from_le_bytes(
                                    buf[off..off + 4]
                                        .try_into()
                                        .map_err(|_| "validSamples U32 slice".to_owned())?,
                                ))),
                                ScalarKind::I32 => Ok(i64::from(i32::from_le_bytes(
                                    buf[off..off + 4]
                                        .try_into()
                                        .map_err(|_| "validSamples I32 slice".to_owned())?,
                                ))),
                                ScalarKind::U64 => i64::try_from(u64::from_le_bytes(
                                    buf[off..off + 8]
                                        .try_into()
                                        .map_err(|_| "validSamples U64 slice".to_owned())?,
                                ))
                                .map_err(|_| "validSamples U64 exceeds i64".to_owned()),
                                ScalarKind::I64 => Ok(i64::from_le_bytes(
                                    buf[off..off + 8]
                                        .try_into()
                                        .map_err(|_| "validSamples I64 slice".to_owned())?,
                                )),
                                _ => Ok(0),
                            }
                        };
                        let mut v0 = read_val(0).map_err(|reason| {
                            NisarRslcConcatError::IncompatibleSchema { reason }
                        })?;
                        let mut v1 = read_val(1).map_err(|reason| {
                            NisarRslcConcatError::IncompatibleSchema { reason }
                        })?;
                        let shift_i64 = i64::try_from(shift).map_err(|_| {
                            NisarRslcConcatError::IncompatibleSchema {
                                reason: format!("validSamples column shift overflow: {shift}"),
                            }
                        })?;
                        if v0 >= 0 && v1 > v0 {
                            v0 = v0.checked_add(shift_i64).ok_or_else(|| {
                                NisarRslcConcatError::IncompatibleSchema {
                                    reason: format!(
                                        "validSamples start overflow: {v0} + {shift_i64}"
                                    ),
                                }
                            })?;
                            v1 = v1.checked_add(shift_i64).ok_or_else(|| {
                                NisarRslcConcatError::IncompatibleSchema {
                                    reason: format!(
                                        "validSamples end overflow: {v1} + {shift_i64}"
                                    ),
                                }
                            })?;
                        }
                        // Expand valid slant-range interval ONLY using the EXACT wing spans donated
                        // by each contained frame's SLC pixels; never let a later donor overwrite
                        // or bridge across an earlier donor's invalid/uncopied interior columns.
                        if !dominated_indices.is_empty() {
                            let ow_cs_u = fp.frame_col_starts[owner];
                            let ow_ce_u = ow_cs_u.saturating_add(fp.frame_col_lens[owner]);
                            let wing_donors = compute_wing_donor_spans(
                                r,
                                r + 1,
                                (ow_cs_u, ow_ce_u),
                                &frames,
                                fp,
                                &dominated_indices,
                            );
                            let mut intervals: Vec<(i64, i64)> = Vec::new();
                            let owner_interval = (v0 >= 0 && v1 > v0).then_some((v0, v1));
                            if let Some(iv) = owner_interval {
                                intervals.push(iv);
                            }
                            for (other_idx, fc0, fc1) in wing_donors {
                                let Some((ref osh, ref obuf, ofkind)) = per_frame[other_idx] else {
                                    continue;
                                };
                                let o_start = frames[other_idx].az_row_start;
                                let o_local = r - o_start;
                                if osh.len() != 2 || osh[1] != 2 || o_local >= osh[0] {
                                    continue;
                                }
                                let o_read = |col: usize| -> Result<i64, String> {
                                    let off = (o_local * 2 + col) * ofkind.elem_size();
                                    match ofkind {
                                        ScalarKind::U32 => Ok(i64::from(u32::from_le_bytes(
                                            obuf[off..off + 4]
                                                .try_into()
                                                .map_err(|_| "validSamples U32 slice".to_owned())?,
                                        ))),
                                        ScalarKind::I32 => Ok(i64::from(i32::from_le_bytes(
                                            obuf[off..off + 4]
                                                .try_into()
                                                .map_err(|_| "validSamples I32 slice".to_owned())?,
                                        ))),
                                        ScalarKind::U64 => i64::try_from(u64::from_le_bytes(
                                            obuf[off..off + 8]
                                                .try_into()
                                                .map_err(|_| "validSamples U64 slice".to_owned())?,
                                        ))
                                        .map_err(|_| "validSamples U64 exceeds i64".to_owned()),
                                        ScalarKind::I64 => Ok(i64::from_le_bytes(
                                            obuf[off..off + 8]
                                                .try_into()
                                                .map_err(|_| "validSamples I64 slice".to_owned())?,
                                        )),
                                        _ => Ok(0),
                                    }
                                };
                                let o_shift = i64::try_from(fp.frame_col_starts[other_idx])
                                    .map_err(|_| NisarRslcConcatError::IncompatibleSchema {
                                        reason: format!(
                                            "validSamples column shift overflow: {}",
                                            fp.frame_col_starts[other_idx]
                                        ),
                                    })?;
                                let ov0 = o_read(0).map_err(|reason| {
                                    NisarRslcConcatError::IncompatibleSchema { reason }
                                })?;
                                let ov1 = o_read(1).map_err(|reason| {
                                    NisarRslcConcatError::IncompatibleSchema { reason }
                                })?;
                                if ov0 >= 0 && ov1 > ov0 {
                                    let ov0_g = ov0.checked_add(o_shift).ok_or_else(|| {
                                        NisarRslcConcatError::IncompatibleSchema {
                                            reason: format!(
                                                "validSamples start overflow: {ov0} + {o_shift}"
                                            ),
                                        }
                                    })?;
                                    let ov1_g = ov1.checked_add(o_shift).ok_or_else(|| {
                                        NisarRslcConcatError::IncompatibleSchema {
                                            reason: format!(
                                                "validSamples end overflow: {ov1} + {o_shift}"
                                            ),
                                        }
                                    })?;
                                    let clip_s = ov0_g.max(i64::try_from(fc0).unwrap_or(ov0_g));
                                    let clip_e = ov1_g.min(i64::try_from(fc1).unwrap_or(ov1_g));
                                    if clip_e > clip_s {
                                        intervals.push((clip_s, clip_e));
                                    }
                                }
                            }
                            if !intervals.is_empty() {
                                intervals.sort_unstable_by_key(|&(s, e)| (s, e));
                                let mut merged: Vec<(i64, i64)> =
                                    Vec::with_capacity(intervals.len());
                                for (s, e) in intervals {
                                    if let Some(last) = merged.last_mut() {
                                        if s <= last.1 {
                                            last.1 = last.1.max(e);
                                            continue;
                                        }
                                    }
                                    merged.push((s, e));
                                }
                                if let Some((os, oe)) = owner_interval {
                                    if let Some(&(ms, me)) =
                                        merged.iter().find(|&&(s, e)| s <= os && e >= oe)
                                    {
                                        v0 = ms;
                                        v1 = me;
                                    }
                                } else if let Some(&(ms, me)) =
                                    merged.iter().max_by_key(|&&(s, e)| e - s)
                                {
                                    v0 = ms;
                                    v1 = me;
                                }
                            }
                        }
                        let write_val =
                            |dst: &mut [u8], col: usize, val: i64| -> Result<(), String> {
                                let off = (r * 2 + col) * elem;
                                match kind {
                                    ScalarKind::U32 => {
                                        let enc = u32::try_from(val).map_err(|_| {
                                            format!("validSamples out of u32 range: {val}")
                                        })?;
                                        dst[off..off + 4].copy_from_slice(&enc.to_le_bytes());
                                    }
                                    ScalarKind::I32 => {
                                        let enc = i32::try_from(val).map_err(|_| {
                                            format!("validSamples out of i32 range: {val}")
                                        })?;
                                        dst[off..off + 4].copy_from_slice(&enc.to_le_bytes());
                                    }
                                    ScalarKind::U64 => {
                                        let enc = u64::try_from(val).map_err(|_| {
                                            format!("validSamples out of u64 range: {val}")
                                        })?;
                                        dst[off..off + 8].copy_from_slice(&enc.to_le_bytes());
                                    }
                                    ScalarKind::I64 => {
                                        dst[off..off + 8].copy_from_slice(&val.to_le_bytes());
                                    }
                                    _ => {}
                                }
                                Ok(())
                            };
                        write_val(&mut out_buf, 0, v0).map_err(|reason| {
                            NisarRslcConcatError::IncompatibleSchema { reason }
                        })?;
                        write_val(&mut out_buf, 1, v1).map_err(|reason| {
                            NisarRslcConcatError::IncompatibleSchema { reason }
                        })?;
                    }
                }
            }
            write_dataset_raw_bytes(
                &src_anchor_vs,
                &dst_fg,
                &name,
                &[total_az, 2],
                &out_buf,
                None,
            )
            .map_err(NisarRslcConcatError::Io)?;
            datasets_concatenated.push(format!("/{freq_rel}/{name}"));
        }

        // Copy scalar frequency metadata & listOfPolarizations from anchor.
        for name in anchor_fg.member_names().unwrap_or_default() {
            if name == "slantRange"
                || name == "inputDataExceptionMask"
                || name.starts_with("validSamplesSubSwath")
                || fp.pols.iter().any(|p| p == &name)
            {
                continue;
            }
            if let Ok(ds) = anchor_fg.dataset(&name) {
                if name == "listOfPolarizations" {
                    let _ = write_fixed_ascii_list_with_source(&dst_fg, &name, &fp.pols, Some(&ds));
                } else if let Ok((s, b, _)) = read_dataset_raw_bytes(&ds) {
                    let _ = write_dataset_raw_bytes(&ds, &dst_fg, &name, &s, &b, None);
                } else if let Ok(s) = read_scalar_string(&ds) {
                    let _ = write_scalar_string_preserving_kind(&dst_fg, &name, &s);
                }
            }
        }
    }

    // 9. Merge metadata/orbit, metadata/attitude, geolocationGrid, processingInformation, calibrationInformation.
    let owned_files: Vec<H5File> = ordered_files.iter().map(|f| (*f).clone()).collect();
    let (orbit_epochs, orb_w) = merge_orbit_group(
        &owned_files,
        &primary_band,
        &dst_file,
        anchor_pos,
        ref_epoch_ns,
        &ref_epoch_units,
    )
    .map_err(NisarRslcConcatError::Io)?;
    datasets_concatenated.extend(orb_w);

    let (attitude_epochs, att_w) = merge_attitude_group(
        &owned_files,
        &primary_band,
        &dst_file,
        anchor_pos,
        ref_epoch_ns,
        &ref_epoch_units,
    )
    .map_err(NisarRslcConcatError::Io)?;
    datasets_concatenated.extend(att_w);

    let (geo_shape, geo_poly_wkt, geo_w) = merge_geolocation_grid(
        &owned_files,
        &primary_band,
        &dst_file,
        anchor_pos,
        ref_epoch_ns,
        &ref_epoch_units,
    )
    .map_err(|reason| {
        if let Some(rest) = reason.strip_prefix("INCOMPATIBLE_SCHEMA:") {
            NisarRslcConcatError::IncompatibleSchema {
                reason: rest.trim().to_owned(),
            }
        } else {
            NisarRslcConcatError::Io(reason)
        }
    })?;
    datasets_concatenated.extend(geo_w);

    let anchor_src_root = ordered_files[anchor_pos]
        .group(".")
        .map_err(|e| NisarRslcConcatError::Io(e.to_string()))?;
    let mut seen_meta_paths: HashSet<String> = HashSet::new();

    // processingInformation/algorithms & inputs from anchor
    for sub in ["algorithms", "inputs"] {
        let rel = format!("science/{primary_band}/RSLC/metadata/processingInformation/{sub}");
        let _ = copy_metadata_group_recursive(
            &anchor_src_root,
            &dst_root,
            &rel,
            "",
            &mut datasets_concatenated,
            &mut seen_meta_paths,
        );
    }
    // processingInformation/parameters (top-level + per-frequency LUTs)
    let param_rel =
        format!("science/{primary_band}/RSLC/metadata/processingInformation/parameters");
    let skip_freqs: Vec<&str> = freq_plans.iter().map(|f| f.name.as_str()).collect();
    let param_w = merge_2d_lut_group(
        &owned_files,
        &param_rel,
        &dst_file,
        anchor_pos,
        ref_epoch_ns,
        &ref_epoch_units,
        &skip_freqs,
    )
    .map_err(NisarRslcConcatError::Io)?;
    datasets_concatenated.extend(param_w);
    for fp in &freq_plans {
        let fp_rel = format!("{param_rel}/{}", fp.name);
        let fw = merge_2d_lut_group(
            &owned_files,
            &fp_rel,
            &dst_file,
            anchor_pos,
            ref_epoch_ns,
            &ref_epoch_units,
            &[],
        )
        .map_err(NisarRslcConcatError::Io)?;
        datasets_concatenated.extend(fw);
    }

    // calibrationInformation
    let cal_root_rel = format!("science/{primary_band}/RSLC/metadata/calibrationInformation");
    if let Ok(src_cal) = ordered_files[anchor_pos].group(&format!("/{cal_root_rel}")) {
        let dst_cal =
            ensure_group_path(&dst_root, &cal_root_rel).map_err(NisarRslcConcatError::Io)?;
        // Copy crosstalk from anchor
        if src_cal.group("crosstalk").is_ok() {
            let ct_rel = format!("{cal_root_rel}/crosstalk");
            let _ = copy_metadata_group_recursive(
                &anchor_src_root,
                &dst_root,
                &ct_rel,
                "",
                &mut datasets_concatenated,
                &mut seen_meta_paths,
            );
        }
        // Merge geometry 2D LUTs
        if src_cal.group("geometry").is_ok() {
            let gw = merge_2d_lut_group(
                &owned_files,
                &format!("{cal_root_rel}/geometry"),
                &dst_file,
                anchor_pos,
                ref_epoch_ns,
                &ref_epoch_units,
                &[],
            )
            .map_err(NisarRslcConcatError::Io)?;
            datasets_concatenated.extend(gw);
        }
        // Per-frequency calibration scalars + elevationAntennaPattern + noiseEquivalentBackscatter
        for fp in &freq_plans {
            let cf_rel = format!("{cal_root_rel}/{}", fp.name);
            let Ok(src_cf) = src_cal.group(&fp.name) else {
                continue;
            };
            let dst_cf = ensure_group_path(&dst_root, &cf_rel).map_err(NisarRslcConcatError::Io)?;
            for m in src_cf.member_names().unwrap_or_default() {
                if m == "elevationAntennaPattern" || m == "noiseEquivalentBackscatter" {
                    let mw = merge_2d_lut_group(
                        &owned_files,
                        &format!("{cf_rel}/{m}"),
                        &dst_file,
                        anchor_pos,
                        ref_epoch_ns,
                        &ref_epoch_units,
                        &[],
                    )
                    .map_err(NisarRslcConcatError::Io)?;
                    datasets_concatenated.extend(mw);
                } else if src_cf.group(&m).is_ok() {
                    let sub_rel = format!("{cf_rel}/{m}");
                    let _ = copy_metadata_group_recursive(
                        &anchor_src_root,
                        &dst_root,
                        &sub_rel,
                        "",
                        &mut datasets_concatenated,
                        &mut seen_meta_paths,
                    );
                } else if let Ok(ds) = src_cf.dataset(&m) {
                    if let Ok((s, b, _)) = read_dataset_raw_bytes(&ds) {
                        let _ = write_dataset_raw_bytes(&ds, &dst_cf, &m, &s, &b, None);
                    }
                }
            }
        }
        if let Ok(attrs) = src_cal.attr_names() {
            let _ = copy_object_attributes(src_cal.id(), dst_cal.id(), &attrs, false);
        }
    }

    // Optional RFI metadata from anchor
    let rfi_rel = format!("science/{primary_band}/RSLC/metadata/RFI");
    if ordered_files[anchor_pos]
        .group(&format!("/{rfi_rel}"))
        .is_ok()
    {
        let _ = copy_metadata_group_recursive(
            &anchor_src_root,
            &dst_root,
            &rfi_rel,
            "",
            &mut datasets_concatenated,
            &mut seen_meta_paths,
        );
    }

    // 10. Write merged /science/{B}/identification
    let ident_rel = format!("science/{primary_band}/identification");
    let src_ident = ordered_files[anchor_pos]
        .group(&format!("/{ident_rel}"))
        .map_err(|e| NisarRslcConcatError::Io(e.to_string()))?;
    let dst_ident = ensure_group_path(&dst_root, &ident_rel).map_err(NisarRslcConcatError::Io)?;
    let _ = copy_metadata_group_recursive(
        &anchor_src_root,
        &dst_root,
        &ident_rel,
        "",
        &mut Vec::new(),
        &mut seen_meta_paths,
    );

    let union_bbox = {
        let mut w = f64::INFINITY;
        let mut s = f64::INFINITY;
        let mut e = f64::NEG_INFINITY;
        let mut n = f64::NEG_INFINITY;
        let mut found = false;
        for f in &frames {
            if let Some(b) = f.bbox_wgs84 {
                w = w.min(b[0]);
                s = s.min(b[1]);
                e = e.max(b[2]);
                n = n.max(b[3]);
                found = true;
            }
        }
        if found {
            Some([w, s, e, n])
        } else {
            None
        }
    };
    // Ensure boundingPolygon encloses ALL contributing frames (including wider interior
    // contained-frame wings that may not lie on the outer perimeter corners of geolocationGrid).
    let bounding_polygon_wkt = match (geo_poly_wkt, union_bbox) {
        (Some(wkt), Some(ub)) => {
            if let Some(gb) = parse_wkt_bbox(&wkt) {
                const EPS: f64 = 1e-9;
                if gb[0] <= ub[0] + EPS
                    && gb[1] <= ub[1] + EPS
                    && gb[2] >= ub[2] - EPS
                    && gb[3] >= ub[3] - EPS
                {
                    wkt
                } else {
                    build_wkt_from_union_bbox([
                        gb[0].min(ub[0]),
                        gb[1].min(ub[1]),
                        gb[2].max(ub[2]),
                        gb[3].max(ub[3]),
                    ])
                }
            } else {
                wkt
            }
        }
        (Some(wkt), None) => wkt,
        (None, Some(ub)) => build_wkt_from_union_bbox(ub),
        (None, None) => "POLYGON ((0 0 0,1 0 0,1 1 0,0 1 0,0 0 0))".to_owned(),
    };

    let min_start_utc = frames
        .iter()
        .filter_map(|f| f.ident_start_utc.as_deref())
        .min()
        .map(ToOwned::to_owned);
    let max_end_utc = frames
        .iter()
        .filter_map(|f| f.ident_end_utc.as_deref())
        .max()
        .map(ToOwned::to_owned);
    let has_exc_or = frames
        .iter()
        .fold(0u8, |acc, f| acc | f.has_input_exception);
    let all_full = frames.iter().all(|f| f.is_full_frame);
    let freq_letters: Vec<String> = freq_plans
        .iter()
        .map(|fp| {
            fp.name
                .strip_prefix("frequency")
                .unwrap_or(&fp.name)
                .to_owned()
        })
        .collect();

    // Overwrite updated identification datasets safely (preserving original kind & attrs!).
    let replace_str_ds = |name: &str, val: &str, epsg_attr: Option<i64>| -> Result<(), String> {
        if dst_ident.dataset(name).is_ok() {
            write_scalar_string_preserving_kind(&dst_ident, name, val)?;
        } else {
            let ds = dst_ident
                .new_dataset::<VarLenUnicode>()
                .create(name)
                .map_err(|e| format!("create ident/{name}: {e}"))?;
            let vu: VarLenUnicode = val
                .parse()
                .map_err(|e| format!("varlen ident/{name}: {e}"))?;
            ds.write_scalar(&vu)
                .map_err(|e| format!("write ident/{name}: {e}"))?;
        }
        if let (Some(epsg), Ok(ds)) = (epsg_attr, dst_ident.dataset(name)) {
            let _ = write_i64_attr(ds.id(), "epsg", epsg);
        }
        Ok(())
    };
    replace_str_ds("granuleId", &canonical_stem, None).map_err(NisarRslcConcatError::Io)?;
    replace_str_ds("boundingPolygon", &bounding_polygon_wkt, Some(4326))
        .map_err(NisarRslcConcatError::Io)?;
    if let Some(ref s) = min_start_utc {
        replace_str_ds("zeroDopplerStartTime", s, None).map_err(NisarRslcConcatError::Io)?;
    }
    if let Some(ref e) = max_end_utc {
        replace_str_ds("zeroDopplerEndTime", e, None).map_err(NisarRslcConcatError::Io)?;
    }
    replace_str_ds("isFullFrame", if all_full { "True" } else { "False" }, None)
        .map_err(NisarRslcConcatError::Io)?;
    if dst_ident.dataset("hasInputDataException").is_ok() {
        let _ = dst_ident.unlink("hasInputDataException");
        let ds = dst_ident
            .new_dataset::<u8>()
            .create("hasInputDataException")
            .map_err(|e| NisarRslcConcatError::Io(e.to_string()))?;
        ds.write_scalar(&has_exc_or)
            .map_err(|e| NisarRslcConcatError::Io(e.to_string()))?;
    }
    if let Ok(src_lf) = src_ident.dataset("listOfFrequencies") {
        let _ = dst_ident.unlink("listOfFrequencies");
        let _ = write_fixed_ascii_list_with_source(
            &dst_ident,
            "listOfFrequencies",
            &freq_letters,
            Some(&src_lf),
        );
    }

    // Write mosaic/concat provenance datasets inside identification.
    let write_u32_vec = |name: &str, vals: &[u32]| -> Result<(), String> {
        let _ = dst_ident.unlink(name);
        let ds = dst_ident
            .new_dataset::<u32>()
            .shape([vals.len()])
            .create(name)
            .map_err(|e| format!("create {name}: {e}"))?;
        ds.write_raw(vals).map_err(|e| format!("write {name}: {e}"))
    };
    write_u32_vec("mosaicFrameNumbers", &sorted_frames).map_err(NisarRslcConcatError::Io)?;
    replace_str_ds("mosaicFrameSpan", &frame_span_token, None).map_err(NisarRslcConcatError::Io)?;
    replace_str_ds(
        "mosaicAnchorSelectionReason",
        &anchor_order.selection_reason,
        None,
    )
    .map_err(NisarRslcConcatError::Io)?;
    replace_str_ds("mosaicConcatFingerprint", &concat_fp, None)
        .map_err(NisarRslcConcatError::Io)?;
    replace_str_ds("eostage_concat_identity", &concat_fp, None)
        .map_err(NisarRslcConcatError::Io)?;
    {
        let _ = dst_ident.unlink("mosaicPrimaryAnchorFrame");
        let ds = dst_ident
            .new_dataset::<u32>()
            .create("mosaicPrimaryAnchorFrame")
            .map_err(|e| NisarRslcConcatError::Io(e.to_string()))?;
        ds.write_scalar(&frames[anchor_pos].frame_number)
            .map_err(|e| NisarRslcConcatError::Io(e.to_string()))?;
    }
    {
        let _ = dst_ident.unlink("mosaicSourceGranuleIds");
        let ds = dst_ident
            .new_dataset::<VarLenUnicode>()
            .shape([source_ids_sorted.len()])
            .create("mosaicSourceGranuleIds")
            .map_err(|e| NisarRslcConcatError::Io(e.to_string()))?;
        let vals: Vec<VarLenUnicode> = source_ids_sorted
            .iter()
            .filter_map(|s| s.parse().ok())
            .collect();
        if vals.len() == source_ids_sorted.len() {
            ds.write_raw(&vals)
                .map_err(|e| NisarRslcConcatError::Io(e.to_string()))?;
        }
    }
    let frame_count_u32 =
        u32::try_from(frames.len()).map_err(|_| NisarRslcConcatError::IncompatibleSchema {
            reason: format!("frame count {} exceeds u32", frames.len()),
        })?;
    let _ = write_u8_attr(dst_ident.id(), "eostageConcatSchemaVersion", 2);
    let _ = write_u32_attr(dst_ident.id(), "eostageConcatFrameCount", frame_count_u32);

    // Flush, compute deterministic SHA-256 over written payload & metadata, store it
    // on identification, then flush & close completely before deep readback verification.
    dst_file
        .flush()
        .map_err(|e| NisarRslcConcatError::Io(e.to_string()))?;
    let staged_payload_sha256 =
        compute_concat_payload_sha256_on_file(&dst_file, &primary_band, &freq_plans)?;
    write_str_attr(dst_ident.id(), PAYLOAD_SHA256_ATTR, &staged_payload_sha256)
        .map_err(NisarRslcConcatError::Io)?;
    dst_file
        .flush()
        .map_err(|e| NisarRslcConcatError::Io(e.to_string()))?;
    drop(dst_zt_ds);
    drop(dst_swaths);
    drop(dst_ident);
    drop(dst_root);
    drop(dst_file);

    // 11. Deep readback verification on the closed staging file (including payload SHA-256).
    let exact_expectations = ConcatOutputExpectations {
        band: primary_band.clone(),
        expected_az: total_az,
        require_list_of_frequencies,
        require_orbit: require_orbit || orbit_epochs > 0,
        expected_orbit_epochs: (orbit_epochs > 0).then_some(orbit_epochs),
        require_attitude: require_attitude || attitude_epochs > 0,
        expected_attitude_epochs: (attitude_epochs > 0).then_some(attitude_epochs),
        require_geolocation: require_geolocation || geo_shape.is_some(),
        expected_geo_shape: geo_shape,
        require_processing_information,
        require_calibration_information,
        expected_payload_sha256: Some(staged_payload_sha256),
    };
    let _staged_summary = verify_concat_output(&tmp_path, &freq_plans, &exact_expectations)?;

    // 12. Atomic no-clobber promotion to canonical (or collision-safe) target path.
    let meta = verify_regular_non_symlink(&tmp_path).map_err(NisarRslcConcatError::Io)?;
    let output_bytes = meta.len();
    if output_bytes == 0 {
        return Err(NisarRslcConcatError::VerificationFailed(
            "staging output file is empty".to_owned(),
        ));
    }
    let mut promoted: Option<(PathBuf, String, bool, u64)> = None;
    for (cand_path, cand_name, is_alt) in candidates {
        if cand_path.symlink_metadata().is_ok() {
            check_target_not_symlink(&cand_path).map_err(NisarRslcConcatError::UnsafePath)?;
            if existing_file_matches_identity(&cand_path, &concat_fp)
                && verify_concat_output(&cand_path, &freq_plans, &exact_expectations).is_ok()
            {
                let existing_meta =
                    verify_regular_non_symlink(&cand_path).map_err(NisarRslcConcatError::Io)?;
                promoted = Some((cand_path, cand_name, is_alt, existing_meta.len()));
                break;
            }
            continue;
        }
        match try_promote_no_clobber_once(&tmp_path, &cand_path)
            .map_err(NisarRslcConcatError::Io)?
        {
            NoClobberPromoteOutcome::Promoted => {
                guard.disarm();
                promoted = Some((cand_path, cand_name, is_alt, output_bytes));
                break;
            }
            NoClobberPromoteOutcome::TargetExists => {
                check_target_not_symlink(&cand_path).map_err(NisarRslcConcatError::UnsafePath)?;
                if existing_file_matches_identity(&cand_path, &concat_fp)
                    && verify_concat_output(&cand_path, &freq_plans, &exact_expectations).is_ok()
                {
                    let existing_meta =
                        verify_regular_non_symlink(&cand_path).map_err(NisarRslcConcatError::Io)?;
                    promoted = Some((cand_path, cand_name, is_alt, existing_meta.len()));
                    break;
                }
            }
        }
    }
    let (target_path, output_filename, collision_renamed, output_bytes) =
        promoted.ok_or_else(|| {
            NisarRslcConcatError::Io(
                "exhausted collision-safe no-clobber target filenames".to_owned(),
            )
        })?;

    Ok(NisarRslcConcatResult {
        output_path: target_path,
        output_filename,
        output_bytes,
        collision_renamed,
        concat_fingerprint: concat_fp,
        band: primary_band,
        product_level: "RSLC".to_owned(),
        frame_numbers: sorted_frames,
        frame_span_token,
        primary_anchor_frame: frames[anchor_pos].frame_number,
        primary_anchor_granule_id: frames[anchor_pos].granule_id.clone(),
        anchor_selection_reason: anchor_order.selection_reason,
        reference_epoch_units: ref_epoch_units,
        total_azimuth_lines: total_az,
        frequency_shapes: freq_shapes_out,
        bounding_polygon_wkt,
        orbit_epochs,
        attitude_epochs,
        geolocation_grid_shape: geo_shape,
        datasets_concatenated,
        seam_stats,
        warnings,
    })
}

fn verify_concat_output(
    path: &Path,
    freq_plans: &[FreqPlan],
    exp: &ConcatOutputExpectations,
) -> Result<VerifiedConcatSummary, NisarRslcConcatError> {
    let band = exp.band.as_str();
    let expected_az = exp.expected_az;
    let f = H5File::open(path).map_err(|e| {
        NisarRslcConcatError::VerificationFailed(format!("reopen candidate failed: {e}"))
    })?;

    // Identification checks (including required non-empty listOfFrequencies array)
    for required in [
        "granuleId",
        "zeroDopplerStartTime",
        "zeroDopplerEndTime",
        "boundingPolygon",
        "productType",
    ] {
        let v = read_ident_string(&f, band, required).unwrap_or_default();
        if v.is_empty() {
            return Err(NisarRslcConcatError::VerificationFailed(format!(
                "missing or empty identification/{required}"
            )));
        }
    }
    if exp.require_list_of_frequencies
        && !read_ident_string_list_non_empty(&f, band, "listOfFrequencies")
    {
        return Err(NisarRslcConcatError::VerificationFailed(
            "missing or empty identification/listOfFrequencies".to_owned(),
        ));
    }

    // Swaths zeroDopplerTime monotonic check
    let sw_grp = f
        .group(&format!("/science/{band}/RSLC/swaths"))
        .map_err(|e| NisarRslcConcatError::VerificationFailed(format!("swaths missing: {e}")))?;
    let zt = read_f64_1d(&sw_grp, "zeroDopplerTime")
        .map_err(NisarRslcConcatError::VerificationFailed)?;
    if zt.len() != expected_az {
        return Err(NisarRslcConcatError::VerificationFailed(format!(
            "zeroDopplerTime length {} != expected {expected_az}",
            zt.len()
        )));
    }
    validate_strict_monotonic_axis(&zt, "verify zeroDopplerTime")
        .map_err(NisarRslcConcatError::VerificationFailed)?;
    let zt_units = read_dataset_units(&sw_grp, "zeroDopplerTime").unwrap_or_default();
    if parse_seconds_since_epoch_ns(&zt_units).is_none() {
        return Err(NisarRslcConcatError::VerificationFailed(format!(
            "invalid or missing zeroDopplerTime units '{zt_units}'"
        )));
    }

    // Each frequency slantRange + complex polarization shapes & exact native dtype
    for fp in freq_plans {
        let fg = sw_grp
            .group(&fp.name)
            .map_err(|e| NisarRslcConcatError::VerificationFailed(format!("{}: {e}", fp.name)))?;
        let sr =
            read_f64_1d(&fg, "slantRange").map_err(NisarRslcConcatError::VerificationFailed)?;
        if sr.len() != fp.merged_sr.len() {
            return Err(NisarRslcConcatError::VerificationFailed(format!(
                "{}/slantRange len {} != {}",
                fp.name,
                sr.len(),
                fp.merged_sr.len()
            )));
        }
        validate_strict_monotonic_axis(&sr, "verify slantRange")
            .map_err(NisarRslcConcatError::VerificationFailed)?;
        for pol in &fp.pols {
            let ds = fg.dataset(pol).map_err(|e| {
                NisarRslcConcatError::VerificationFailed(format!("{}/{pol}: {e}", fp.name))
            })?;
            let sh = ds.shape();
            if sh != [expected_az, fp.merged_sr.len()] {
                return Err(NisarRslcConcatError::VerificationFailed(format!(
                    "{}/{pol} shape {sh:?} != [{expected_az}, {}]",
                    fp.name,
                    fp.merged_sr.len()
                )));
            }
            let actual_kind = classify_dataset_scalar_kind(&ds);
            if actual_kind != Some(fp.pol_kinds[pol]) {
                return Err(NisarRslcConcatError::VerificationFailed(format!(
                    "{}/{pol} dtype {actual_kind:?} != {:?}",
                    fp.name, fp.pol_kinds[pol]
                )));
            }
        }
    }

    // Orbit required/monotonic check
    let mut verified_orbit_epochs = 0usize;
    if exp.require_orbit || exp.expected_orbit_epochs.is_some() {
        let orb = f
            .group(&format!("/science/{band}/RSLC/metadata/orbit"))
            .map_err(|e| NisarRslcConcatError::VerificationFailed(format!("orbit missing: {e}")))?;
        let ot = read_f64_1d(&orb, "time").map_err(NisarRslcConcatError::VerificationFailed)?;
        if ot.is_empty() {
            return Err(NisarRslcConcatError::VerificationFailed(
                "orbit/time is empty".to_owned(),
            ));
        }
        if let Some(expected_len) = exp.expected_orbit_epochs {
            if ot.len() != expected_len {
                return Err(NisarRslcConcatError::VerificationFailed(format!(
                    "orbit/time len {} != {expected_len}",
                    ot.len()
                )));
            }
        }
        if ot.len() >= 2 {
            validate_strict_monotonic_axis(&ot, "verify orbit/time")
                .map_err(NisarRslcConcatError::VerificationFailed)?;
        }
        for vec_name in ["position", "velocity"] {
            let ds = orb.dataset(vec_name).map_err(|e| {
                NisarRslcConcatError::VerificationFailed(format!("orbit/{vec_name} missing: {e}"))
            })?;
            if ds.shape().first().copied() != Some(ot.len()) {
                return Err(NisarRslcConcatError::VerificationFailed(format!(
                    "orbit/{vec_name} shape {:?} != [{}, 3]",
                    ds.shape(),
                    ot.len()
                )));
            }
        }
        verified_orbit_epochs = ot.len();
    }

    // Attitude required/monotonic & quaternion continuity check
    let mut verified_attitude_epochs = 0usize;
    if exp.require_attitude || exp.expected_attitude_epochs.is_some() {
        let att = f
            .group(&format!("/science/{band}/RSLC/metadata/attitude"))
            .map_err(|e| {
                NisarRslcConcatError::VerificationFailed(format!("attitude missing: {e}"))
            })?;
        let at = read_f64_1d(&att, "time").map_err(NisarRslcConcatError::VerificationFailed)?;
        if at.is_empty() {
            return Err(NisarRslcConcatError::VerificationFailed(
                "attitude/time is empty".to_owned(),
            ));
        }
        if let Some(expected_len) = exp.expected_attitude_epochs {
            if at.len() != expected_len {
                return Err(NisarRslcConcatError::VerificationFailed(format!(
                    "attitude/time len {} != {expected_len}",
                    at.len()
                )));
            }
        }
        if at.len() >= 2 {
            validate_strict_monotonic_axis(&at, "verify attitude/time")
                .map_err(NisarRslcConcatError::VerificationFailed)?;
        }
        let qds = att.dataset("quaternions").map_err(|e| {
            NisarRslcConcatError::VerificationFailed(format!("attitude/quaternions missing: {e}"))
        })?;
        let (sh, qbytes, kind) =
            read_dataset_raw_bytes(&qds).map_err(NisarRslcConcatError::VerificationFailed)?;
        if sh.first().copied() != Some(at.len()) {
            return Err(NisarRslcConcatError::VerificationFailed(format!(
                "attitude/quaternions shape {sh:?} != [{}, 4]",
                at.len()
            )));
        }
        if kind == ScalarKind::F64 && sh.len() == 2 && sh[1] == 4 {
            for r in 1..sh[0] {
                let dot = (0..4)
                    .map(|c| {
                        read_f64_elem(&qbytes, (r - 1) * 4 + c) * read_f64_elem(&qbytes, r * 4 + c)
                    })
                    .sum::<f64>();
                if dot < -1e-6 {
                    return Err(NisarRslcConcatError::VerificationFailed(format!(
                        "quaternion hemisphere flip at row {r}: dot={dot:.6}"
                    )));
                }
            }
        }
        verified_attitude_epochs = at.len();
    }

    // GeolocationGrid required/monotonic & 3D shape check
    let mut verified_geo_shape: Option<[usize; 3]> = None;
    if exp.require_geolocation || exp.expected_geo_shape.is_some() {
        let geo = f
            .group(&format!("/science/{band}/RSLC/metadata/geolocationGrid"))
            .map_err(|e| {
                NisarRslcConcatError::VerificationFailed(format!("geolocationGrid missing: {e}"))
            })?;
        let gt = read_f64_1d(&geo, "zeroDopplerTime")
            .map_err(NisarRslcConcatError::VerificationFailed)?;
        if gt.is_empty() {
            return Err(NisarRslcConcatError::VerificationFailed(
                "geolocationGrid/zeroDopplerTime is empty".to_owned(),
            ));
        }
        if gt.len() >= 2 {
            validate_strict_monotonic_axis(&gt, "verify geolocationGrid/zeroDopplerTime")
                .map_err(NisarRslcConcatError::VerificationFailed)?;
        }
        for coord_name in ["coordinateX", "coordinateY"] {
            let coord = geo.dataset(coord_name).map_err(|e| {
                NisarRslcConcatError::VerificationFailed(format!(
                    "geolocationGrid/{coord_name} missing: {e}"
                ))
            })?;
            let coord_kind = classify_dataset_scalar_kind(&coord);
            if !matches!(coord_kind, Some(ScalarKind::F32 | ScalarKind::F64)) {
                return Err(NisarRslcConcatError::VerificationFailed(format!(
                    "geolocationGrid/{coord_name} has unsupported dtype {coord_kind:?}"
                )));
            }
            let coord_shape = coord.shape();
            if let Some([nh, ny, nx]) = exp.expected_geo_shape {
                if gt.len() != ny {
                    return Err(NisarRslcConcatError::VerificationFailed(format!(
                        "geolocationGrid/zeroDopplerTime len {} != {ny}",
                        gt.len()
                    )));
                }
                if coord_shape != [nh, ny, nx] {
                    return Err(NisarRslcConcatError::VerificationFailed(format!(
                        "geolocationGrid/{coord_name} shape {coord_shape:?} != [{nh}, {ny}, {nx}]"
                    )));
                }
                verified_geo_shape = Some([nh, ny, nx]);
            } else if coord_shape.len() == 3 && coord_shape[1] == gt.len() {
                if let Some(prev) = verified_geo_shape {
                    if coord_shape != prev {
                        return Err(NisarRslcConcatError::VerificationFailed(format!(
                            "geolocationGrid/{coord_name} shape {coord_shape:?} != {prev:?}"
                        )));
                    }
                } else {
                    verified_geo_shape = Some([coord_shape[0], coord_shape[1], coord_shape[2]]);
                }
            } else {
                return Err(NisarRslcConcatError::VerificationFailed(format!(
                    "geolocationGrid/{coord_name} shape {coord_shape:?} incompatible with time len {}",
                    gt.len()
                )));
            }
        }
    }

    // Required processingInformation & calibrationInformation metadata LUT groups
    if exp.require_processing_information
        && !group_has_content(
            &f,
            &format!("/science/{band}/RSLC/metadata/processingInformation"),
        )
    {
        return Err(NisarRslcConcatError::VerificationFailed(
            "missing or empty metadata/processingInformation".to_owned(),
        ));
    }
    if exp.require_calibration_information
        && !group_has_content(
            &f,
            &format!("/science/{band}/RSLC/metadata/calibrationInformation"),
        )
    {
        return Err(NisarRslcConcatError::VerificationFailed(
            "missing or empty metadata/calibrationInformation".to_owned(),
        ));
    }

    // Payload SHA-256 integrity check (catches single-byte corruption in same-shape/same-dtype files!)
    let ident_grp = f
        .group(&format!("/science/{band}/identification"))
        .map_err(|e| {
            NisarRslcConcatError::VerificationFailed(format!("identification missing: {e}"))
        })?;
    let stored_payload_sha =
        read_attr_string(&ident_grp, PAYLOAD_SHA256_ATTR).ok_or_else(|| {
            NisarRslcConcatError::VerificationFailed(format!(
                "missing identification/{PAYLOAD_SHA256_ATTR} attribute"
            ))
        })?;
    let actual_payload_sha = compute_concat_payload_sha256_on_file(&f, band, freq_plans)?;
    if stored_payload_sha != actual_payload_sha {
        return Err(NisarRslcConcatError::VerificationFailed(format!(
            "payload SHA-256 mismatch: stored {stored_payload_sha} != actual {actual_payload_sha}"
        )));
    }
    if let Some(ref expected_sha) = exp.expected_payload_sha256 {
        if actual_payload_sha != *expected_sha {
            return Err(NisarRslcConcatError::VerificationFailed(format!(
                "payload SHA-256 differs from staged output: {actual_payload_sha} != {expected_sha}"
            )));
        }
    }

    Ok(VerifiedConcatSummary {
        orbit_epochs: verified_orbit_epochs,
        attitude_epochs: verified_attitude_epochs,
        geo_shape: verified_geo_shape,
    })
}

#[cfg(any(test, feature = "offline-nisar-subset-test-support"))]
mod synth_fixture {
    use super::*;
    use hdf5_sys::h5t::{
        H5T_class_t, H5Tcreate, H5Tinsert, H5Tset_ebias, H5Tset_fields, H5Tset_precision,
        H5Tset_size, H5T_IEEE_F32LE, H5T_NATIVE_FLOAT,
    };

    pub(super) struct SynthFrameSpec<'a> {
        pub(super) path: PathBuf,
        pub(super) band: &'a str,
        pub(super) granule_id: &'a str,
        pub(super) frame_number: u32,
        pub(super) track: u32,
        pub(super) pass_dir: &'a str,
        pub(super) epoch_units: &'a str,
        pub(super) az_start_s: f64,
        pub(super) az_len: usize,
        pub(super) dt: f64,
        pub(super) sr_start_m: f64,
        pub(super) sr_len: usize,
        pub(super) dr: f64,
        pub(super) freqs: &'a [&'a str],
        pub(super) pols: &'a [&'a str],
        pub(super) use_complex32: bool,
        pub(super) phase_shift_rad: f64,
        pub(super) noise_amp: f64,
        pub(super) flip_quats: bool,
        pub(super) orbit_pos_offset_m: f64,
        pub(super) geo_sr_jitter_m: f64,
        pub(super) geo_bbox: [f64; 4],
        pub(super) center_freq_hz: f64,
        pub(super) range_bw_hz: f64,
        pub(super) valid_sample_range: [u32; 2],
        pub(super) has_exc_flag: u8,
        pub(super) ident_start_utc: &'a str,
        pub(super) ident_end_utc: &'a str,
    }

    pub(super) fn write_complex_2d_raw(
        group: &H5Group,
        name: &str,
        rows: usize,
        cols: usize,
        use_complex32: bool,
        data: &[u8],
    ) {
        let cname = CString::new(name).unwrap();
        let dims = [rows as u64, cols as u64];
        let _h5_lock = hdf5_sys::LOCK.lock();
        unsafe {
            let (tid, extra_f16) = if use_complex32 {
                let f16_tid = H5Tcopy(*H5T_IEEE_F32LE);
                assert!(f16_tid >= 0);
                assert!(H5Tset_fields(f16_tid, 15, 10, 5, 0, 10) >= 0);
                assert!(H5Tset_precision(f16_tid, 16) >= 0);
                assert!(H5Tset_size(f16_tid, 2) >= 0);
                assert!(H5Tset_ebias(f16_tid, 15) >= 0);
                let t = H5Tcreate(H5T_class_t::H5T_COMPOUND, 4);
                let r_name = CString::new("r").unwrap();
                let i_name = CString::new("i").unwrap();
                assert!(H5Tinsert(t, r_name.as_ptr(), 0, f16_tid) >= 0);
                assert!(H5Tinsert(t, i_name.as_ptr(), 2, f16_tid) >= 0);
                (t, Some(f16_tid))
            } else {
                let t = H5Tcreate(H5T_class_t::H5T_COMPOUND, 8);
                let r_name = CString::new("r").unwrap();
                let i_name = CString::new("i").unwrap();
                assert!(H5Tinsert(t, r_name.as_ptr(), 0, *H5T_NATIVE_FLOAT) >= 0);
                assert!(H5Tinsert(t, i_name.as_ptr(), 4, *H5T_NATIVE_FLOAT) >= 0);
                (t, None)
            };
            let sid = H5Screate_simple(2, dims.as_ptr(), dims.as_ptr());
            let did = H5Dcreate2(
                group.id(),
                cname.as_ptr(),
                tid,
                sid,
                H5P_DEFAULT,
                H5P_DEFAULT,
                H5P_DEFAULT,
            );
            assert!(did >= 0, "create {name} failed");
            let rc = H5Dwrite(
                did,
                tid,
                hdf5_sys::h5s::H5S_ALL,
                hdf5_sys::h5s::H5S_ALL,
                H5P_DEFAULT,
                data.as_ptr() as *const c_void,
            );
            assert!(rc >= 0, "write {name} failed");
            H5Dclose(did);
            H5Sclose(sid);
            H5Tclose(tid);
            if let Some(f16) = extra_f16 {
                H5Tclose(f16);
            }
        }
    }

    pub(super) fn write_synth_rslc(spec: &SynthFrameSpec<'_>) {
        let f = H5File::create(&spec.path).unwrap();
        let root = f.group(".").unwrap();

        // /science/{band}/identification
        let ident =
            ensure_group_path(&root, &format!("science/{}/identification", spec.band)).unwrap();
        for (k, v) in [
            ("productType", "RSLC"),
            ("granuleId", spec.granule_id),
            ("orbitPassDirection", spec.pass_dir),
            ("lookDirection", "Left"),
            ("zeroDopplerStartTime", spec.ident_start_utc),
            ("zeroDopplerEndTime", spec.ident_end_utc),
            ("isFullFrame", "True"),
            ("isGeocoded", "False"),
            ("boundingPolygon", &build_wkt_from_union_bbox(spec.geo_bbox)),
        ] {
            let ds = ident.new_dataset::<VarLenUnicode>().create(k).unwrap();
            ds.write_scalar(&v.parse::<VarLenUnicode>().unwrap())
                .unwrap();
        }
        ident
            .new_dataset::<u32>()
            .create("trackNumber")
            .unwrap()
            .write_scalar(&spec.track)
            .unwrap();
        ident
            .new_dataset::<u16>()
            .create("frameNumber")
            .unwrap()
            .write_scalar(&(spec.frame_number as u16))
            .unwrap();
        ident
            .new_dataset::<u8>()
            .create("hasInputDataException")
            .unwrap()
            .write_scalar(&spec.has_exc_flag)
            .unwrap();
        let freq_letters: Vec<VarLenUnicode> = spec
            .freqs
            .iter()
            .map(|fr| fr.strip_prefix("frequency").unwrap_or(fr).parse().unwrap())
            .collect();
        ident
            .new_dataset::<VarLenUnicode>()
            .shape([freq_letters.len()])
            .create("listOfFrequencies")
            .unwrap()
            .write_raw(&freq_letters)
            .unwrap();

        // /science/{band}/RSLC/swaths
        let sw_rel = format!("science/{}/RSLC/swaths", spec.band);
        let sw = ensure_group_path(&root, &sw_rel).unwrap();
        let zt: Vec<f64> = (0..spec.az_len)
            .map(|i| spec.az_start_s + (i as f64) * spec.dt)
            .collect();
        let zt_ds = sw
            .new_dataset::<f64>()
            .shape([zt.len()])
            .create("zeroDopplerTime")
            .unwrap();
        zt_ds.write_raw(&zt).unwrap();
        write_str_attr(zt_ds.id(), "units", spec.epoch_units).unwrap();
        sw.new_dataset::<f64>()
            .create("zeroDopplerTimeSpacing")
            .unwrap()
            .write_scalar(&spec.dt)
            .unwrap();

        // Common synthetic global scene signal keyed by absolute (t_abs, sr_m) so overlapping
        // frames share exact physical complex phase!
        let epoch_ns = parse_seconds_since_epoch_ns(spec.epoch_units).unwrap();
        let base_epoch_s = (epoch_ns as f64) * 1e-9;

        for &fr in spec.freqs {
            let fg = ensure_group_path(&root, &format!("{sw_rel}/{fr}")).unwrap();
            let sr: Vec<f64> = (0..spec.sr_len)
                .map(|c| spec.sr_start_m + (c as f64) * spec.dr)
                .collect();
            let sr_ds = fg
                .new_dataset::<f64>()
                .shape([sr.len()])
                .create("slantRange")
                .unwrap();
            sr_ds.write_raw(&sr).unwrap();
            write_str_attr(sr_ds.id(), "units", "meters").unwrap();
            fg.new_dataset::<f64>()
                .create("slantRangeSpacing")
                .unwrap()
                .write_scalar(&spec.dr)
                .unwrap();
            fg.new_dataset::<f64>()
                .create("processedCenterFrequency")
                .unwrap()
                .write_scalar(&spec.center_freq_hz)
                .unwrap();
            fg.new_dataset::<f64>()
                .create("processedRangeBandwidth")
                .unwrap()
                .write_scalar(&spec.range_bw_hz)
                .unwrap();
            fg.new_dataset::<u8>()
                .create("numberOfSubSwaths")
                .unwrap()
                .write_scalar(&1u8)
                .unwrap();

            let pol_vals: Vec<VarLenUnicode> =
                spec.pols.iter().map(|p| p.parse().unwrap()).collect();
            fg.new_dataset::<VarLenUnicode>()
                .shape([pol_vals.len()])
                .create("listOfPolarizations")
                .unwrap()
                .write_raw(&pol_vals)
                .unwrap();

            // validSamplesSubSwath1
            let mut vs = vec![0u32; spec.az_len * 2];
            for r in 0..spec.az_len {
                vs[r * 2] = spec.valid_sample_range[0];
                vs[r * 2 + 1] = spec.valid_sample_range[1];
            }
            fg.new_dataset::<u32>()
                .shape([spec.az_len, 2])
                .create("validSamplesSubSwath1")
                .unwrap()
                .write_raw(&vs)
                .unwrap();

            // inputDataExceptionMask
            let mask =
                vec![if spec.has_exc_flag != 0 { 2u16 } else { 0u16 }; spec.az_len * spec.sr_len];
            fg.new_dataset::<u16>()
                .shape([spec.az_len, spec.sr_len])
                .create("inputDataExceptionMask")
                .unwrap()
                .write_raw(&mask)
                .unwrap();

            for &pol in spec.pols {
                let pol_bias = if pol == "HV" { 0.37 } else { 0.0 };
                let elem_sz = if spec.use_complex32 { 4 } else { 8 };
                let mut raw = vec![0u8; spec.az_len * spec.sr_len * elem_sz];
                for (r, &zt_r) in zt.iter().enumerate().take(spec.az_len) {
                    let t_abs = base_epoch_s + zt_r;
                    for (c, &sr_m) in sr.iter().enumerate().take(spec.sr_len) {
                        // Deterministic smooth interferometric phase surface + localized bright scatterer
                        let phase =
                            0.4 * (t_abs * 17.3 + sr_m * 0.0013) + pol_bias - spec.phase_shift_rad;
                        let amp = 1.0 + 0.25 * (sr_m * 0.01).sin().abs();
                        let noise = spec.noise_amp
                            * (((r * 131 + c * 17 + spec.frame_number as usize * 7) % 19) as f64
                                - 9.0)
                            / 9.0;
                        let re = (amp + noise) * phase.cos();
                        let im = (amp + noise) * phase.sin();
                        let idx = r * spec.sr_len + c;
                        if spec.use_complex32 {
                            let off = idx * 4;
                            raw[off..off + 2]
                                .copy_from_slice(&f32_to_f16_bits(re as f32).to_le_bytes());
                            raw[off + 2..off + 4]
                                .copy_from_slice(&f32_to_f16_bits(im as f32).to_le_bytes());
                        } else {
                            let off = idx * 8;
                            raw[off..off + 4].copy_from_slice(&(re as f32).to_le_bytes());
                            raw[off + 4..off + 8].copy_from_slice(&(im as f32).to_le_bytes());
                        }
                    }
                }
                write_complex_2d_raw(&fg, pol, spec.az_len, spec.sr_len, spec.use_complex32, &raw);
            }
        }

        // /science/{band}/RSLC/metadata/orbit (snapped to 10 s UTC grid like real NISAR)
        let orb_rel = format!("science/{}/RSLC/metadata/orbit", spec.band);
        let orb = ensure_group_path(&root, &orb_rel).unwrap();
        let orb_t0 = (spec.az_start_s / 10.0).floor() * 10.0 - 10.0;
        let orb_t: Vec<f64> = (0..5).map(|i| orb_t0 + (i as f64) * 10.0).collect();
        let ot_ds = orb
            .new_dataset::<f64>()
            .shape([orb_t.len()])
            .create("time")
            .unwrap();
        ot_ds.write_raw(&orb_t).unwrap();
        write_str_attr(ot_ds.id(), "units", spec.epoch_units).unwrap();
        let mut pos = vec![0.0_f64; orb_t.len() * 3];
        let mut vel = vec![0.0_f64; orb_t.len() * 3];
        for (i, &ti) in orb_t.iter().enumerate() {
            let tabs = base_epoch_s + ti;
            pos[i * 3] = 7_000_000.0 + spec.orbit_pos_offset_m + (tabs * 1e-3).sin() * 100.0;
            pos[i * 3 + 1] = (tabs * 1e-2).cos() * 500.0;
            pos[i * 3 + 2] = tabs * 0.5;
            vel[i * 3] = 0.0;
            vel[i * 3 + 1] = 7500.0;
            vel[i * 3 + 2] = 100.0;
        }
        orb.new_dataset::<f64>()
            .shape([orb_t.len(), 3])
            .create("position")
            .unwrap()
            .write_raw(&pos)
            .unwrap();
        orb.new_dataset::<f64>()
            .shape([orb_t.len(), 3])
            .create("velocity")
            .unwrap()
            .write_raw(&vel)
            .unwrap();
        orb.new_dataset::<VarLenUnicode>()
            .create("orbitType")
            .unwrap()
            .write_scalar(&"MOE".parse::<VarLenUnicode>().unwrap())
            .unwrap();

        // /science/{band}/RSLC/metadata/attitude (optionally negate quaternions to test continuity fix)
        let att_rel = format!("science/{}/RSLC/metadata/attitude", spec.band);
        let att = ensure_group_path(&root, &att_rel).unwrap();
        let att_t: Vec<f64> = (0..6)
            .map(|i| spec.az_start_s - 5.0 + (i as f64) * 5.0)
            .collect();
        let at_ds = att
            .new_dataset::<f64>()
            .shape([att_t.len()])
            .create("time")
            .unwrap();
        at_ds.write_raw(&att_t).unwrap();
        write_str_attr(at_ds.id(), "units", spec.epoch_units).unwrap();
        let sign = if spec.flip_quats { -1.0 } else { 1.0 };
        let mut quats = vec![0.0_f64; att_t.len() * 4];
        let mut euler = vec![0.0_f64; att_t.len() * 3];
        for i in 0..att_t.len() {
            quats[i * 4] = sign * 0.99;
            quats[i * 4 + 1] = sign * 0.1;
            quats[i * 4 + 2] = sign * 0.05;
            quats[i * 4 + 3] = sign * 0.02;
            euler[i * 3] = 0.1;
            euler[i * 3 + 1] = 0.2;
            euler[i * 3 + 2] = 0.3;
        }
        att.new_dataset::<f64>()
            .shape([att_t.len(), 4])
            .create("quaternions")
            .unwrap()
            .write_raw(&quats)
            .unwrap();
        att.new_dataset::<f64>()
            .shape([att_t.len(), 3])
            .create("eulerAngles")
            .unwrap()
            .write_raw(&euler)
            .unwrap();

        // /science/{band}/RSLC/metadata/processingInformation/parameters
        let p_rel = format!(
            "science/{}/RSLC/metadata/processingInformation/parameters",
            spec.band
        );
        let pg = ensure_group_path(&root, &p_rel).unwrap();
        let pt: Vec<f64> = (0..4).map(|i| spec.az_start_s + (i as f64) * 1.0).collect();
        let psr: Vec<f64> = (0..4)
            .map(|c| spec.sr_start_m + (c as f64) * 100.0)
            .collect();
        let pt_ds = pg
            .new_dataset::<f64>()
            .shape([pt.len()])
            .create("zeroDopplerTime")
            .unwrap();
        pt_ds.write_raw(&pt).unwrap();
        write_str_attr(pt_ds.id(), "units", spec.epoch_units).unwrap();
        pg.new_dataset::<f64>()
            .shape([psr.len()])
            .create("slantRange")
            .unwrap()
            .write_raw(&psr)
            .unwrap();
        pg.new_dataset::<f32>()
            .shape([pt.len()])
            .create("referenceTerrainHeight")
            .unwrap()
            .write_raw(&vec![1500.0_f32; pt.len()])
            .unwrap();
        for &fr in spec.freqs {
            let pf = ensure_group_path(&root, &format!("{p_rel}/{fr}")).unwrap();
            let pft = pf
                .new_dataset::<f64>()
                .shape([pt.len()])
                .create("zeroDopplerTime")
                .unwrap();
            pft.write_raw(&pt).unwrap();
            write_str_attr(pft.id(), "units", spec.epoch_units).unwrap();
            pf.new_dataset::<f64>()
                .shape([psr.len()])
                .create("slantRange")
                .unwrap()
                .write_raw(&psr)
                .unwrap();
            pf.new_dataset::<f64>()
                .shape([pt.len(), psr.len()])
                .create("dopplerCentroid")
                .unwrap()
                .write_raw(&vec![945.0_f64; pt.len() * psr.len()])
                .unwrap();
            pf.new_dataset::<f64>()
                .shape([pt.len(), psr.len()])
                .create("fmRate")
                .unwrap()
                .write_raw(&vec![-1500.0_f64; pt.len() * psr.len()])
                .unwrap();
        }

        // /science/{band}/RSLC/metadata/geolocationGrid
        let geo_rel = format!("science/{}/RSLC/metadata/geolocationGrid", spec.band);
        let geo = ensure_group_path(&root, &geo_rel).unwrap();
        let heights = vec![0.0_f64, 1000.0_f64];
        let gny = 5usize;
        let gnx = 5usize;
        let gzt: Vec<f64> = (0..gny)
            .map(|i| spec.az_start_s + (i as f64) * 0.5)
            .collect();
        let gsr: Vec<f64> = (0..gnx)
            .map(|c| spec.sr_start_m + spec.geo_sr_jitter_m + (c as f64) * 500.0)
            .collect();
        geo.new_dataset::<f64>()
            .shape([heights.len()])
            .create("heightAboveEllipsoid")
            .unwrap()
            .write_raw(&heights)
            .unwrap();
        let gzt_ds = geo
            .new_dataset::<f64>()
            .shape([gny])
            .create("zeroDopplerTime")
            .unwrap();
        gzt_ds.write_raw(&gzt).unwrap();
        write_str_attr(gzt_ds.id(), "units", spec.epoch_units).unwrap();
        geo.new_dataset::<f64>()
            .shape([gnx])
            .create("slantRange")
            .unwrap()
            .write_raw(&gsr)
            .unwrap();
        geo.new_dataset::<i32>()
            .create("epsg")
            .unwrap()
            .write_scalar(&4326i32)
            .unwrap();
        let mut cx = vec![0.0_f64; heights.len() * gny * gnx];
        let mut cy = vec![0.0_f64; heights.len() * gny * gnx];
        for h in 0..heights.len() {
            for r in 0..gny {
                for c in 0..gnx {
                    let idx = (h * gny + r) * gnx + c;
                    cx[idx] = spec.geo_bbox[0]
                        + (c as f64) / ((gnx - 1) as f64) * (spec.geo_bbox[2] - spec.geo_bbox[0]);
                    cy[idx] = spec.geo_bbox[1]
                        + (r as f64) / ((gny - 1) as f64) * (spec.geo_bbox[3] - spec.geo_bbox[1]);
                }
            }
        }
        geo.new_dataset::<f64>()
            .shape([heights.len(), gny, gnx])
            .create("coordinateX")
            .unwrap()
            .write_raw(&cx)
            .unwrap();
        geo.new_dataset::<f64>()
            .shape([heights.len(), gny, gnx])
            .create("coordinateY")
            .unwrap()
            .write_raw(&cy)
            .unwrap();
        geo.new_dataset::<f32>()
            .shape([heights.len(), gny, gnx])
            .create("incidenceAngle")
            .unwrap()
            .write_raw(&vec![38.0_f32; heights.len() * gny * gnx])
            .unwrap();

        // /science/{band}/RSLC/metadata/calibrationInformation/geometry
        let cal_geo_rel = format!(
            "science/{}/RSLC/metadata/calibrationInformation/geometry",
            spec.band
        );
        let cg = ensure_group_path(&root, &cal_geo_rel).unwrap();
        let ct_ds = cg
            .new_dataset::<f64>()
            .shape([pt.len()])
            .create("zeroDopplerTime")
            .unwrap();
        ct_ds.write_raw(&pt).unwrap();
        write_str_attr(ct_ds.id(), "units", spec.epoch_units).unwrap();
        cg.new_dataset::<f64>()
            .shape([psr.len()])
            .create("slantRange")
            .unwrap()
            .write_raw(&psr)
            .unwrap();
        cg.new_dataset::<f32>()
            .shape([pt.len(), psr.len()])
            .create("beta0")
            .unwrap()
            .write_raw(&vec![1.0_f32; pt.len() * psr.len()])
            .unwrap();
        cg.new_dataset::<f32>()
            .shape([pt.len(), psr.len()])
            .create("sigma0")
            .unwrap()
            .write_raw(&vec![0.8_f32; pt.len() * psr.len()])
            .unwrap();
        cg.new_dataset::<f32>()
            .shape([pt.len(), psr.len()])
            .create("gamma0")
            .unwrap()
            .write_raw(&vec![0.9_f32; pt.len() * psr.len()])
            .unwrap();

        f.flush().unwrap();
    }
}

/// Dev/test-only helper creating a valid pair of overlapping same-pass synthetic
/// NISAR L1 RSLC HDF5 subset frames for cross-crate integration tests.
#[cfg(any(test, feature = "offline-nisar-subset-test-support"))]
pub fn write_synthetic_rslc_pair_for_test(
    out_dir: &Path,
    gid1: &str,
    frame1: u32,
    gid2: &str,
    frame2: u32,
    track: u32,
) -> (PathBuf, PathBuf) {
    let f1 = out_dir.join(format!("{gid1}_SUBSET.h5"));
    let f2 = out_dir.join(format!("{gid2}_SUBSET.h5"));
    let epoch = "seconds since 2026-12-13T00:00:00";
    synth_fixture::write_synth_rslc(&synth_fixture::SynthFrameSpec {
        path: f1.clone(),
        band: "LSAR",
        granule_id: gid1,
        frame_number: frame1,
        track,
        pass_dir: "Ascending",
        epoch_units: epoch,
        az_start_s: 100.0,
        az_len: 20,
        dt: 0.05,
        sr_start_m: 880_000.0,
        sr_len: 16,
        dr: 6.25,
        freqs: &["frequencyA"],
        pols: &["HH"],
        use_complex32: false,
        phase_shift_rad: 0.0,
        noise_amp: 0.0,
        flip_quats: false,
        orbit_pos_offset_m: 0.0,
        geo_sr_jitter_m: 0.0,
        geo_bbox: [94.0, 29.0, 95.0, 29.5],
        center_freq_hz: 1.257e9,
        range_bw_hz: 20e6,
        valid_sample_range: [0, 16],
        has_exc_flag: 0,
        ident_start_utc: "2026-12-13T00:01:40.000000000",
        ident_end_utc: "2026-12-13T00:01:40.950000000",
    });
    synth_fixture::write_synth_rslc(&synth_fixture::SynthFrameSpec {
        path: f2.clone(),
        band: "LSAR",
        granule_id: gid2,
        frame_number: frame2,
        track,
        pass_dir: "Ascending",
        epoch_units: epoch,
        az_start_s: 100.5,
        az_len: 20,
        dt: 0.05,
        sr_start_m: 880_000.0,
        sr_len: 16,
        dr: 6.25,
        freqs: &["frequencyA"],
        pols: &["HH"],
        use_complex32: false,
        phase_shift_rad: 0.0,
        noise_amp: 0.0,
        flip_quats: false,
        orbit_pos_offset_m: 0.0,
        geo_sr_jitter_m: 0.0,
        geo_bbox: [94.0, 29.5, 95.0, 30.0],
        center_freq_hz: 1.257e9,
        range_bw_hz: 20e6,
        valid_sample_range: [0, 16],
        has_exc_flag: 0,
        ident_start_utc: "2026-12-13T00:01:40.500000000",
        ident_end_utc: "2026-12-13T00:01:41.450000000",
    });
    (f1, f2)
}

#[cfg(test)]
mod tests {
    use super::synth_fixture::{write_complex_2d_raw, write_synth_rslc, SynthFrameSpec};
    use super::*;
    use std::fs;

    fn test_temp_dir(label: &str) -> PathBuf {
        let seq = CONCAT_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let nonce = unique_nonce_hex(label, seq);
        let dir = std::env::temp_dir().join(format!(
            "eostage_nisar_rslc_concat_{label}_{}_{seq}_{nonce}",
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

    fn gid_73() -> &'static str {
        "NISAR_L1_PR_RSLC_037_163_D_073_4005_DHDH_A_20261210T235950_20261211T000010_P05036_N_F_J_001"
    }
    fn gid_74() -> &'static str {
        "NISAR_L1_PR_RSLC_037_163_D_074_4005_DHDH_A_20261211T000005_20261211T000025_P05036_N_F_J_001"
    }
    fn gid_75() -> &'static str {
        "NISAR_L1_PR_RSLC_037_163_D_075_4005_DHDH_A_20261211T000020_20261211T000040_P05036_N_F_J_001"
    }

    #[test]
    fn epoch_parser_handles_fractional_seconds_and_rejects_bad_units() {
        let a = parse_seconds_since_epoch_ns("seconds since 2026-12-10T00:00:00").unwrap();
        let b =
            parse_seconds_since_epoch_ns("seconds since 2026-12-11T00:00:00.000000000").unwrap();
        assert_eq!(b - a, 86_400_i128 * 1_000_000_000);
        let c = parse_seconds_since_epoch_ns("seconds since 2026-12-10 00:00:00.5Z").unwrap();
        assert_eq!(c - a, 500_000_000);
        assert!(parse_seconds_since_epoch_ns("milliseconds since 2026-12-10T00:00:00").is_none());
        assert!(parse_seconds_since_epoch_ns("seconds since 2026-13-01T00:00:00").is_none());
        assert!(parse_seconds_since_epoch_ns("meters").is_none());
    }

    #[test]
    fn two_frame_complex64_concat_merges_luts_flips_quats_and_handles_reversed_pols() {
        let _lock = lock_hdf5_test();
        let dir = test_temp_dir("two_frame_c64");
        let f73 = dir.join("f73.h5");
        let f74 = dir.join("f74.h5");
        let dt = 0.05;
        // F73 starts at 23:59:59.0 (86399.0 s since 2026-12-10) with 40 lines -> ends 86400.95 (overlap 10 lines)
        write_synth_rslc(&SynthFrameSpec {
            path: f73.clone(),
            band: "LSAR",
            granule_id: gid_73(),
            frame_number: 73,
            track: 163,
            pass_dir: "Descending",
            epoch_units: "seconds since 2026-12-10T00:00:00",
            az_start_s: 86399.0,
            az_len: 40,
            dt,
            sr_start_m: 880_000.0,
            sr_len: 32,
            dr: 6.25,
            freqs: &["frequencyA", "frequencyB"],
            pols: &["HH", "HV"],
            use_complex32: false,
            phase_shift_rad: 0.0,
            noise_amp: 0.0,
            flip_quats: false,
            orbit_pos_offset_m: 0.0,
            geo_sr_jitter_m: 0.0,
            geo_bbox: [94.7, 29.7, 95.1, 30.1],
            center_freq_hz: 1.257e9,
            range_bw_hz: 20e6,
            valid_sample_range: [2, 30],
            has_exc_flag: 0,
            ident_start_utc: "2026-12-10T23:59:59.000000000",
            ident_end_utc: "2026-12-11T00:00:00.950000000",
        });
        // F74 uses next-day epoch (seconds since 2026-12-11T00:00:00), starts at 0.50s = 86400.50s -> 10 lines overlap
        // Also reversed polarization order ["HV", "HH"], flipped-sign quaternions, and 0.18m geolocation slantRange jitter!
        write_synth_rslc(&SynthFrameSpec {
            path: f74.clone(),
            band: "LSAR",
            granule_id: gid_74(),
            frame_number: 74,
            track: 163,
            pass_dir: "Descending",
            epoch_units: "seconds since 2026-12-11T00:00:00",
            az_start_s: 0.50,
            az_len: 40,
            dt,
            sr_start_m: 880_000.0,
            sr_len: 32,
            dr: 6.25,
            freqs: &["frequencyA", "frequencyB"],
            pols: &["HV", "HH"],
            use_complex32: false,
            phase_shift_rad: 0.0,
            noise_amp: 0.0,
            flip_quats: true,
            orbit_pos_offset_m: 0.0,
            geo_sr_jitter_m: 0.18,
            geo_bbox: [94.7, 29.3, 95.1, 29.8],
            center_freq_hz: 1.257e9,
            range_bw_hz: 20e6,
            valid_sample_range: [3, 29],
            has_exc_flag: 2,
            ident_start_utc: "2026-12-11T00:00:00.500000000",
            ident_end_utc: "2026-12-11T00:00:02.450000000",
        });

        let out_dir = dir.join("out");
        let res = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
            input_paths: vec![f74.clone(), f73.clone()], // intentionally unsorted
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![],
            source_granule_ids: vec![],
            // Asymmetric 70/30 AOI favoring F74!
            aoi_bbox_wgs84: Some([94.7, 29.3, 95.1, 29.75]),
            output_dir: out_dir.clone(),
            output_filename: None,
        })
        .expect("2-frame concat should succeed");

        assert_eq!(res.frame_numbers, vec![73, 74]);
        assert_eq!(res.frame_span_token, "F073-074");
        assert_eq!(res.primary_anchor_frame, 74);
        assert_eq!(res.anchor_selection_reason, "largest_aoi_overlap");
        assert_eq!(res.total_azimuth_lines, 70);
        assert!(!res.collision_renamed);
        assert!(res.output_filename.contains("_F073-074_"));
        assert!(res.output_filename.ends_with("_CONCAT_SUBSET.h5"));
        assert!(
            res.warnings.is_empty(),
            "exact aligned frames should emit no phase warnings"
        );
        assert!(res.seam_stats.iter().all(|s| s.complex_coherence > 0.9999));
        assert!(res.seam_stats.iter().all(|s| s.phase_diff_rad.abs() < 1e-5));

        let out_h5 = H5File::open(&res.output_path).unwrap();
        let ident = out_h5.group("/science/LSAR/identification").unwrap();
        assert_eq!(
            read_ident_i64(&out_h5, "LSAR", "hasInputDataException"),
            Some(2)
        );
        assert_eq!(
            read_ident_string(&out_h5, "LSAR", "zeroDopplerStartTime").as_deref(),
            Some("2026-12-10T23:59:59.000000000")
        );
        assert_eq!(
            read_ident_string(&out_h5, "LSAR", "zeroDopplerEndTime").as_deref(),
            Some("2026-12-11T00:00:02.450000000")
        );
        assert!(ident.dataset("mosaicFrameNumbers").is_ok());

        // Check merged attitude quaternions have strictly non-negative dot products!
        let att = out_h5
            .group("/science/LSAR/RSLC/metadata/attitude")
            .unwrap();
        let (_, qb, _) = read_dataset_raw_bytes(&att.dataset("quaternions").unwrap()).unwrap();
        let att_len = att.dataset("time").unwrap().shape()[0];
        for r in 1..att_len {
            let dot: f64 = (0..4)
                .map(|c| read_f64_elem(&qb, (r - 1) * 4 + c) * read_f64_elem(&qb, r * 4 + c))
                .sum();
            assert!(
                dot >= 0.9,
                "quaternion flip not corrected at row {r}: dot={dot}"
            );
        }

        // Check dopplerCentroid, fmRate, geolocationGrid, calibrationInformation merged
        let dop = out_h5
            .dataset("/science/LSAR/RSLC/metadata/processingInformation/parameters/frequencyA/dopplerCentroid")
            .unwrap();
        assert!(dop.shape()[0] >= 5);
        let fm = out_h5
            .dataset(
                "/science/LSAR/RSLC/metadata/processingInformation/parameters/frequencyA/fmRate",
            )
            .unwrap();
        assert_eq!(fm.shape(), dop.shape());
        let geo_cx = out_h5
            .dataset("/science/LSAR/RSLC/metadata/geolocationGrid/coordinateX")
            .unwrap();
        assert_eq!(geo_cx.shape()[0], 2);
        assert_eq!(geo_cx.shape()[2], 5);
        assert!(geo_cx.shape()[1] >= 6);
        let beta0 = out_h5
            .dataset("/science/LSAR/RSLC/metadata/calibrationInformation/geometry/beta0")
            .unwrap();
        assert!(beta0.shape()[0] >= 5);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn three_frame_complex32_phase_correction_and_range_union() {
        let _lock = lock_hdf5_test();
        let dir = test_temp_dir("three_frame_c32");
        let f73 = dir.join("f73.h5");
        let f74 = dir.join("f74.h5");
        let f75 = dir.join("f75.h5");
        let dt = 0.05;
        let epoch = "seconds since 2026-12-10T00:00:00";

        // 3 frames: F73 (rows 0..30), F74 (rows 20..50, phase shifted by 0.25 rad), F75 (rows 40..70, range shifted +4 cols)
        write_synth_rslc(&SynthFrameSpec {
            path: f73.clone(),
            band: "LSAR",
            granule_id: gid_73(),
            frame_number: 73,
            track: 163,
            pass_dir: "Descending",
            epoch_units: epoch,
            az_start_s: 100.0,
            az_len: 30,
            dt,
            sr_start_m: 880_000.0,
            sr_len: 28,
            dr: 6.25,
            freqs: &["frequencyA"],
            pols: &["HH"],
            use_complex32: true,
            phase_shift_rad: 0.0,
            noise_amp: 0.0,
            flip_quats: false,
            orbit_pos_offset_m: 0.0,
            geo_sr_jitter_m: 0.0,
            geo_bbox: [94.7, 29.8, 95.1, 30.2],
            center_freq_hz: 1.257e9,
            range_bw_hz: 20e6,
            valid_sample_range: [2, 26],
            has_exc_flag: 0,
            ident_start_utc: "2026-12-10T00:01:40.000000000",
            ident_end_utc: "2026-12-10T00:01:41.450000000",
        });
        write_synth_rslc(&SynthFrameSpec {
            path: f74.clone(),
            band: "LSAR",
            granule_id: gid_74(),
            frame_number: 74,
            track: 163,
            pass_dir: "Descending",
            epoch_units: epoch,
            az_start_s: 101.0,
            az_len: 30,
            dt,
            sr_start_m: 880_000.0,
            sr_len: 28,
            dr: 6.25,
            freqs: &["frequencyA"],
            pols: &["HH"],
            use_complex32: true,
            phase_shift_rad: 0.25,
            noise_amp: 0.0,
            flip_quats: false,
            orbit_pos_offset_m: 0.0,
            geo_sr_jitter_m: 0.0,
            geo_bbox: [94.7, 29.5, 95.1, 29.9],
            center_freq_hz: 1.257e9,
            range_bw_hz: 20e6,
            valid_sample_range: [2, 26],
            has_exc_flag: 0,
            ident_start_utc: "2026-12-10T00:01:41.000000000",
            ident_end_utc: "2026-12-10T00:01:42.450000000",
        });
        write_synth_rslc(&SynthFrameSpec {
            path: f75.clone(),
            band: "LSAR",
            granule_id: gid_75(),
            frame_number: 75,
            track: 163,
            pass_dir: "Descending",
            epoch_units: epoch,
            az_start_s: 102.0,
            az_len: 30,
            dt,
            sr_start_m: 880_025.0,
            sr_len: 28,
            dr: 6.25,
            freqs: &["frequencyA"],
            pols: &["HH"],
            use_complex32: true,
            phase_shift_rad: 0.0,
            noise_amp: 0.0,
            flip_quats: false,
            orbit_pos_offset_m: 0.0,
            geo_sr_jitter_m: 0.0,
            geo_bbox: [94.7, 29.2, 95.1, 29.6],
            center_freq_hz: 1.257e9,
            range_bw_hz: 20e6,
            valid_sample_range: [2, 26],
            has_exc_flag: 0,
            ident_start_utc: "2026-12-10T00:01:42.000000000",
            ident_end_utc: "2026-12-10T00:01:43.450000000",
        });

        let res = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
            input_paths: vec![f73, f74, f75],
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![],
            source_granule_ids: vec![],
            // Exact 50/50 tie across F73 & F75 (and F74) -> deterministic frame_asc tie-breaker chooses F73!
            aoi_bbox_wgs84: None,
            output_dir: dir.join("out"),
            output_filename: None,
        })
        .expect("3-frame complex32 concat should succeed");

        assert_eq!(res.frame_numbers, vec![73, 74, 75]);
        assert_eq!(res.frame_span_token, "F073-075");
        assert_eq!(res.primary_anchor_frame, 73);
        assert_eq!(res.total_azimuth_lines, 70);
        assert_eq!(res.frequency_shapes["frequencyA"], [70, 32]); // union 28 + 4 col shift
        assert!(!res.warnings.is_empty(), "phase shift should emit warning");

        let out_h5 = H5File::open(&res.output_path).unwrap();
        let hh = out_h5
            .dataset("/science/LSAR/RSLC/swaths/frequencyA/HH")
            .unwrap();
        assert_eq!(
            classify_dataset_scalar_kind(&hh),
            Some(ScalarKind::Complex32),
            "must preserve native complex32"
        );
        let vs = out_h5
            .dataset("/science/LSAR/RSLC/swaths/frequencyA/validSamplesSubSwath1")
            .unwrap();
        let vs_raw = vs.read_raw::<u32>().unwrap();
        // Last row belongs to F75 (col_shift = 4) -> [2+4, 26+4] = [6, 30]
        assert_eq!(vs_raw[69 * 2], 6);
        assert_eq!(vs_raw[69 * 2 + 1], 30);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn exact_50_50_tie_breaks_deterministically_by_frame_asc() {
        let _lock = lock_hdf5_test();
        let dir = test_temp_dir("tie_50_50");
        let f73 = dir.join("f73.h5");
        let f74 = dir.join("f74.h5");
        let epoch = "seconds since 2026-12-10T00:00:00";
        write_synth_rslc(&SynthFrameSpec {
            path: f73.clone(),
            band: "LSAR",
            granule_id: gid_73(),
            frame_number: 73,
            track: 163,
            pass_dir: "Descending",
            epoch_units: epoch,
            az_start_s: 100.0,
            az_len: 20,
            dt: 0.05,
            sr_start_m: 880_000.0,
            sr_len: 16,
            dr: 6.25,
            freqs: &["frequencyA"],
            pols: &["HH"],
            use_complex32: false,
            phase_shift_rad: 0.0,
            noise_amp: 0.0,
            flip_quats: false,
            orbit_pos_offset_m: 0.0,
            geo_sr_jitter_m: 0.0,
            geo_bbox: [94.0, 29.5, 95.0, 30.0],
            center_freq_hz: 1.257e9,
            range_bw_hz: 20e6,
            valid_sample_range: [0, 16],
            has_exc_flag: 0,
            ident_start_utc: "2026-12-10T00:01:40.000000000",
            ident_end_utc: "2026-12-10T00:01:40.950000000",
        });
        write_synth_rslc(&SynthFrameSpec {
            path: f74.clone(),
            band: "LSAR",
            granule_id: gid_74(),
            frame_number: 74,
            track: 163,
            pass_dir: "Descending",
            epoch_units: epoch,
            az_start_s: 100.5,
            az_len: 20,
            dt: 0.05,
            sr_start_m: 880_000.0,
            sr_len: 16,
            dr: 6.25,
            freqs: &["frequencyA"],
            pols: &["HH"],
            use_complex32: false,
            phase_shift_rad: 0.0,
            noise_amp: 0.0,
            flip_quats: false,
            orbit_pos_offset_m: 0.0,
            geo_sr_jitter_m: 0.0,
            geo_bbox: [94.0, 29.0, 95.0, 29.5],
            center_freq_hz: 1.257e9,
            range_bw_hz: 20e6,
            valid_sample_range: [0, 16],
            has_exc_flag: 0,
            ident_start_utc: "2026-12-10T00:01:40.500000000",
            ident_end_utc: "2026-12-10T00:01:41.450000000",
        });

        // Symmetrical 50/50 AOI around lat 29.5, passed in reverse order [f74, f73]
        let res = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
            input_paths: vec![f74, f73],
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: Some([94.2, 29.25, 94.8, 29.75]),
            output_dir: dir.join("out"),
            output_filename: None,
        })
        .expect("50/50 tie concat succeeds");
        assert_eq!(res.primary_anchor_frame, 73);
        assert_eq!(res.anchor_selection_reason, "tie_frame_number");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn fail_closed_on_incompatible_range_dt_phase_gap_orbit_and_zero_side_effects() {
        let _lock = lock_hdf5_test();
        let dir = test_temp_dir("fail_closed");
        let base = dir.join("base.h5");
        let epoch = "seconds since 2026-12-10T00:00:00";
        write_synth_rslc(&SynthFrameSpec {
            path: base.clone(),
            band: "LSAR",
            granule_id: gid_73(),
            frame_number: 73,
            track: 163,
            pass_dir: "Descending",
            epoch_units: epoch,
            az_start_s: 100.0,
            az_len: 20,
            dt: 0.05,
            sr_start_m: 880_000.0,
            sr_len: 16,
            dr: 6.25,
            freqs: &["frequencyA"],
            pols: &["HH"],
            use_complex32: false,
            phase_shift_rad: 0.0,
            noise_amp: 0.0,
            flip_quats: false,
            orbit_pos_offset_m: 0.0,
            geo_sr_jitter_m: 0.0,
            geo_bbox: [94.0, 29.5, 95.0, 30.0],
            center_freq_hz: 1.257e9,
            range_bw_hz: 20e6,
            valid_sample_range: [0, 16],
            has_exc_flag: 0,
            ident_start_utc: "2026-12-10T00:01:40.000000000",
            ident_end_utc: "2026-12-10T00:01:40.950000000",
        });

        let cases: Vec<(&str, SynthFrameSpec<'_>, &str)> = vec![
            (
                "bad_dr",
                SynthFrameSpec {
                    path: dir.join("bad_dr.h5"),
                    band: "LSAR",
                    granule_id: gid_74(),
                    frame_number: 74,
                    track: 163,
                    pass_dir: "Descending",
                    epoch_units: epoch,
                    az_start_s: 100.5,
                    az_len: 20,
                    dt: 0.05,
                    sr_start_m: 880_000.0,
                    sr_len: 16,
                    dr: 6.50,
                    freqs: &["frequencyA"],
                    pols: &["HH"],
                    use_complex32: false,
                    phase_shift_rad: 0.0,
                    noise_amp: 0.0,
                    flip_quats: false,
                    orbit_pos_offset_m: 0.0,
                    geo_sr_jitter_m: 0.0,
                    geo_bbox: [94.0, 29.0, 95.0, 29.5],
                    center_freq_hz: 1.257e9,
                    range_bw_hz: 20e6,
                    valid_sample_range: [0, 16],
                    has_exc_flag: 0,
                    ident_start_utc: "2026-12-10T00:01:40.500000000",
                    ident_end_utc: "2026-12-10T00:01:41.450000000",
                },
                "NISAR_RSLC_CONCAT_INCOMPATIBLE_RANGE_GRID",
            ),
            (
                "bad_dt",
                SynthFrameSpec {
                    path: dir.join("bad_dt.h5"),
                    band: "LSAR",
                    granule_id: gid_74(),
                    frame_number: 74,
                    track: 163,
                    pass_dir: "Descending",
                    epoch_units: epoch,
                    az_start_s: 100.5,
                    az_len: 20,
                    dt: 0.0501,
                    sr_start_m: 880_000.0,
                    sr_len: 16,
                    dr: 6.25,
                    freqs: &["frequencyA"],
                    pols: &["HH"],
                    use_complex32: false,
                    phase_shift_rad: 0.0,
                    noise_amp: 0.0,
                    flip_quats: false,
                    orbit_pos_offset_m: 0.0,
                    geo_sr_jitter_m: 0.0,
                    geo_bbox: [94.0, 29.0, 95.0, 29.5],
                    center_freq_hz: 1.257e9,
                    range_bw_hz: 20e6,
                    valid_sample_range: [0, 16],
                    has_exc_flag: 0,
                    ident_start_utc: "2026-12-10T00:01:40.500000000",
                    ident_end_utc: "2026-12-10T00:01:41.450000000",
                },
                "NISAR_RSLC_CONCAT_INCOMPATIBLE_AZIMUTH_SPACING",
            ),
            (
                "bad_phase",
                SynthFrameSpec {
                    path: dir.join("bad_phase.h5"),
                    band: "LSAR",
                    granule_id: gid_74(),
                    frame_number: 74,
                    track: 163,
                    pass_dir: "Descending",
                    epoch_units: epoch,
                    az_start_s: 100.515,
                    az_len: 20,
                    dt: 0.05,
                    sr_start_m: 880_000.0,
                    sr_len: 16,
                    dr: 6.25,
                    freqs: &["frequencyA"],
                    pols: &["HH"],
                    use_complex32: false,
                    phase_shift_rad: 0.0,
                    noise_amp: 0.0,
                    flip_quats: false,
                    orbit_pos_offset_m: 0.0,
                    geo_sr_jitter_m: 0.0,
                    geo_bbox: [94.0, 29.0, 95.0, 29.5],
                    center_freq_hz: 1.257e9,
                    range_bw_hz: 20e6,
                    valid_sample_range: [0, 16],
                    has_exc_flag: 0,
                    ident_start_utc: "2026-12-10T00:01:40.515000000",
                    ident_end_utc: "2026-12-10T00:01:41.465000000",
                },
                "NISAR_RSLC_CONCAT_INCOMPATIBLE_AZIMUTH_PHASE",
            ),
            (
                "az_gap",
                SynthFrameSpec {
                    path: dir.join("az_gap.h5"),
                    band: "LSAR",
                    granule_id: gid_74(),
                    frame_number: 74,
                    track: 163,
                    pass_dir: "Descending",
                    epoch_units: epoch,
                    az_start_s: 105.0,
                    az_len: 20,
                    dt: 0.05,
                    sr_start_m: 880_000.0,
                    sr_len: 16,
                    dr: 6.25,
                    freqs: &["frequencyA"],
                    pols: &["HH"],
                    use_complex32: false,
                    phase_shift_rad: 0.0,
                    noise_amp: 0.0,
                    flip_quats: false,
                    orbit_pos_offset_m: 0.0,
                    geo_sr_jitter_m: 0.0,
                    geo_bbox: [94.0, 29.0, 95.0, 29.5],
                    center_freq_hz: 1.257e9,
                    range_bw_hz: 20e6,
                    valid_sample_range: [0, 16],
                    has_exc_flag: 0,
                    ident_start_utc: "2026-12-10T00:01:45.000000000",
                    ident_end_utc: "2026-12-10T00:01:45.950000000",
                },
                "NISAR_RSLC_CONCAT_AZIMUTH_GAP",
            ),
            (
                "bad_orbit",
                SynthFrameSpec {
                    path: dir.join("bad_orbit.h5"),
                    band: "LSAR",
                    granule_id: gid_74(),
                    frame_number: 74,
                    track: 163,
                    pass_dir: "Descending",
                    epoch_units: epoch,
                    az_start_s: 100.5,
                    az_len: 20,
                    dt: 0.05,
                    sr_start_m: 880_000.0,
                    sr_len: 16,
                    dr: 6.25,
                    freqs: &["frequencyA"],
                    pols: &["HH"],
                    use_complex32: false,
                    phase_shift_rad: 0.0,
                    noise_amp: 0.0,
                    flip_quats: false,
                    orbit_pos_offset_m: 50.0,
                    geo_sr_jitter_m: 0.0,
                    geo_bbox: [94.0, 29.0, 95.0, 29.5],
                    center_freq_hz: 1.257e9,
                    range_bw_hz: 20e6,
                    valid_sample_range: [0, 16],
                    has_exc_flag: 0,
                    ident_start_utc: "2026-12-10T00:01:40.500000000",
                    ident_end_utc: "2026-12-10T00:01:41.450000000",
                },
                "NISAR_RSLC_CONCAT_INCOMPATIBLE_ORBIT",
            ),
            (
                "frame_gap",
                SynthFrameSpec {
                    path: dir.join("frame_gap.h5"),
                    band: "LSAR",
                    granule_id: gid_75(),
                    frame_number: 75,
                    track: 163,
                    pass_dir: "Descending",
                    epoch_units: epoch,
                    az_start_s: 100.5,
                    az_len: 20,
                    dt: 0.05,
                    sr_start_m: 880_000.0,
                    sr_len: 16,
                    dr: 6.25,
                    freqs: &["frequencyA"],
                    pols: &["HH"],
                    use_complex32: false,
                    phase_shift_rad: 0.0,
                    noise_amp: 0.0,
                    flip_quats: false,
                    orbit_pos_offset_m: 0.0,
                    geo_sr_jitter_m: 0.0,
                    geo_bbox: [94.0, 29.0, 95.0, 29.5],
                    center_freq_hz: 1.257e9,
                    range_bw_hz: 20e6,
                    valid_sample_range: [0, 16],
                    has_exc_flag: 0,
                    ident_start_utc: "2026-12-10T00:01:40.500000000",
                    ident_end_utc: "2026-12-10T00:01:41.450000000",
                },
                "NISAR_RSLC_CONCAT_NON_CONTIGUOUS_FRAMES",
            ),
            (
                "dtype_mismatch",
                SynthFrameSpec {
                    path: dir.join("dtype_mismatch.h5"),
                    band: "LSAR",
                    granule_id: gid_74(),
                    frame_number: 74,
                    track: 163,
                    pass_dir: "Descending",
                    epoch_units: epoch,
                    az_start_s: 100.5,
                    az_len: 20,
                    dt: 0.05,
                    sr_start_m: 880_000.0,
                    sr_len: 16,
                    dr: 6.25,
                    freqs: &["frequencyA"],
                    pols: &["HH"],
                    use_complex32: true,
                    phase_shift_rad: 0.0,
                    noise_amp: 0.0,
                    flip_quats: false,
                    orbit_pos_offset_m: 0.0,
                    geo_sr_jitter_m: 0.0,
                    geo_bbox: [94.0, 29.0, 95.0, 29.5],
                    center_freq_hz: 1.257e9,
                    range_bw_hz: 20e6,
                    valid_sample_range: [0, 16],
                    has_exc_flag: 0,
                    ident_start_utc: "2026-12-10T00:01:40.500000000",
                    ident_end_utc: "2026-12-10T00:01:41.450000000",
                },
                "NISAR_RSLC_CONCAT_INCOMPATIBLE_SCHEMA",
            ),
        ];

        for (label, spec, expected_code) in cases {
            write_synth_rslc(&spec);
            let out_dir = dir.join(format!("out_{label}"));
            let err = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
                input_paths: vec![base.clone(), spec.path.clone()],
                product_level: "RSLC".to_owned(),
                band: "L".to_owned(),
                frame_numbers: vec![],
                source_granule_ids: vec![],
                aoi_bbox_wgs84: None,
                output_dir: out_dir.clone(),
                output_filename: None,
            })
            .expect_err(&format!("{label} must fail closed"));
            assert!(
                err.to_string().contains(expected_code),
                "{label}: expected {expected_code}, got {err}"
            );
            assert!(
                !out_dir.exists(),
                "{label}: zero side effects required before rejection, but output_dir was created!"
            );
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn collision_safe_naming_never_overwrites_existing_different_subset() {
        let _lock = lock_hdf5_test();
        let dir = test_temp_dir("collision_safe");
        let f73 = dir.join("f73.h5");
        let f74 = dir.join("f74.h5");
        let epoch = "seconds since 2026-12-10T00:00:00";
        write_synth_rslc(&SynthFrameSpec {
            path: f73.clone(),
            band: "LSAR",
            granule_id: gid_73(),
            frame_number: 73,
            track: 163,
            pass_dir: "Descending",
            epoch_units: epoch,
            az_start_s: 100.0,
            az_len: 20,
            dt: 0.05,
            sr_start_m: 880_000.0,
            sr_len: 16,
            dr: 6.25,
            freqs: &["frequencyA"],
            pols: &["HH"],
            use_complex32: false,
            phase_shift_rad: 0.0,
            noise_amp: 0.0,
            flip_quats: false,
            orbit_pos_offset_m: 0.0,
            geo_sr_jitter_m: 0.0,
            geo_bbox: [94.0, 29.5, 95.0, 30.0],
            center_freq_hz: 1.257e9,
            range_bw_hz: 20e6,
            valid_sample_range: [0, 16],
            has_exc_flag: 0,
            ident_start_utc: "2026-12-10T00:01:40.000000000",
            ident_end_utc: "2026-12-10T00:01:40.950000000",
        });
        write_synth_rslc(&SynthFrameSpec {
            path: f74.clone(),
            band: "LSAR",
            granule_id: gid_74(),
            frame_number: 74,
            track: 163,
            pass_dir: "Descending",
            epoch_units: epoch,
            az_start_s: 100.5,
            az_len: 20,
            dt: 0.05,
            sr_start_m: 880_000.0,
            sr_len: 16,
            dr: 6.25,
            freqs: &["frequencyA"],
            pols: &["HH"],
            use_complex32: false,
            phase_shift_rad: 0.0,
            noise_amp: 0.0,
            flip_quats: false,
            orbit_pos_offset_m: 0.0,
            geo_sr_jitter_m: 0.0,
            geo_bbox: [94.0, 29.0, 95.0, 29.5],
            center_freq_hz: 1.257e9,
            range_bw_hz: 20e6,
            valid_sample_range: [0, 16],
            has_exc_flag: 0,
            ident_start_utc: "2026-12-10T00:01:40.500000000",
            ident_end_utc: "2026-12-10T00:01:41.450000000",
        });

        let out_dir = dir.join("out");
        fs::create_dir_all(&out_dir).unwrap();
        let canonical = canonical_nisar_concat_filename(gid_73(), &[73, 74]);
        let sentinel_bytes = b"EXISTING-DIFFERENT-SUBSET-SENTINEL";
        fs::write(out_dir.join(&canonical), sentinel_bytes).unwrap();

        let res = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
            input_paths: vec![f73.clone(), f74.clone()],
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: None,
            output_dir: out_dir.clone(),
            output_filename: None,
        })
        .expect("collision-safe concat should emit suffixed file");

        assert!(res.collision_renamed);
        assert!(res.output_filename.contains("_CONCAT_SUBSET-"));
        assert!(res.output_filename.ends_with(".h5"));
        assert_eq!(
            fs::read(out_dir.join(&canonical)).unwrap(),
            sentinel_bytes,
            "must NEVER overwrite existing different subset"
        );
        assert!(res.output_path.exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn fail_closed_on_low_overlap_coherence_and_non_rslc_level() {
        let _lock = lock_hdf5_test();
        let dir = test_temp_dir("low_coh");
        let f73 = dir.join("f73.h5");
        let f74 = dir.join("f74.h5");
        let epoch = "seconds since 2026-12-10T00:00:00";
        write_synth_rslc(&SynthFrameSpec {
            path: f73.clone(),
            band: "LSAR",
            granule_id: gid_73(),
            frame_number: 73,
            track: 163,
            pass_dir: "Descending",
            epoch_units: epoch,
            az_start_s: 100.0,
            az_len: 24,
            dt: 0.05,
            sr_start_m: 880_000.0,
            sr_len: 24,
            dr: 6.25,
            freqs: &["frequencyA"],
            pols: &["HH"],
            use_complex32: false,
            phase_shift_rad: 0.0,
            noise_amp: 0.0,
            flip_quats: false,
            orbit_pos_offset_m: 0.0,
            geo_sr_jitter_m: 0.0,
            geo_bbox: [94.0, 29.5, 95.0, 30.0],
            center_freq_hz: 1.257e9,
            range_bw_hz: 20e6,
            valid_sample_range: [0, 24],
            has_exc_flag: 0,
            ident_start_utc: "2026-12-10T00:01:40.000000000",
            ident_end_utc: "2026-12-10T00:01:41.150000000",
        });
        write_synth_rslc(&SynthFrameSpec {
            path: f74.clone(),
            band: "LSAR",
            granule_id: gid_74(),
            frame_number: 74,
            track: 163,
            pass_dir: "Descending",
            epoch_units: epoch,
            az_start_s: 100.6,
            az_len: 24,
            dt: 0.05,
            sr_start_m: 880_000.0,
            sr_len: 24,
            dr: 6.25,
            freqs: &["frequencyA"],
            pols: &["HH"],
            use_complex32: false,
            phase_shift_rad: 0.0,
            noise_amp: 0.0,
            flip_quats: false,
            orbit_pos_offset_m: 0.0,
            geo_sr_jitter_m: 0.0,
            geo_bbox: [94.0, 29.0, 95.0, 29.5],
            center_freq_hz: 1.257e9,
            range_bw_hz: 20e6,
            valid_sample_range: [0, 24],
            has_exc_flag: 0,
            ident_start_utc: "2026-12-10T00:01:40.600000000",
            ident_end_utc: "2026-12-10T00:01:41.750000000",
        });
        // Corrupt f74 HH pixels with pseudo-random uncorrelated complex phases
        {
            let h5 = H5File::open_rw(&f74).unwrap();
            let fg = h5.group("/science/LSAR/RSLC/swaths/frequencyA").unwrap();
            fg.unlink("HH").unwrap();
            let mut raw = vec![0u8; 24 * 24 * 8];
            for i in 0..(24 * 24) {
                let ph = ((i * 2654435761usize) % 6283) as f64 / 1000.0;
                raw[i * 8..i * 8 + 4].copy_from_slice(&(ph.cos() as f32).to_le_bytes());
                raw[i * 8 + 4..i * 8 + 8].copy_from_slice(&(ph.sin() as f32).to_le_bytes());
            }
            write_complex_2d_raw(&fg, "HH", 24, 24, false, &raw);
            h5.flush().unwrap();
        }
        let out_dir = dir.join("out_low_coh");
        let err = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
            input_paths: vec![f73.clone(), f74.clone()],
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: None,
            output_dir: out_dir.clone(),
            output_filename: None,
        })
        .expect_err("uncorrelated overlap must fail closed");
        assert!(
            err.to_string()
                .contains("NISAR_RSLC_CONCAT_LOW_OVERLAP_COHERENCE"),
            "got {err}"
        );
        assert!(!out_dir.exists());

        // Non-RSLC level refusal
        let err2 = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
            input_paths: vec![f73, f74],
            product_level: "GSLC".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: None,
            output_dir: dir.join("out_gslc"),
            output_filename: None,
        })
        .expect_err("non-RSLC level must fail closed");
        assert!(err2
            .to_string()
            .contains("NISAR_RSLC_CONCAT_UNSUPPORTED_LEVEL"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_multi_element_scalar_attr_and_dataset_without_overwrite() {
        let _lock = lock_hdf5_test();
        let dir = test_temp_dir("multi_elem_scalar");
        let path = dir.join("bad_scalars.h5");
        {
            let h5 = H5File::create(&path).unwrap();
            let ds = h5
                .new_dataset::<f64>()
                .shape([3])
                .create("multi_f64")
                .unwrap();
            ds.write_raw(&[1.0f64, 2.0, 3.0]).unwrap();

            let ds_i64 = h5
                .new_dataset::<i64>()
                .shape([2])
                .create("multi_i64")
                .unwrap();
            ds_i64.write_raw(&[7i64, 8]).unwrap();

            let scalar_ds = h5
                .new_dataset::<f64>()
                .create("scalar_with_bad_attr")
                .unwrap();
            scalar_ds.write_scalar(&42.0f64).unwrap();
            // Create a 3-element fixed-length string attribute via raw HDF5 FFI.
            unsafe {
                let _guard = hdf5_sys::LOCK.lock();
                let tid = hdf5_sys::h5t::H5Tcopy(hdf5_sys::h5t::H5T_C_S1.to_owned());
                assert!(tid >= 0);
                assert!(hdf5_sys::h5t::H5Tset_size(tid, 8) >= 0);
                let dims: [u64; 1] = [3];
                let sid = hdf5_sys::h5s::H5Screate_simple(1, dims.as_ptr(), std::ptr::null());
                assert!(sid >= 0);
                let aname = CString::new("bad_units").unwrap();
                let aid = hdf5_sys::h5a::H5Acreate2(
                    scalar_ds.id(),
                    aname.as_ptr(),
                    tid,
                    sid,
                    hdf5_sys::h5p::H5P_DEFAULT,
                    hdf5_sys::h5p::H5P_DEFAULT,
                );
                assert!(aid >= 0);
                let buf = b"abcdefg\0hijklmn\0opqrstu\0";
                assert!(hdf5_sys::h5a::H5Awrite(aid, tid, buf.as_ptr().cast()) >= 0);
                hdf5_sys::h5a::H5Aclose(aid);
                hdf5_sys::h5s::H5Sclose(sid);
                hdf5_sys::h5t::H5Tclose(tid);
            }
            h5.flush().unwrap();
        }

        let h5 = H5File::open(&path).unwrap();
        let root = h5.as_group().unwrap();
        assert!(read_scalar_f64(&root, "multi_f64").is_none());
        assert!(read_scalar_i64(&root, "multi_i64").is_none());
        let ds = h5.dataset("scalar_with_bad_attr").unwrap();
        assert!(read_attr_string(&ds, "bad_units").is_none());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn identity_reuse_and_aoi_collision_no_clobber() {
        let _lock = lock_hdf5_test();
        let dir = test_temp_dir("identity_noclobber");
        let f73 = dir.join("f73.h5");
        let f74 = dir.join("f74.h5");
        let epoch = "seconds since 2026-12-10T00:00:00";
        write_synth_rslc(&SynthFrameSpec {
            path: f73.clone(),
            band: "LSAR",
            granule_id: gid_73(),
            frame_number: 73,
            track: 163,
            pass_dir: "Descending",
            epoch_units: epoch,
            az_start_s: 100.0,
            az_len: 20,
            dt: 0.05,
            sr_start_m: 880_000.0,
            sr_len: 16,
            dr: 6.25,
            freqs: &["frequencyA"],
            pols: &["HH"],
            use_complex32: false,
            phase_shift_rad: 0.0,
            noise_amp: 0.0,
            flip_quats: false,
            orbit_pos_offset_m: 0.0,
            geo_sr_jitter_m: 0.0,
            geo_bbox: [94.0, 29.5, 95.0, 30.0],
            center_freq_hz: 1.257e9,
            range_bw_hz: 20e6,
            valid_sample_range: [0, 16],
            has_exc_flag: 0,
            ident_start_utc: "2026-12-10T00:01:40.000000000",
            ident_end_utc: "2026-12-10T00:01:40.950000000",
        });
        write_synth_rslc(&SynthFrameSpec {
            path: f74.clone(),
            band: "LSAR",
            granule_id: gid_74(),
            frame_number: 74,
            track: 163,
            pass_dir: "Descending",
            epoch_units: epoch,
            az_start_s: 100.5,
            az_len: 20,
            dt: 0.05,
            sr_start_m: 880_000.0,
            sr_len: 16,
            dr: 6.25,
            freqs: &["frequencyA"],
            pols: &["HH"],
            use_complex32: false,
            phase_shift_rad: 0.0,
            noise_amp: 0.0,
            flip_quats: false,
            orbit_pos_offset_m: 0.0,
            geo_sr_jitter_m: 0.0,
            geo_bbox: [94.0, 29.0, 95.0, 29.5],
            center_freq_hz: 1.257e9,
            range_bw_hz: 20e6,
            valid_sample_range: [0, 16],
            has_exc_flag: 0,
            ident_start_utc: "2026-12-10T00:01:40.500000000",
            ident_end_utc: "2026-12-10T00:01:41.450000000",
        });

        let out_dir = dir.join("out");
        let aoi_a = Some([94.0, 29.1, 94.9, 29.9]);
        let aoi_b = Some([94.2, 29.2, 94.8, 29.8]);

        let first = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
            input_paths: vec![f73.clone(), f74.clone()],
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: aoi_a,
            output_dir: out_dir.clone(),
            output_filename: None,
        })
        .expect("first concat should succeed");
        assert!(!first.collision_renamed);
        let first_bytes = fs::read(&first.output_path).unwrap();

        // Identical identity -> reuse canonical path untouched (no collision rename)
        let second = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
            input_paths: vec![f73.clone(), f74.clone()],
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: aoi_a,
            output_dir: out_dir.clone(),
            output_filename: None,
        })
        .expect("matching identity should reuse cleanly");
        assert!(!second.collision_renamed);
        assert_eq!(second.output_path, first.output_path);
        assert_eq!(fs::read(&first.output_path).unwrap(), first_bytes);

        // Different AOI bbox with identical granule IDs -> atomic no-clobber suffixed file!
        let third = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
            input_paths: vec![f73, f74],
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: aoi_b,
            output_dir: out_dir.clone(),
            output_filename: None,
        })
        .expect("different AOI identity must emit suffixed file");
        assert!(third.collision_renamed);
        assert_ne!(third.output_path, first.output_path);
        assert!(third.output_filename.contains("_CONCAT_SUBSET-"));
        assert_eq!(
            fs::read(&first.output_path).unwrap(),
            first_bytes,
            "original file must NEVER be overwritten on AOI identity mismatch"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn fail_closed_on_internal_az_step_anomaly_and_mid_array_sr_mismatch() {
        let _lock = lock_hdf5_test();
        let dir = test_temp_dir("grid_anomalies");
        let epoch = "seconds since 2026-12-10T00:00:00";
        let f73 = dir.join("f73.h5");
        let f74 = dir.join("f74.h5");
        let make_pair = |p73: &Path, p74: &Path| {
            write_synth_rslc(&SynthFrameSpec {
                path: p73.to_path_buf(),
                band: "LSAR",
                granule_id: gid_73(),
                frame_number: 73,
                track: 163,
                pass_dir: "Descending",
                epoch_units: epoch,
                az_start_s: 100.0,
                az_len: 20,
                dt: 0.05,
                sr_start_m: 880_000.0,
                sr_len: 16,
                dr: 6.25,
                freqs: &["frequencyA"],
                pols: &["HH"],
                use_complex32: false,
                phase_shift_rad: 0.0,
                noise_amp: 0.0,
                flip_quats: false,
                orbit_pos_offset_m: 0.0,
                geo_sr_jitter_m: 0.0,
                geo_bbox: [94.0, 29.5, 95.0, 30.0],
                center_freq_hz: 1.257e9,
                range_bw_hz: 20e6,
                valid_sample_range: [0, 16],
                has_exc_flag: 0,
                ident_start_utc: "2026-12-10T00:01:40.000000000",
                ident_end_utc: "2026-12-10T00:01:40.950000000",
            });
            write_synth_rslc(&SynthFrameSpec {
                path: p74.to_path_buf(),
                band: "LSAR",
                granule_id: gid_74(),
                frame_number: 74,
                track: 163,
                pass_dir: "Descending",
                epoch_units: epoch,
                az_start_s: 100.5,
                az_len: 20,
                dt: 0.05,
                sr_start_m: 880_000.0,
                sr_len: 16,
                dr: 6.25,
                freqs: &["frequencyA"],
                pols: &["HH"],
                use_complex32: false,
                phase_shift_rad: 0.0,
                noise_amp: 0.0,
                flip_quats: false,
                orbit_pos_offset_m: 0.0,
                geo_sr_jitter_m: 0.0,
                geo_bbox: [94.0, 29.0, 95.0, 29.5],
                center_freq_hz: 1.257e9,
                range_bw_hz: 20e6,
                valid_sample_range: [0, 16],
                has_exc_flag: 0,
                ident_start_utc: "2026-12-10T00:01:40.500000000",
                ident_end_utc: "2026-12-10T00:01:41.450000000",
            });
        };

        // Case 1: interior zeroDopplerTime step anomaly in f73
        make_pair(&f73, &f74);
        {
            let h5 = H5File::open_rw(&f73).unwrap();
            let ds = h5
                .dataset("/science/LSAR/RSLC/swaths/zeroDopplerTime")
                .unwrap();
            let mut vals: Vec<f64> = ds.read_raw().unwrap();
            vals[10] += 0.01; // 20% of dt anomaly inside interior!
            ds.write_raw(&vals).unwrap();
            h5.flush().unwrap();
        }
        let err_az = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
            input_paths: vec![f73.clone(), f74.clone()],
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: None,
            output_dir: dir.join("out_az"),
            output_filename: None,
        })
        .expect_err("interior zeroDopplerTime jump must fail closed");
        assert!(
            err_az.to_string().contains("non-uniform") || err_az.to_string().contains("step"),
            "unexpected az error: {err_az}"
        );

        // Case 2: mid-array slantRange mismatch in f74 (start & spacing nominal)
        make_pair(&f73, &f74);
        {
            let h5 = H5File::open_rw(&f74).unwrap();
            let ds = h5
                .dataset("/science/LSAR/RSLC/swaths/frequencyA/slantRange")
                .unwrap();
            let mut vals: Vec<f64> = ds.read_raw().unwrap();
            vals[8] += 1.5; // 0.24 * dr mismatch at interior sample 8
            ds.write_raw(&vals).unwrap();
            h5.flush().unwrap();
        }
        let err_sr = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
            input_paths: vec![f73, f74],
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: None,
            output_dir: dir.join("out_sr"),
            output_filename: None,
        })
        .expect_err("mid-array slantRange mismatch must fail closed");
        assert!(
            err_sr.to_string().contains("slantRange") || err_sr.to_string().contains("non-uniform"),
            "unexpected sr error: {err_sr}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn fail_closed_on_missing_or_corrupt_lut_epoch_and_oob_integer() {
        let _lock = lock_hdf5_test();
        let dir = test_temp_dir("lut_epoch_oob");
        let path = dir.join("bad_epoch.h5");
        {
            let h5 = H5File::create(&path).unwrap();
            let ds = h5
                .new_dataset::<f64>()
                .shape([3])
                .create("time_no_units")
                .unwrap();
            ds.write_raw(&[1.0f64, 2.0, 3.0]).unwrap();
            let ds2 = h5
                .new_dataset::<f64>()
                .shape([3])
                .create("time_corrupt_units")
                .unwrap();
            ds2.write_raw(&[1.0f64, 2.0, 3.0]).unwrap();
            write_str_attr(ds2.id(), "units", "not a valid epoch").unwrap();
            h5.flush().unwrap();
        }
        let h5 = H5File::open(&path).unwrap();
        let root = h5.as_group().unwrap();
        let ref_ns = parse_seconds_since_epoch_ns("seconds since 2026-12-10T00:00:00");
        assert!(read_time_axis_aligned(&root, "time_no_units", ref_ns)
            .expect_err("missing units must fail closed")
            .contains("NISAR_RSLC_CONCAT_INCOMPATIBLE_EPOCH"));
        assert!(read_time_axis_aligned(&root, "time_corrupt_units", ref_ns)
            .expect_err("corrupt units must fail closed")
            .contains("NISAR_RSLC_CONCAT_INCOMPATIBLE_EPOCH"));

        // Out-of-range integer narrowing for hasInputDataException
        let f73 = dir.join("f73_oob.h5");
        let f74 = dir.join("f74_oob.h5");
        let epoch = "seconds since 2026-12-10T00:00:00";
        write_synth_rslc(&SynthFrameSpec {
            path: f73.clone(),
            band: "LSAR",
            granule_id: gid_73(),
            frame_number: 73,
            track: 163,
            pass_dir: "Descending",
            epoch_units: epoch,
            az_start_s: 100.0,
            az_len: 20,
            dt: 0.05,
            sr_start_m: 880_000.0,
            sr_len: 16,
            dr: 6.25,
            freqs: &["frequencyA"],
            pols: &["HH"],
            use_complex32: false,
            phase_shift_rad: 0.0,
            noise_amp: 0.0,
            flip_quats: false,
            orbit_pos_offset_m: 0.0,
            geo_sr_jitter_m: 0.0,
            geo_bbox: [94.0, 29.5, 95.0, 30.0],
            center_freq_hz: 1.257e9,
            range_bw_hz: 20e6,
            valid_sample_range: [0, 16],
            has_exc_flag: 0,
            ident_start_utc: "2026-12-10T00:01:40.000000000",
            ident_end_utc: "2026-12-10T00:01:40.950000000",
        });
        write_synth_rslc(&SynthFrameSpec {
            path: f74.clone(),
            band: "LSAR",
            granule_id: gid_74(),
            frame_number: 74,
            track: 163,
            pass_dir: "Descending",
            epoch_units: epoch,
            az_start_s: 100.5,
            az_len: 20,
            dt: 0.05,
            sr_start_m: 880_000.0,
            sr_len: 16,
            dr: 6.25,
            freqs: &["frequencyA"],
            pols: &["HH"],
            use_complex32: false,
            phase_shift_rad: 0.0,
            noise_amp: 0.0,
            flip_quats: false,
            orbit_pos_offset_m: 0.0,
            geo_sr_jitter_m: 0.0,
            geo_bbox: [94.0, 29.0, 95.0, 29.5],
            center_freq_hz: 1.257e9,
            range_bw_hz: 20e6,
            valid_sample_range: [0, 16],
            has_exc_flag: 0,
            ident_start_utc: "2026-12-10T00:01:40.500000000",
            ident_end_utc: "2026-12-10T00:01:41.450000000",
        });
        {
            let h5 = H5File::open_rw(&f73).unwrap();
            let g = h5.group("/science/LSAR/identification").unwrap();
            let _ = g.unlink("hasInputDataException");
            g.new_dataset::<i64>()
                .create("hasInputDataException")
                .unwrap()
                .write_scalar(&300i64)
                .unwrap();
            h5.flush().unwrap();
        }
        let err = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
            input_paths: vec![f73, f74],
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: None,
            output_dir: dir.join("out_oob"),
            output_filename: None,
        })
        .expect_err("out-of-range hasInputDataException must fail closed");
        assert!(
            err.to_string().contains("out of u8 range"),
            "unexpected oob error: {err}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupted_existing_file_with_matching_identity_is_not_reused_and_promotes_suffixed() {
        let _lock = lock_hdf5_test();
        let dir = test_temp_dir("corrupt_reuse");
        let f73 = dir.join("f73.h5");
        let f74 = dir.join("f74.h5");
        let epoch = "seconds since 2026-12-10T00:00:00";
        write_synth_rslc(&SynthFrameSpec {
            path: f73.clone(),
            band: "LSAR",
            granule_id: gid_73(),
            frame_number: 73,
            track: 163,
            pass_dir: "Descending",
            epoch_units: epoch,
            az_start_s: 100.0,
            az_len: 20,
            dt: 0.05,
            sr_start_m: 880_000.0,
            sr_len: 16,
            dr: 6.25,
            freqs: &["frequencyA"],
            pols: &["HH"],
            use_complex32: false,
            phase_shift_rad: 0.0,
            noise_amp: 0.0,
            flip_quats: false,
            orbit_pos_offset_m: 0.0,
            geo_sr_jitter_m: 0.0,
            geo_bbox: [94.0, 29.5, 95.0, 30.0],
            center_freq_hz: 1.257e9,
            range_bw_hz: 20e6,
            valid_sample_range: [0, 16],
            has_exc_flag: 0,
            ident_start_utc: "2026-12-10T00:01:40.000000000",
            ident_end_utc: "2026-12-10T00:01:40.950000000",
        });
        write_synth_rslc(&SynthFrameSpec {
            path: f74.clone(),
            band: "LSAR",
            granule_id: gid_74(),
            frame_number: 74,
            track: 163,
            pass_dir: "Descending",
            epoch_units: epoch,
            az_start_s: 100.5,
            az_len: 20,
            dt: 0.05,
            sr_start_m: 880_000.0,
            sr_len: 16,
            dr: 6.25,
            freqs: &["frequencyA"],
            pols: &["HH"],
            use_complex32: false,
            phase_shift_rad: 0.0,
            noise_amp: 0.0,
            flip_quats: false,
            orbit_pos_offset_m: 0.0,
            geo_sr_jitter_m: 0.0,
            geo_bbox: [94.0, 29.0, 95.0, 29.5],
            center_freq_hz: 1.257e9,
            range_bw_hz: 20e6,
            valid_sample_range: [0, 16],
            has_exc_flag: 0,
            ident_start_utc: "2026-12-10T00:01:40.500000000",
            ident_end_utc: "2026-12-10T00:01:41.450000000",
        });

        let out_dir = dir.join("out");
        let aoi = Some([94.0, 29.1, 94.9, 29.9]);
        let first = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
            input_paths: vec![f73.clone(), f74.clone()],
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: aoi,
            output_dir: out_dir.clone(),
            output_filename: None,
        })
        .expect("initial concat should succeed");
        assert!(!first.collision_renamed);

        // Corrupt the pre-existing file by removing HH payload while preserving eostage_concat_identity!
        {
            let h5 = H5File::open_rw(&first.output_path).unwrap();
            let fg = h5.group("/science/LSAR/RSLC/swaths/frequencyA").unwrap();
            fg.unlink("HH").unwrap();
            h5.flush().unwrap();
        }
        let corrupt_bytes = fs::read(&first.output_path).unwrap();
        assert!(existing_file_matches_identity(
            &first.output_path,
            &first.concat_fingerprint
        ));

        let second = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
            input_paths: vec![f73, f74],
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: aoi,
            output_dir: out_dir,
            output_filename: None,
        })
        .expect("corrupt existing file must be bypassed via no-clobber suffixed output");

        assert!(second.collision_renamed);
        assert_ne!(second.output_path, first.output_path);
        assert!(second.output_filename.contains("_CONCAT_SUBSET-"));
        assert_eq!(
            fs::read(&first.output_path).unwrap(),
            corrupt_bytes,
            "corrupted occupied file must not be clobbered"
        );
        let check_h5 = H5File::open(&second.output_path).unwrap();
        assert!(check_h5
            .dataset("/science/LSAR/RSLC/swaths/frequencyA/HH")
            .is_ok());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn fail_closed_on_overflowing_u64_has_input_data_exception() {
        let _lock = lock_hdf5_test();
        let dir = test_temp_dir("u64_overflow_exc");
        let f73 = dir.join("f73.h5");
        let f74 = dir.join("f74.h5");
        let epoch = "seconds since 2026-12-10T00:00:00";
        write_synth_rslc(&SynthFrameSpec {
            path: f73.clone(),
            band: "LSAR",
            granule_id: gid_73(),
            frame_number: 73,
            track: 163,
            pass_dir: "Descending",
            epoch_units: epoch,
            az_start_s: 100.0,
            az_len: 20,
            dt: 0.05,
            sr_start_m: 880_000.0,
            sr_len: 16,
            dr: 6.25,
            freqs: &["frequencyA"],
            pols: &["HH"],
            use_complex32: false,
            phase_shift_rad: 0.0,
            noise_amp: 0.0,
            flip_quats: false,
            orbit_pos_offset_m: 0.0,
            geo_sr_jitter_m: 0.0,
            geo_bbox: [94.0, 29.5, 95.0, 30.0],
            center_freq_hz: 1.257e9,
            range_bw_hz: 20e6,
            valid_sample_range: [0, 16],
            has_exc_flag: 0,
            ident_start_utc: "2026-12-10T00:01:40.000000000",
            ident_end_utc: "2026-12-10T00:01:40.950000000",
        });
        write_synth_rslc(&SynthFrameSpec {
            path: f74.clone(),
            band: "LSAR",
            granule_id: gid_74(),
            frame_number: 74,
            track: 163,
            pass_dir: "Descending",
            epoch_units: epoch,
            az_start_s: 100.5,
            az_len: 20,
            dt: 0.05,
            sr_start_m: 880_000.0,
            sr_len: 16,
            dr: 6.25,
            freqs: &["frequencyA"],
            pols: &["HH"],
            use_complex32: false,
            phase_shift_rad: 0.0,
            noise_amp: 0.0,
            flip_quats: false,
            orbit_pos_offset_m: 0.0,
            geo_sr_jitter_m: 0.0,
            geo_bbox: [94.0, 29.0, 95.0, 29.5],
            center_freq_hz: 1.257e9,
            range_bw_hz: 20e6,
            valid_sample_range: [0, 16],
            has_exc_flag: 0,
            ident_start_utc: "2026-12-10T00:01:40.500000000",
            ident_end_utc: "2026-12-10T00:01:41.450000000",
        });
        {
            let h5 = H5File::open_rw(&f73).unwrap();
            let g = h5.group("/science/LSAR/identification").unwrap();
            let _ = g.unlink("hasInputDataException");
            g.new_dataset::<u64>()
                .create("hasInputDataException")
                .unwrap()
                .write_scalar(&u64::MAX)
                .unwrap();
            h5.flush().unwrap();
        }
        let err = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
            input_paths: vec![f73, f74],
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: None,
            output_dir: dir.join("out"),
            output_filename: None,
        })
        .expect_err("overflowing u64 hasInputDataException must fail closed");
        assert!(
            err.to_string().contains("exceeds i64::MAX"),
            "unexpected u64 overflow error: {err}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reuse_rejects_missing_metadata_groups_and_flipped_payload_bytes() {
        let _lock = lock_hdf5_test();
        let dir = test_temp_dir("reuse_strict_payload");
        let f73 = dir.join("f73.h5");
        let f74 = dir.join("f74.h5");
        let epoch = "seconds since 2026-12-10T00:00:00";
        write_synth_rslc(&SynthFrameSpec {
            path: f73.clone(),
            band: "LSAR",
            granule_id: gid_73(),
            frame_number: 73,
            track: 163,
            pass_dir: "Descending",
            epoch_units: epoch,
            az_start_s: 100.0,
            az_len: 20,
            dt: 0.05,
            sr_start_m: 880_000.0,
            sr_len: 16,
            dr: 6.25,
            freqs: &["frequencyA"],
            pols: &["HH"],
            use_complex32: false,
            phase_shift_rad: 0.0,
            noise_amp: 0.0,
            flip_quats: false,
            orbit_pos_offset_m: 0.0,
            geo_sr_jitter_m: 0.0,
            geo_bbox: [94.0, 29.5, 95.0, 30.0],
            center_freq_hz: 1.257e9,
            range_bw_hz: 20e6,
            valid_sample_range: [0, 16],
            has_exc_flag: 0,
            ident_start_utc: "2026-12-10T00:01:40.000000000",
            ident_end_utc: "2026-12-10T00:01:40.950000000",
        });
        write_synth_rslc(&SynthFrameSpec {
            path: f74.clone(),
            band: "LSAR",
            granule_id: gid_74(),
            frame_number: 74,
            track: 163,
            pass_dir: "Descending",
            epoch_units: epoch,
            az_start_s: 100.5,
            az_len: 20,
            dt: 0.05,
            sr_start_m: 880_000.0,
            sr_len: 16,
            dr: 6.25,
            freqs: &["frequencyA"],
            pols: &["HH"],
            use_complex32: false,
            phase_shift_rad: 0.0,
            noise_amp: 0.0,
            flip_quats: false,
            orbit_pos_offset_m: 0.0,
            geo_sr_jitter_m: 0.0,
            geo_bbox: [94.0, 29.0, 95.0, 29.5],
            center_freq_hz: 1.257e9,
            range_bw_hz: 20e6,
            valid_sample_range: [0, 16],
            has_exc_flag: 0,
            ident_start_utc: "2026-12-10T00:01:40.500000000",
            ident_end_utc: "2026-12-10T00:01:41.450000000",
        });

        let aoi = Some([94.0, 29.1, 94.9, 29.9]);

        // Case (a): Missing required metadata (orbit + listOfFrequencies) with matching identity
        let out_a = dir.join("out_missing_meta");
        let first_a = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
            input_paths: vec![f73.clone(), f74.clone()],
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: aoi,
            output_dir: out_a.clone(),
            output_filename: None,
        })
        .expect("initial concat A should succeed");
        {
            let h5 = H5File::open_rw(&first_a.output_path).unwrap();
            let meta = h5.group("/science/LSAR/RSLC/metadata").unwrap();
            meta.unlink("orbit").unwrap();
            let ident = h5.group("/science/LSAR/identification").unwrap();
            let _ = ident.unlink("listOfFrequencies");
            h5.flush().unwrap();
        }
        let corrupt_a_bytes = fs::read(&first_a.output_path).unwrap();
        let second_a = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
            input_paths: vec![f73.clone(), f74.clone()],
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: aoi,
            output_dir: out_a,
            output_filename: None,
        })
        .expect("missing metadata must bypass reuse via suffixed no-clobber file");
        assert!(second_a.collision_renamed);
        assert_ne!(second_a.output_path, first_a.output_path);
        assert_eq!(fs::read(&first_a.output_path).unwrap(), corrupt_a_bytes);
        let check_a = H5File::open(&second_a.output_path).unwrap();
        assert!(check_a.group("/science/LSAR/RSLC/metadata/orbit").is_ok());
        assert!(read_ident_string_list_non_empty(
            &check_a,
            "LSAR",
            "listOfFrequencies"
        ));

        // Case (b): Same shape & dtype + matching identity, but flipped byte in HH payload!
        let out_b = dir.join("out_flipped_byte");
        let first_b = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
            input_paths: vec![f73.clone(), f74.clone()],
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: aoi,
            output_dir: out_b.clone(),
            output_filename: None,
        })
        .expect("initial concat B should succeed");
        {
            let h5 = H5File::open_rw(&first_b.output_path).unwrap();
            let fg = h5.group("/science/LSAR/RSLC/swaths/frequencyA").unwrap();
            let hh = fg.dataset("HH").unwrap();
            let (sh, mut raw, _kind) = read_dataset_raw_bytes(&hh).unwrap();
            assert_eq!(sh, vec![30, 16]);
            // Flip a single byte in the middle of the HH complex64 buffer
            let mid = raw.len() / 2;
            raw[mid] ^= 0x01;
            fg.unlink("HH").unwrap();
            write_complex_2d_raw(&fg, "HH", 30, 16, false, &raw);
            h5.flush().unwrap();
        }
        let corrupt_b_bytes = fs::read(&first_b.output_path).unwrap();
        assert!(existing_file_matches_identity(
            &first_b.output_path,
            &first_b.concat_fingerprint
        ));
        let second_b = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
            input_paths: vec![f73, f74],
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: aoi,
            output_dir: out_b,
            output_filename: None,
        })
        .expect("flipped HH byte must fail SHA-256 reuse check and promote suffixed file");
        assert!(second_b.collision_renamed);
        assert_ne!(second_b.output_path, first_b.output_path);
        assert_eq!(fs::read(&first_b.output_path).unwrap(), corrupt_b_bytes);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reuse_rejects_missing_lut_groups_and_perturbed_doppler() {
        let _lock = lock_hdf5_test();
        let dir = test_temp_dir("reuse_lut_coverage");
        let (f73, f74) = write_synthetic_rslc_pair_for_test(&dir, gid_73(), 73, gid_74(), 74, 163);
        let aoi = Some([94.0, 29.1, 94.9, 29.9]);

        // Case 1: Delete processingInformation -> reuse rejected, suffixed no-clobber created
        let out_proc = dir.join("out_no_proc");
        let first_p = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
            input_paths: vec![f73.clone(), f74.clone()],
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: aoi,
            output_dir: out_proc.clone(),
            output_filename: None,
        })
        .expect("initial concat should succeed");
        {
            let h5 = H5File::open_rw(&first_p.output_path).unwrap();
            h5.group("/science/LSAR/RSLC/metadata")
                .unwrap()
                .unlink("processingInformation")
                .unwrap();
            h5.flush().unwrap();
        }
        let corrupt_p = fs::read(&first_p.output_path).unwrap();
        let second_p = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
            input_paths: vec![f73.clone(), f74.clone()],
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: aoi,
            output_dir: out_proc,
            output_filename: None,
        })
        .expect("deleted processingInformation must reject reuse");
        assert!(second_p.collision_renamed);
        assert_ne!(second_p.output_path, first_p.output_path);
        assert_eq!(fs::read(&first_p.output_path).unwrap(), corrupt_p);

        // Case 2: Delete calibrationInformation -> reuse rejected, suffixed no-clobber created
        let out_cal = dir.join("out_no_cal");
        let first_c = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
            input_paths: vec![f73.clone(), f74.clone()],
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: aoi,
            output_dir: out_cal.clone(),
            output_filename: None,
        })
        .expect("initial concat should succeed");
        {
            let h5 = H5File::open_rw(&first_c.output_path).unwrap();
            h5.group("/science/LSAR/RSLC/metadata")
                .unwrap()
                .unlink("calibrationInformation")
                .unwrap();
            h5.flush().unwrap();
        }
        let corrupt_c = fs::read(&first_c.output_path).unwrap();
        let second_c = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
            input_paths: vec![f73.clone(), f74.clone()],
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: aoi,
            output_dir: out_cal,
            output_filename: None,
        })
        .expect("deleted calibrationInformation must reject reuse");
        assert!(second_c.collision_renamed);
        assert_ne!(second_c.output_path, first_c.output_path);
        assert_eq!(fs::read(&first_c.output_path).unwrap(), corrupt_c);

        // Case 3: Perturb a single value inside dopplerCentroid -> SHA-256 mismatch rejects reuse
        let out_dop = dir.join("out_bad_doppler");
        let first_d = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
            input_paths: vec![f73.clone(), f74.clone()],
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: aoi,
            output_dir: out_dop.clone(),
            output_filename: None,
        })
        .expect("initial concat should succeed");
        {
            let h5 = H5File::open_rw(&first_d.output_path).unwrap();
            let ds = h5
                .dataset(
                    "/science/LSAR/RSLC/metadata/processingInformation/parameters/frequencyA/dopplerCentroid",
                )
                .unwrap();
            let mut vals: Vec<f64> = ds.read_raw().unwrap();
            vals[0] += 0.125;
            ds.write_raw(&vals).unwrap();
            h5.flush().unwrap();
        }
        let corrupt_d = fs::read(&first_d.output_path).unwrap();
        let second_d = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
            input_paths: vec![f73, f74],
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: aoi,
            output_dir: out_dop,
            output_filename: None,
        })
        .expect("perturbed dopplerCentroid must reject reuse via SHA-256 check");
        assert!(second_d.collision_renamed);
        assert_ne!(second_d.output_path, first_d.output_path);
        assert_eq!(fs::read(&first_d.output_path).unwrap(), corrupt_d);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reuse_rejects_modified_enum_metadata_dataset() {
        let _lock = lock_hdf5_test();
        let dir = test_temp_dir("reuse_enum_hash");
        let (f73, f74) = write_synthetic_rslc_pair_for_test(&dir, gid_73(), 73, gid_74(), 74, 163);

        // Attach a fixed-size H5T_ENUM metadata dataset under processingInformation/algorithms
        // (a subtree copied verbatim into the concatenated output!).
        let enum_rel = "science/LSAR/RSLC/metadata/processingInformation/algorithms";
        let enum_full = format!("/{enum_rel}/qaModeEnum");
        let write_enum_ds = |path: &Path, val: u8| {
            let h5 = H5File::open_rw(path).unwrap();
            let root = h5.group(".").unwrap();
            let grp = ensure_group_path(&root, enum_rel).unwrap();
            let _ = grp.unlink("qaModeEnum");
            let _guard = hdf5_sys::LOCK.lock();
            unsafe {
                let etid = hdf5_sys::h5t::H5Tenum_create(*hdf5_sys::h5t::H5T_STD_U8LE);
                assert!(etid >= 0);
                let n0 = CString::new("NOMINAL").unwrap();
                let n1 = CString::new("DEGRADED").unwrap();
                let v0: u8 = 0;
                let v1: u8 = 1;
                assert!(
                    hdf5_sys::h5t::H5Tenum_insert(etid, n0.as_ptr(), (&v0 as *const u8).cast())
                        >= 0
                );
                assert!(
                    hdf5_sys::h5t::H5Tenum_insert(etid, n1.as_ptr(), (&v1 as *const u8).cast())
                        >= 0
                );
                let dims: [u64; 1] = [2];
                let sid = hdf5_sys::h5s::H5Screate_simple(1, dims.as_ptr(), std::ptr::null());
                assert!(sid >= 0);
                let dname = CString::new("qaModeEnum").unwrap();
                let did = H5Dcreate2(
                    grp.id(),
                    dname.as_ptr(),
                    etid,
                    sid,
                    hdf5_sys::h5p::H5P_DEFAULT,
                    hdf5_sys::h5p::H5P_DEFAULT,
                    hdf5_sys::h5p::H5P_DEFAULT,
                );
                assert!(did >= 0);
                let buf = [val, 0u8];
                assert!(
                    H5Dwrite(
                        did,
                        etid,
                        hdf5_sys::h5s::H5S_ALL,
                        hdf5_sys::h5s::H5S_ALL,
                        hdf5_sys::h5p::H5P_DEFAULT,
                        buf.as_ptr().cast(),
                    ) >= 0
                );
                H5Dclose(did);
                hdf5_sys::h5s::H5Sclose(sid);
                H5Tclose(etid);
            }
            h5.flush().unwrap();
        };
        let read_enum_bytes = |path: &Path| -> [u8; 2] {
            let h5 = H5File::open(path).unwrap();
            let ds = h5
                .dataset(&enum_full)
                .expect("qaModeEnum must exist in output");
            let (_, _, _, bytes) = read_fixed_metadata_raw_bytes(&ds, &enum_full).unwrap();
            [bytes[0], bytes[1]]
        };
        let overwrite_enum_in_place = |path: &Path, val: u8| {
            let h5 = H5File::open_rw(path).unwrap();
            let ds = h5.dataset(&enum_full).unwrap();
            let _guard = hdf5_sys::LOCK.lock();
            unsafe {
                let tid = H5Dget_type(ds.id());
                assert!(tid >= 0);
                let buf = [val, 0u8];
                assert!(
                    H5Dwrite(
                        ds.id(),
                        tid,
                        hdf5_sys::h5s::H5S_ALL,
                        hdf5_sys::h5s::H5S_ALL,
                        hdf5_sys::h5p::H5P_DEFAULT,
                        buf.as_ptr().cast(),
                    ) >= 0
                );
                H5Tclose(tid);
            }
            h5.flush().unwrap();
        };
        write_enum_ds(&f73, 0);
        write_enum_ds(&f74, 0);

        let aoi = Some([94.0, 29.1, 94.9, 29.9]);
        let out_dir = dir.join("out");
        let first = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
            input_paths: vec![f73.clone(), f74.clone()],
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: aoi,
            output_dir: out_dir.clone(),
            output_filename: None,
        })
        .expect("initial concat with H5T_ENUM metadata should succeed");
        assert!(!first.collision_renamed);
        assert_eq!(read_enum_bytes(&first.output_path), [0, 0]);

        // Mutate the enum value IN PLACE in the first output (same path, dataset count, shape, dtype!).
        overwrite_enum_in_place(&first.output_path, 1);
        assert_eq!(read_enum_bytes(&first.output_path), [1, 0]);
        let modified_bytes = fs::read(&first.output_path).unwrap();
        assert!(existing_file_matches_identity(
            &first.output_path,
            &first.concat_fingerprint
        ));

        let second = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
            input_paths: vec![f73, f74],
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: aoi,
            output_dir: out_dir,
            output_filename: None,
        })
        .expect("modified H5T_ENUM metadata must reject reuse via suffixed no-clobber file");
        assert!(second.collision_renamed);
        assert_ne!(second.output_path, first.output_path);
        assert_eq!(read_enum_bytes(&second.output_path), [0, 0]);
        assert_eq!(fs::read(&first.output_path).unwrap(), modified_bytes);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn uint8_exception_mask_range_union_preserves_exact_values_and_fill() {
        let _lock = lock_hdf5_test();
        let dir = test_temp_dir("uint8_mask_range_union");
        let f73 = dir.join(format!("{}_SUBSET.h5", gid_73()));
        let f74 = dir.join(format!("{}_SUBSET.h5", gid_74()));
        let epoch = "seconds since 2026-12-13T00:00:00";

        // Frame 73 covers columns [0..12), frame 74 is shifted by +4 samples to cover [4..16).
        synth_fixture::write_synth_rslc(&synth_fixture::SynthFrameSpec {
            path: f73.clone(),
            band: "LSAR",
            granule_id: gid_73(),
            frame_number: 73,
            track: 163,
            pass_dir: "Ascending",
            epoch_units: epoch,
            az_start_s: 100.0,
            az_len: 20,
            dt: 0.05,
            sr_start_m: 880_000.0,
            sr_len: 12,
            dr: 6.25,
            freqs: &["frequencyA"],
            pols: &["HH"],
            use_complex32: false,
            phase_shift_rad: 0.0,
            noise_amp: 0.0,
            flip_quats: false,
            orbit_pos_offset_m: 0.0,
            geo_sr_jitter_m: 0.0,
            geo_bbox: [94.0, 29.0, 95.0, 29.5],
            center_freq_hz: 1.257e9,
            range_bw_hz: 20e6,
            valid_sample_range: [0, 12],
            has_exc_flag: 0,
            ident_start_utc: "2026-12-13T00:01:40.000000000",
            ident_end_utc: "2026-12-13T00:01:40.950000000",
        });
        synth_fixture::write_synth_rslc(&synth_fixture::SynthFrameSpec {
            path: f74.clone(),
            band: "LSAR",
            granule_id: gid_74(),
            frame_number: 74,
            track: 163,
            pass_dir: "Ascending",
            epoch_units: epoch,
            az_start_s: 100.5,
            az_len: 20,
            dt: 0.05,
            sr_start_m: 880_025.0,
            sr_len: 12,
            dr: 6.25,
            freqs: &["frequencyA"],
            pols: &["HH"],
            use_complex32: false,
            phase_shift_rad: 0.0,
            noise_amp: 0.0,
            flip_quats: false,
            orbit_pos_offset_m: 0.0,
            geo_sr_jitter_m: 0.0,
            geo_bbox: [94.0, 29.5, 95.0, 30.0],
            center_freq_hz: 1.257e9,
            range_bw_hz: 20e6,
            valid_sample_range: [0, 12],
            has_exc_flag: 0,
            ident_start_utc: "2026-12-13T00:01:40.500000000",
            ident_end_utc: "2026-12-13T00:01:41.450000000",
        });

        let mask_rel = "/science/LSAR/RSLC/swaths/frequencyA";
        let replace_u8_mask = |path: &Path, base: u8| {
            let h5 = H5File::open_rw(path).unwrap();
            let fg = h5.group(mask_rel).unwrap();
            let _ = fg.unlink("inputDataExceptionMask");
            let mut vals = vec![0u8; 20 * 12];
            for r in 0..20 {
                for c in 0..12 {
                    vals[r * 12 + c] = base.wrapping_add((r * 12 + c) as u8 % 50);
                }
            }
            let ds = fg
                .new_dataset::<u8>()
                .shape([20, 12])
                .create("inputDataExceptionMask")
                .unwrap();
            ds.write_raw(&vals).unwrap();
            ds.new_attr::<u8>()
                .create("_FillValue")
                .unwrap()
                .write_scalar(&255u8)
                .unwrap();
            h5.flush().unwrap();
            vals
        };
        let mask73 = replace_u8_mask(&f73, 10);
        let mask74 = replace_u8_mask(&f74, 100);

        let res = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
            input_paths: vec![f73, f74],
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: Some([94.0, 29.1, 94.9, 29.9]),
            output_dir: dir.join("out"),
            output_filename: None,
        })
        .expect("uint8 exception mask range union must succeed without corruption");

        let out = H5File::open(&res.output_path).unwrap();
        let ds = out
            .dataset("/science/LSAR/RSLC/swaths/frequencyA/inputDataExceptionMask")
            .unwrap();
        let dtype = inspect_exception_mask_dtype(&ds, "output mask").unwrap();
        assert_eq!(dtype.elem_size, 1);
        assert_eq!(dtype.kind, ScalarKind::U8);
        assert_eq!(ds.shape(), vec![res.total_azimuth_lines, 16]);
        let out_mask: Vec<u8> = ds.read_raw().unwrap();
        let seam_cut = res.seam_stats[0].cut_row_global;
        for r in 0..res.total_azimuth_lines {
            for c in 0..16 {
                let got = out_mask[r * 16 + c];
                if r < seam_cut {
                    if c < 12 {
                        assert_eq!(
                            got,
                            mask73[r * 12 + c],
                            "frame73 mask mismatch at ({r},{c})"
                        );
                    } else {
                        assert_eq!(got, 255u8, "frame73 padded mask fill mismatch at ({r},{c})");
                    }
                } else {
                    let local_r = r - 10;
                    if c < 4 {
                        assert_eq!(got, 255u8, "frame74 padded mask fill mismatch at ({r},{c})");
                    } else {
                        assert_eq!(
                            got,
                            mask74[local_r * 12 + (c - 4)],
                            "frame74 mask mismatch at ({r},{c})"
                        );
                    }
                }
            }
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn mismatched_and_unsupported_exception_mask_dtypes_fail_before_staging() {
        let _lock = lock_hdf5_test();
        let mask_rel = "/science/LSAR/RSLC/swaths/frequencyA";

        // Case 1: u8 vs u16 mismatch across frames
        {
            let dir = test_temp_dir("mask_mismatch_u8_u16");
            let (f73, f74) =
                write_synthetic_rslc_pair_for_test(&dir, gid_73(), 73, gid_74(), 74, 163);
            let h5 = H5File::open_rw(&f73).unwrap();
            let fg = h5.group(mask_rel).unwrap();
            fg.unlink("inputDataExceptionMask").unwrap();
            fg.new_dataset::<u8>()
                .shape([20, 16])
                .create("inputDataExceptionMask")
                .unwrap()
                .write_raw(&vec![1u8; 20 * 16])
                .unwrap();
            h5.flush().unwrap();
            drop(h5);

            let out_dir = dir.join("out");
            let err = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
                input_paths: vec![f73, f74],
                product_level: "RSLC".to_owned(),
                band: "L".to_owned(),
                frame_numbers: vec![],
                source_granule_ids: vec![],
                aoi_bbox_wgs84: Some([94.0, 29.1, 94.9, 29.9]),
                output_dir: out_dir.clone(),
                output_filename: None,
            })
            .expect_err("u8 vs u16 exception mask must fail closed");
            assert!(matches!(
                err,
                NisarRslcConcatError::IncompatibleSchema { .. }
            ));
            assert!(!out_dir.exists() || fs::read_dir(&out_dir).unwrap().next().is_none());
            let _ = fs::remove_dir_all(&dir);
        }

        // Case 2: signed i16 mask rejected
        {
            let dir = test_temp_dir("mask_unsupported_i16");
            let (f73, f74) =
                write_synthetic_rslc_pair_for_test(&dir, gid_73(), 73, gid_74(), 74, 163);
            for path in [&f73, &f74] {
                let h5 = H5File::open_rw(path).unwrap();
                let fg = h5.group(mask_rel).unwrap();
                fg.unlink("inputDataExceptionMask").unwrap();
                fg.new_dataset::<i16>()
                    .shape([20, 16])
                    .create("inputDataExceptionMask")
                    .unwrap()
                    .write_raw(&vec![0i16; 20 * 16])
                    .unwrap();
                h5.flush().unwrap();
            }
            let out_dir = dir.join("out");
            let err = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
                input_paths: vec![f73, f74],
                product_level: "RSLC".to_owned(),
                band: "L".to_owned(),
                frame_numbers: vec![],
                source_granule_ids: vec![],
                aoi_bbox_wgs84: Some([94.0, 29.1, 94.9, 29.9]),
                output_dir: out_dir.clone(),
                output_filename: None,
            })
            .expect_err("signed i16 exception mask must fail closed");
            assert!(matches!(
                err,
                NisarRslcConcatError::IncompatibleSchema { .. }
            ));
            assert!(!out_dir.exists() || fs::read_dir(&out_dir).unwrap().next().is_none());
            let _ = fs::remove_dir_all(&dir);
        }

        // Case 3: byte-order mismatch (LE vs BE uint16) rejected
        {
            let dir = test_temp_dir("mask_mismatch_endian");
            let (f73, f74) =
                write_synthetic_rslc_pair_for_test(&dir, gid_73(), 73, gid_74(), 74, 163);
            let h5 = H5File::open_rw(&f74).unwrap();
            let fg = h5.group(mask_rel).unwrap();
            fg.unlink("inputDataExceptionMask").unwrap();
            {
                let _guard = hdf5_sys::LOCK.lock();
                unsafe {
                    let tid = *hdf5_sys::h5t::H5T_STD_U16BE;
                    let dims: [u64; 2] = [20, 16];
                    let sid = hdf5_sys::h5s::H5Screate_simple(2, dims.as_ptr(), std::ptr::null());
                    let name = CString::new("inputDataExceptionMask").unwrap();
                    let did = H5Dcreate2(
                        fg.id(),
                        name.as_ptr(),
                        tid,
                        sid,
                        hdf5_sys::h5p::H5P_DEFAULT,
                        hdf5_sys::h5p::H5P_DEFAULT,
                        hdf5_sys::h5p::H5P_DEFAULT,
                    );
                    assert!(did >= 0);
                    let zeros = vec![0u16; 20 * 16];
                    assert!(
                        H5Dwrite(
                            did,
                            tid,
                            hdf5_sys::h5s::H5S_ALL,
                            hdf5_sys::h5s::H5S_ALL,
                            hdf5_sys::h5p::H5P_DEFAULT,
                            zeros.as_ptr().cast(),
                        ) >= 0
                    );
                    H5Dclose(did);
                    hdf5_sys::h5s::H5Sclose(sid);
                }
            }
            h5.flush().unwrap();
            drop(h5);

            let out_dir = dir.join("out");
            let err = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
                input_paths: vec![f73, f74],
                product_level: "RSLC".to_owned(),
                band: "L".to_owned(),
                frame_numbers: vec![],
                source_granule_ids: vec![],
                aoi_bbox_wgs84: Some([94.0, 29.1, 94.9, 29.9]),
                output_dir: out_dir.clone(),
                output_filename: None,
            })
            .expect_err("LE vs BE uint16 exception mask must fail closed");
            assert!(matches!(
                err,
                NisarRslcConcatError::IncompatibleSchema { .. }
            ));
            assert!(!out_dir.exists() || fs::read_dir(&out_dir).unwrap().next().is_none());
            let _ = fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn reuse_rejects_modified_constituent_payload_with_same_granule_and_grid() {
        let _lock = lock_hdf5_test();
        let dir = test_temp_dir("reuse_modified_input_payload");
        let (f73, f74) = write_synthetic_rslc_pair_for_test(&dir, gid_73(), 73, gid_74(), 74, 163);
        let aoi = Some([94.0, 29.1, 94.9, 29.9]);
        let out_dir = dir.join("out");

        let first = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
            input_paths: vec![f73.clone(), f74.clone()],
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: aoi,
            output_dir: out_dir.clone(),
            output_filename: None,
        })
        .expect("initial concat should succeed");
        assert!(!first.collision_renamed);
        let first_bytes = fs::read(&first.output_path).unwrap();

        // Read original complex64 sample at (0, 0) from frame 73, then overwrite it in place
        // (same granule ID, same bbox, same shape/grid extents, different SLC payload!).
        let hh_path = "/science/LSAR/RSLC/swaths/frequencyA/HH";
        let orig_re: f32;
        let modified_re: f32 = 42.5;
        {
            let h5 = H5File::open_rw(&f73).unwrap();
            let ds = h5.dataset(hh_path).unwrap();
            let mut raw = read_2d_rows_raw(&ds, 0, 20, 0, 16, 8).unwrap();
            orig_re = f32::from_le_bytes(raw[0..4].try_into().unwrap());
            assert!((orig_re - modified_re).abs() > 1.0);
            raw[0..4].copy_from_slice(&modified_re.to_le_bytes());
            let _guard = hdf5_sys::LOCK.lock();
            unsafe {
                let tid = H5Dget_type(ds.id());
                assert!(tid >= 0);
                assert!(
                    H5Dwrite(
                        ds.id(),
                        tid,
                        hdf5_sys::h5s::H5S_ALL,
                        hdf5_sys::h5s::H5S_ALL,
                        hdf5_sys::h5p::H5P_DEFAULT,
                        raw.as_ptr().cast(),
                    ) >= 0
                );
                H5Tclose(tid);
            }
            h5.flush().unwrap();
        }

        let second = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
            input_paths: vec![f73, f74],
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: aoi,
            output_dir: out_dir,
            output_filename: None,
        })
        .expect("modified constituent SLC payload must produce a fresh suffixed artifact");
        assert_ne!(
            second.concat_fingerprint, first.concat_fingerprint,
            "modified constituent file must produce a distinct concat_fingerprint"
        );
        assert!(
            second.collision_renamed,
            "second run must promote via no-clobber suffixed filename"
        );
        assert_ne!(second.output_path, first.output_path);
        // Existing canonical file must remain untouched.
        assert_eq!(fs::read(&first.output_path).unwrap(), first_bytes);

        // Fresh output must contain the modified SLC sample (0, 0).
        let fresh_h5 = H5File::open(&second.output_path).unwrap();
        let fresh_ds = fresh_h5.dataset(hh_path).unwrap();
        let fresh_raw = read_2d_rows_raw(&fresh_ds, 0, 1, 0, 1, 8).unwrap();
        let fresh_re = f32::from_le_bytes(fresh_raw[0..4].try_into().unwrap());
        assert!(
            (fresh_re - modified_re).abs() < 1e-4,
            "expected modified re={modified_re}, got {fresh_re}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rslc_concat_handles_trailing_frame_contained_narrower_slant_range() {
        let _lock = lock_hdf5_test();
        let dir = test_temp_dir("concat-contained-narrow");
        let f13 = dir.join("NISAR_L1_PR_RSLC_037_155_A_013_2005_DHDH_A_20261209T223104_20261209T223138_P05036_N_F_J_001_SUBSET.h5");
        let f14 = dir.join("NISAR_L1_PR_RSLC_037_155_A_014_2005_DHDH_A_20261209T223137_20261209T223212_P05036_N_F_J_001_SUBSET.h5");
        let out_dir = dir.join("out");
        let dt = 0.001_f64;
        let dr = 6.25_f64;
        let sr0 = 1_025_000.0_f64;
        // Mirror real F013 + F014 containment: F013 has 1024 rows x 64 cols;
        // F014 starts at row 912 and only has 96 rows x 32 cols (ends 16 rows BEFORE F013's end!).
        // Naive overlap math computes 1024 - 912 = 112 > 96 and crashes H5Dread 16 rows past EOF.
        synth_fixture::write_synth_rslc(&synth_fixture::SynthFrameSpec {
            path: f13.clone(),
            band: "LSAR",
            granule_id: "NISAR_L1_PR_RSLC_037_155_A_013_2005_DHDH_A_20261209T223104_20261209T223138_P05036_N_F_J_001",
            frame_number: 13,
            track: 155,
            pass_dir: "Ascending",
            epoch_units: "seconds since 2026-12-09T00:00:00",
            az_start_s: 81_093.0,
            az_len: 1024,
            dt,
            sr_start_m: sr0,
            sr_len: 64,
            dr,
            freqs: &["frequencyA"],
            pols: &["HH"],
            use_complex32: false,
            phase_shift_rad: 0.0,
            noise_amp: 0.0,
            flip_quats: false,
            orbit_pos_offset_m: 0.0,
            geo_sr_jitter_m: 0.0,
            geo_bbox: [102.0, 23.1, 102.3, 23.4],
            center_freq_hz: 1.257_5e9,
            range_bw_hz: 20e6,
            valid_sample_range: [0, 64],
            has_exc_flag: 0,
            ident_start_utc: "2026-12-09T22:31:33.000000",
            ident_end_utc: "2026-12-09T22:31:34.024000",
        });
        synth_fixture::write_synth_rslc(&synth_fixture::SynthFrameSpec {
            path: f14.clone(),
            band: "LSAR",
            granule_id: "NISAR_L1_PR_RSLC_037_155_A_014_2005_DHDH_A_20261209T223137_20261209T223212_P05036_N_F_J_001",
            frame_number: 14,
            track: 155,
            pass_dir: "Ascending",
            epoch_units: "seconds since 2026-12-09T00:00:00",
            az_start_s: 81_093.0 + 912.0 * dt,
            az_len: 96,
            dt,
            sr_start_m: sr0 + 16.0 * dr,
            sr_len: 32,
            dr,
            freqs: &["frequencyA"],
            pols: &["HH"],
            use_complex32: false,
            phase_shift_rad: 0.0,
            noise_amp: 0.0,
            flip_quats: false,
            orbit_pos_offset_m: 0.0,
            geo_sr_jitter_m: 0.0,
            geo_bbox: [102.05, 23.2, 102.2, 23.35],
            center_freq_hz: 1.257_5e9,
            range_bw_hz: 20e6,
            valid_sample_range: [0, 32],
            has_exc_flag: 0,
            ident_start_utc: "2026-12-09T22:31:33.912000",
            ident_end_utc: "2026-12-09T22:31:34.008000",
        });

        // Align F014's synthetic geolocationGrid inside F013's span so the test faithfully
        // mirrors full containment in geolocationGrid as well as swaths.
        {
            let h14 = H5File::open_rw(&f14).unwrap();
            let g14 = h14
                .group("/science/LSAR/RSLC/metadata/geolocationGrid")
                .unwrap();
            let gzt14: Vec<f64> = (0..5).map(|i| 81_093.912 + (i as f64) * 0.02).collect();
            g14.dataset("zeroDopplerTime")
                .unwrap()
                .write_raw(&gzt14)
                .unwrap();
            let gsr14: Vec<f64> = (0..5)
                .map(|c| sr0 + 10.0 * dr + (c as f64) * 200.0)
                .collect();
            g14.dataset("slantRange")
                .unwrap()
                .write_raw(&gsr14)
                .unwrap();
            h14.flush().unwrap();
        }

        let req = NisarRslcConcatRequest {
            input_paths: vec![f13.clone(), f14.clone()],
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: Some([102.0, 23.1, 102.3, 23.4]),
            output_dir: out_dir.clone(),
            output_filename: None,
        };
        let res = execute_nisar_rslc_concat(&req)
            .expect("contained trailing F014 narrower than F013 must concat cleanly");
        assert_eq!(res.total_azimuth_lines, 1024);
        assert_eq!(res.frequency_shapes["frequencyA"], [1024, 64]);
        assert_eq!(res.seam_stats.len(), 1);
        assert_eq!(res.seam_stats[0].overlap_lines, 96);
        assert!(res.seam_stats[0].complex_coherence > 0.999);
        assert!(res.seam_stats[0].cut_row_global <= 1024);

        // Verify bit-exact match with F013 across all 1024 x 64 pixels (including final 16 rows).
        let src13 = H5File::open(&f13).unwrap();
        let out_h5 = H5File::open(&res.output_path).unwrap();
        let src_zt = read_f64_1d(
            &src13.group("/science/LSAR/RSLC/swaths").unwrap(),
            "zeroDopplerTime",
        )
        .unwrap();
        let out_zt = read_f64_1d(
            &out_h5.group("/science/LSAR/RSLC/swaths").unwrap(),
            "zeroDopplerTime",
        )
        .unwrap();
        assert_eq!(out_zt, src_zt);
        let src_hh = read_2d_rows_raw(
            &src13
                .dataset("/science/LSAR/RSLC/swaths/frequencyA/HH")
                .unwrap(),
            0,
            1024,
            0,
            64,
            8,
        )
        .unwrap();
        let out_hh = read_2d_rows_raw(
            &out_h5
                .dataset("/science/LSAR/RSLC/swaths/frequencyA/HH")
                .unwrap(),
            0,
            1024,
            0,
            64,
            8,
        )
        .unwrap();
        assert_eq!(out_hh, src_hh);

        // Verify geolocationGrid preserved F013's full trailing extent (not truncated at F014 midpoint).
        let src_gzt = read_f64_1d(
            &src13
                .group("/science/LSAR/RSLC/metadata/geolocationGrid")
                .unwrap(),
            "zeroDopplerTime",
        )
        .unwrap();
        let out_gzt = read_f64_1d(
            &out_h5
                .group("/science/LSAR/RSLC/metadata/geolocationGrid")
                .unwrap(),
            "zeroDopplerTime",
        )
        .unwrap();
        assert_eq!(out_gzt, src_gzt);

        // Reuse check must succeed identically.
        let reused = execute_nisar_rslc_concat(&req).expect("reuse check must pass");
        assert_eq!(reused.output_path, res.output_path);
        assert_eq!(reused.concat_fingerprint, res.concat_fingerprint);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rslc_concat_handles_trailing_frame_contained_wider_slant_range() {
        let _lock = lock_hdf5_test();
        let dir = test_temp_dir("concat-contained-wider");
        let f13 = dir.join("NISAR_L1_PR_RSLC_037_155_A_013_2005_DHDH_A_20261209T223104_20261209T223138_P05036_N_F_J_001_SUBSET.h5");
        let f14 = dir.join("NISAR_L1_PR_RSLC_037_155_A_014_2005_DHDH_A_20261209T223137_20261209T223212_P05036_N_F_J_001_SUBSET.h5");
        let out_dir = dir.join("out");
        let dt = 0.001_f64;
        let dr = 6.25_f64;
        let sr_min = 1_025_000.0_f64;
        // F013: rows [0, 640), cols [10, 42) (len 32)
        // F014: rows [400, 560), cols [0, 52) (len 52 — extends wider on BOTH sides!)
        synth_fixture::write_synth_rslc(&synth_fixture::SynthFrameSpec {
            path: f13.clone(),
            band: "LSAR",
            granule_id: "NISAR_L1_PR_RSLC_037_155_A_013_2005_DHDH_A_20261209T223104_20261209T223138_P05036_N_F_J_001",
            frame_number: 13,
            track: 155,
            pass_dir: "Ascending",
            epoch_units: "seconds since 2026-12-09T00:00:00",
            az_start_s: 100.0,
            az_len: 640,
            dt,
            sr_start_m: sr_min + 10.0 * dr,
            sr_len: 32,
            dr,
            freqs: &["frequencyA"],
            pols: &["HH"],
            use_complex32: false,
            phase_shift_rad: 0.0,
            noise_amp: 0.0,
            flip_quats: false,
            orbit_pos_offset_m: 0.0,
            geo_sr_jitter_m: 0.0,
            geo_bbox: [102.05, 23.1, 102.25, 23.4],
            center_freq_hz: 1.257_5e9,
            range_bw_hz: 20e6,
            valid_sample_range: [0, 32],
            has_exc_flag: 0,
            ident_start_utc: "2026-12-09T00:01:40.000000",
            ident_end_utc: "2026-12-09T00:01:40.640000",
        });
        synth_fixture::write_synth_rslc(&synth_fixture::SynthFrameSpec {
            path: f14.clone(),
            band: "LSAR",
            granule_id: "NISAR_L1_PR_RSLC_037_155_A_014_2005_DHDH_A_20261209T223137_20261209T223212_P05036_N_F_J_001",
            frame_number: 14,
            track: 155,
            pass_dir: "Ascending",
            epoch_units: "seconds since 2026-12-09T00:00:00",
            az_start_s: 100.0 + 400.0 * dt,
            az_len: 160,
            dt,
            sr_start_m: sr_min,
            sr_len: 52,
            dr,
            freqs: &["frequencyA"],
            pols: &["HH"],
            use_complex32: false,
            phase_shift_rad: 0.0,
            noise_amp: 0.0,
            flip_quats: false,
            orbit_pos_offset_m: 0.0,
            geo_sr_jitter_m: 0.0,
            geo_bbox: [102.0, 23.2, 102.3, 23.35],
            center_freq_hz: 1.257_5e9,
            range_bw_hz: 20e6,
            valid_sample_range: [0, 52],
            has_exc_flag: 1,
            ident_start_utc: "2026-12-09T00:01:40.400000",
            ident_end_utc: "2026-12-09T00:01:40.560000",
        });

        let res = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
            input_paths: vec![f13.clone(), f14.clone()],
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: Some([102.05, 23.1, 102.25, 23.4]),
            output_dir: out_dir,
            output_filename: None,
        })
        .expect("contained wider F014 must fill uncovered slant-range wings");
        assert_eq!(res.total_azimuth_lines, 640);
        assert_eq!(res.frequency_shapes["frequencyA"], [640, 52]);
        assert_eq!(res.seam_stats[0].overlap_lines, 160);

        let src14 = H5File::open(&f14).unwrap();
        let out_h5 = H5File::open(&res.output_path).unwrap();
        let out_hh_ds = out_h5
            .dataset("/science/LSAR/RSLC/swaths/frequencyA/HH")
            .unwrap();
        let src14_hh_ds = src14
            .dataset("/science/LSAR/RSLC/swaths/frequencyA/HH")
            .unwrap();

        // Check left wing [0..10) and right wing [42..52) on F014's rows [400..560) match F014 bit-exact.
        let out_left = read_2d_rows_raw(&out_hh_ds, 400, 160, 0, 10, 8).unwrap();
        let src_left = read_2d_rows_raw(&src14_hh_ds, 0, 160, 0, 10, 8).unwrap();
        assert_eq!(out_left, src_left);
        let out_right = read_2d_rows_raw(&out_hh_ds, 400, 160, 42, 10, 8).unwrap();
        let src_right = read_2d_rows_raw(&src14_hh_ds, 0, 160, 42, 10, 8).unwrap();
        assert_eq!(out_right, src_right);

        // Rows outside F014's span (e.g., rows 560..640) keep left/right wings zero-padded.
        let out_tail_left = read_2d_rows_raw(&out_hh_ds, 560, 80, 0, 10, 8).unwrap();
        assert!(out_tail_left.iter().all(|&b| b == 0));

        // inputDataExceptionMask wings on rows [400..560) must carry F014's exception value (2u16).
        let out_mask_left = read_2d_rows_raw(
            &out_h5
                .dataset("/science/LSAR/RSLC/swaths/frequencyA/inputDataExceptionMask")
                .unwrap(),
            400,
            160,
            0,
            10,
            2,
        )
        .unwrap();
        assert!(out_mask_left
            .as_chunks::<2>()
            .0
            .iter()
            .all(|c| u16::from_le_bytes(*c) == 2));

        // validSamplesSubSwath1 on row 450 must expand to [0, 52], while row 10 stays [10, 42].
        let (_, vs_bytes, _) = read_dataset_raw_bytes(
            &out_h5
                .dataset("/science/LSAR/RSLC/swaths/frequencyA/validSamplesSubSwath1")
                .unwrap(),
        )
        .unwrap();
        let row10_s = u32::from_le_bytes(vs_bytes[10 * 8..10 * 8 + 4].try_into().unwrap());
        let row10_e = u32::from_le_bytes(vs_bytes[10 * 8 + 4..10 * 8 + 8].try_into().unwrap());
        let row450_s = u32::from_le_bytes(vs_bytes[450 * 8..450 * 8 + 4].try_into().unwrap());
        let row450_e = u32::from_le_bytes(vs_bytes[450 * 8 + 4..450 * 8 + 8].try_into().unwrap());
        assert_eq!((row10_s, row10_e), (10, 42));
        assert_eq!((row450_s, row450_e), (0, 52));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rslc_concat_handles_leading_frame_contained_in_trailing_frame() {
        let _lock = lock_hdf5_test();
        let dir = test_temp_dir("concat-leading-contained");
        let f13 = dir.join("NISAR_L1_PR_RSLC_037_155_A_013_2005_DHDH_A_20261209T223104_20261209T223138_P05036_N_F_J_001_SUBSET.h5");
        let f14 = dir.join("NISAR_L1_PR_RSLC_037_155_A_014_2005_DHDH_A_20261209T223137_20261209T223212_P05036_N_F_J_001_SUBSET.h5");
        let out_dir = dir.join("out");
        let dt = 0.001_f64;
        let dr = 6.25_f64;
        let sr0 = 1_025_000.0_f64;
        // F013 starts AFTER F014 (row 100) and ends BEFORE F014 (row 228 < 600).
        synth_fixture::write_synth_rslc(&synth_fixture::SynthFrameSpec {
            path: f13.clone(),
            band: "LSAR",
            granule_id: "NISAR_L1_PR_RSLC_037_155_A_013_2005_DHDH_A_20261209T223104_20261209T223138_P05036_N_F_J_001",
            frame_number: 13,
            track: 155,
            pass_dir: "Ascending",
            epoch_units: "seconds since 2026-12-09T00:00:00",
            az_start_s: 100.0 + 100.0 * dt,
            az_len: 128,
            dt,
            sr_start_m: sr0,
            sr_len: 32,
            dr,
            freqs: &["frequencyA"],
            pols: &["HH"],
            use_complex32: false,
            phase_shift_rad: 0.0,
            noise_amp: 0.0,
            flip_quats: false,
            orbit_pos_offset_m: 0.0,
            geo_sr_jitter_m: 0.0,
            geo_bbox: [102.0, 23.15, 102.2, 23.3],
            center_freq_hz: 1.257_5e9,
            range_bw_hz: 20e6,
            valid_sample_range: [0, 32],
            has_exc_flag: 0,
            ident_start_utc: "2026-12-09T00:01:40.100000",
            ident_end_utc: "2026-12-09T00:01:40.228000",
        });
        synth_fixture::write_synth_rslc(&synth_fixture::SynthFrameSpec {
            path: f14.clone(),
            band: "LSAR",
            granule_id: "NISAR_L1_PR_RSLC_037_155_A_014_2005_DHDH_A_20261209T223137_20261209T223212_P05036_N_F_J_001",
            frame_number: 14,
            track: 155,
            pass_dir: "Ascending",
            epoch_units: "seconds since 2026-12-09T00:00:00",
            az_start_s: 100.0,
            az_len: 600,
            dt,
            sr_start_m: sr0,
            sr_len: 48,
            dr,
            freqs: &["frequencyA"],
            pols: &["HH"],
            use_complex32: false,
            phase_shift_rad: 0.0,
            noise_amp: 0.0,
            flip_quats: false,
            orbit_pos_offset_m: 0.0,
            geo_sr_jitter_m: 0.0,
            geo_bbox: [102.0, 23.1, 102.3, 23.4],
            center_freq_hz: 1.257_5e9,
            range_bw_hz: 20e6,
            valid_sample_range: [0, 48],
            has_exc_flag: 0,
            ident_start_utc: "2026-12-09T00:01:40.000000",
            ident_end_utc: "2026-12-09T00:01:40.600000",
        });

        let res = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
            input_paths: vec![f13, f14.clone()],
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: Some([102.0, 23.1, 102.3, 23.4]),
            output_dir: out_dir,
            output_filename: None,
        })
        .expect("leading frame contained inside trailing frame must concat cleanly");
        assert_eq!(res.total_azimuth_lines, 600);
        assert_eq!(res.frequency_shapes["frequencyA"], [600, 48]);
        assert_eq!(res.seam_stats[0].overlap_lines, 128);

        let src14 = H5File::open(&f14).unwrap();
        let out_h5 = H5File::open(&res.output_path).unwrap();
        let src_hh = read_2d_rows_raw(
            &src14
                .dataset("/science/LSAR/RSLC/swaths/frequencyA/HH")
                .unwrap(),
            0,
            600,
            0,
            48,
            8,
        )
        .unwrap();
        let out_hh = read_2d_rows_raw(
            &out_h5
                .dataset("/science/LSAR/RSLC/swaths/frequencyA/HH")
                .unwrap(),
            0,
            600,
            0,
            48,
            8,
        )
        .unwrap();
        assert_eq!(out_hh, src_hh);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rslc_concat_handles_three_frame_chain_with_contained_middle_frame() {
        let _lock = lock_hdf5_test();
        let dir = test_temp_dir("concat-3frame-contained-mid");
        let f12 = dir.join("NISAR_L1_PR_RSLC_037_155_A_012_2005_DHDH_A_20261209T223030_20261209T223105_P05036_N_F_J_001_SUBSET.h5");
        let f13 = dir.join("NISAR_L1_PR_RSLC_037_155_A_013_2005_DHDH_A_20261209T223104_20261209T223138_P05036_N_F_J_001_SUBSET.h5");
        let f14 = dir.join("NISAR_L1_PR_RSLC_037_155_A_014_2005_DHDH_A_20261209T223137_20261209T223212_P05036_N_F_J_001_SUBSET.h5");
        let out_dir = dir.join("out");
        let dt = 0.001_f64;
        let dr = 6.25_f64;
        let sr0 = 1_025_000.0_f64;
        // F12: [0, 320), cols [0, 32)
        // F13: [180, 260) (contained in F12!), cols [0, 48) (wider in slant range!)
        // F14: [290, 520) (starts AFTER F13 ends at 260, but overlaps F12 [290, 320)!), cols [0, 32)
        for (path, fnum, gid, az_s, az_n, sr_n, bbox, s_utc, e_utc) in [
            (
                &f12,
                12u32,
                "NISAR_L1_PR_RSLC_037_155_A_012_2005_DHDH_A_20261209T223030_20261209T223105_P05036_N_F_J_001",
                100.0,
                320usize,
                32usize,
                [102.0, 23.0, 102.2, 23.2],
                "2026-12-09T00:01:40.000000",
                "2026-12-09T00:01:40.320000",
            ),
            (
                &f13,
                13u32,
                "NISAR_L1_PR_RSLC_037_155_A_013_2005_DHDH_A_20261209T223104_20261209T223138_P05036_N_F_J_001",
                100.0 + 180.0 * dt,
                80usize,
                48usize,
                [102.0, 23.1, 102.3, 23.18],
                "2026-12-09T00:01:40.180000",
                "2026-12-09T00:01:40.260000",
            ),
            (
                &f14,
                14u32,
                "NISAR_L1_PR_RSLC_037_155_A_014_2005_DHDH_A_20261209T223137_20261209T223212_P05036_N_F_J_001",
                100.0 + 290.0 * dt,
                230usize,
                32usize,
                [102.0, 23.19, 102.2, 23.4],
                "2026-12-09T00:01:40.290000",
                "2026-12-09T00:01:40.520000",
            ),
        ] {
            synth_fixture::write_synth_rslc(&synth_fixture::SynthFrameSpec {
                path: path.clone(),
                band: "LSAR",
                granule_id: gid,
                frame_number: fnum,
                track: 155,
                pass_dir: "Ascending",
                epoch_units: "seconds since 2026-12-09T00:00:00",
                az_start_s: az_s,
                az_len: az_n,
                dt,
                sr_start_m: sr0,
                sr_len: sr_n,
                dr,
                freqs: &["frequencyA"],
                pols: &["HH"],
                use_complex32: false,
                phase_shift_rad: 0.0,
                noise_amp: 0.0,
                flip_quats: false,
                orbit_pos_offset_m: 0.0,
                geo_sr_jitter_m: 0.0,
                geo_bbox: bbox,
                center_freq_hz: 1.257_5e9,
                range_bw_hz: 20e6,
                valid_sample_range: [0, sr_n as u32],
                has_exc_flag: 0,
                ident_start_utc: s_utc,
                ident_end_utc: e_utc,
            });
        }

        let res = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
            input_paths: vec![f12, f13.clone(), f14.clone()],
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: Some([102.0, 23.0, 102.2, 23.4]),
            output_dir: out_dir,
            output_filename: None,
        })
        .expect("3-frame chain with contained middle frame must succeed without false gap");
        assert_eq!(res.total_azimuth_lines, 520);
        assert_eq!(res.frequency_shapes["frequencyA"], [520, 48]);
        assert_eq!(res.frame_numbers, vec![12, 13, 14]);
        // Two seams: envelope F12-F14 (30 lines) and contained F12-F13 (80 lines).
        assert_eq!(res.seam_stats.len(), 2);

        let out_h5 = H5File::open(&res.output_path).unwrap();
        let src13 = H5File::open(&f13).unwrap();
        let src14 = H5File::open(&f14).unwrap();
        // Contained F13's wider wing [32..48) on rows [180..260) must be preserved.
        let out_wing = read_2d_rows_raw(
            &out_h5
                .dataset("/science/LSAR/RSLC/swaths/frequencyA/HH")
                .unwrap(),
            180,
            80,
            32,
            16,
            8,
        )
        .unwrap();
        let src13_wing = read_2d_rows_raw(
            &src13
                .dataset("/science/LSAR/RSLC/swaths/frequencyA/HH")
                .unwrap(),
            0,
            80,
            32,
            16,
            8,
        )
        .unwrap();
        assert_eq!(out_wing, src13_wing);
        // Extending tail from F14 [320..520) cols [0..32) must match F14 bit-exactly.
        let out_tail = read_2d_rows_raw(
            &out_h5
                .dataset("/science/LSAR/RSLC/swaths/frequencyA/HH")
                .unwrap(),
            320,
            200,
            0,
            32,
            8,
        )
        .unwrap();
        let src14_tail = read_2d_rows_raw(
            &src14
                .dataset("/science/LSAR/RSLC/swaths/frequencyA/HH")
                .unwrap(),
            30,
            200,
            0,
            32,
            8,
        )
        .unwrap();
        assert_eq!(out_tail, src14_tail);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_2d_rows_raw_rejects_out_of_bounds_hyperslab() {
        let _lock = lock_hdf5_test();
        let dir = test_temp_dir("hyperslab-oob-guard");
        let path = dir.join("small.h5");
        let f = H5File::create(&path).unwrap();
        f.new_dataset::<f32>()
            .shape([16, 8])
            .create("data")
            .unwrap()
            .write_raw(&vec![1.0_f32; 16 * 8])
            .unwrap();
        f.flush().unwrap();
        let ds = f.dataset("data").unwrap();
        let err_row = read_2d_rows_raw(&ds, 12, 8, 0, 8, 4).unwrap_err();
        assert!(
            err_row.contains("out of bounds"),
            "unexpected error: {err_row}"
        );
        let err_col = read_2d_rows_raw(&ds, 0, 4, 6, 4, 4).unwrap_err();
        assert!(
            err_col.contains("out of bounds"),
            "unexpected error: {err_col}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rslc_concat_reanchors_phase_when_contained_frame_is_primary_anchor() {
        let _lock = lock_hdf5_test();
        let dir = test_temp_dir("concat-contained-anchor-phase");
        let f13 = dir.join("NISAR_L1_PR_RSLC_037_155_A_013_2005_DHDH_A_20261209T223104_20261209T223138_P05036_N_F_J_001_SUBSET.h5");
        let f14 = dir.join("NISAR_L1_PR_RSLC_037_155_A_014_2005_DHDH_A_20261209T223137_20261209T223212_P05036_N_F_J_001_SUBSET.h5");
        let out_dir = dir.join("out");
        let dt = 0.001_f64;
        let dr = 6.25_f64;
        let sr0 = 1_025_000.0_f64;
        // F13 covers [0, 300) with phase shift 0.0; F14 is contained [100, 200) with phase shift 0.35 rad.
        // AOI overlaps F14 strongly so F14 is selected as primary anchor despite being shorter?
        // Note: bbox intersection with F13 vs F14: both cover [102.05..102.15, 23.2..23.25], so tie-break picks longer F13;
        // either way the anchor frame must have 0.0 rotation and overlap phase diff must align cleanly.
        synth_fixture::write_synth_rslc(&synth_fixture::SynthFrameSpec {
            path: f13.clone(),
            band: "LSAR",
            granule_id: "NISAR_L1_PR_RSLC_037_155_A_013_2005_DHDH_A_20261209T223104_20261209T223138_P05036_N_F_J_001",
            frame_number: 13,
            track: 155,
            pass_dir: "Ascending",
            epoch_units: "seconds since 2026-12-09T00:00:00",
            az_start_s: 100.0,
            az_len: 300,
            dt,
            sr_start_m: sr0,
            sr_len: 32,
            dr,
            freqs: &["frequencyA"],
            pols: &["HH"],
            use_complex32: false,
            phase_shift_rad: 0.0,
            noise_amp: 0.0,
            flip_quats: false,
            orbit_pos_offset_m: 0.0,
            geo_sr_jitter_m: 0.0,
            geo_bbox: [102.0, 23.1, 102.3, 23.4],
            center_freq_hz: 1.257_5e9,
            range_bw_hz: 20e6,
            valid_sample_range: [0, 32],
            has_exc_flag: 0,
            ident_start_utc: "2026-12-09T00:01:40.000000",
            ident_end_utc: "2026-12-09T00:01:40.300000",
        });
        synth_fixture::write_synth_rslc(&synth_fixture::SynthFrameSpec {
            path: f14.clone(),
            band: "LSAR",
            granule_id: "NISAR_L1_PR_RSLC_037_155_A_014_2005_DHDH_A_20261209T223137_20261209T223212_P05036_N_F_J_001",
            frame_number: 14,
            track: 155,
            pass_dir: "Ascending",
            epoch_units: "seconds since 2026-12-09T00:00:00",
            az_start_s: 100.0 + 100.0 * dt,
            az_len: 100,
            dt,
            sr_start_m: sr0,
            sr_len: 32,
            dr,
            freqs: &["frequencyA"],
            pols: &["HH"],
            use_complex32: false,
            phase_shift_rad: 0.35,
            noise_amp: 0.0,
            flip_quats: false,
            orbit_pos_offset_m: 0.0,
            geo_sr_jitter_m: 0.0,
            geo_bbox: [102.05, 23.2, 102.15, 23.25],
            center_freq_hz: 1.257_5e9,
            range_bw_hz: 20e6,
            valid_sample_range: [0, 32],
            has_exc_flag: 0,
            ident_start_utc: "2026-12-09T00:01:40.100000",
            ident_end_utc: "2026-12-09T00:01:40.200000",
        });

        let res = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
            input_paths: vec![f13, f14],
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: Some([102.05, 23.2, 102.15, 23.25]),
            output_dir: out_dir,
            output_filename: None,
        })
        .expect("contained overlap with phase shift must reconcile cleanly");
        assert_eq!(res.seam_stats.len(), 1);
        assert_eq!(res.seam_stats[0].overlap_lines, 100);
        assert!(res.seam_stats[0].phase_correction_applied_rad.abs() > 0.3);
        assert!(!res.warnings.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rslc_concat_preserves_contained_wings_across_envelope_seam_change() {
        let _lock = lock_hdf5_test();
        let dir = test_temp_dir("concat-wings-across-seam");
        let f12 = dir.join("NISAR_L1_PR_RSLC_037_155_A_012_2005_DHDH_A_20261209T223030_20261209T223105_P05036_N_F_J_001_SUBSET.h5");
        let f13 = dir.join("NISAR_L1_PR_RSLC_037_155_A_013_2005_DHDH_A_20261209T223104_20261209T223138_P05036_N_F_J_001_SUBSET.h5");
        let f14 = dir.join("NISAR_L1_PR_RSLC_037_155_A_014_2005_DHDH_A_20261209T223137_20261209T223212_P05036_N_F_J_001_SUBSET.h5");
        let out_dir = dir.join("out");
        let dt = 0.001_f64;
        let dr = 6.25_f64;
        let sr_min = 1_025_000.0_f64;
        // F12: [0, 100), cols [10, 42) (len 32)
        // F13 (wide contained): [60, 100), cols [0, 52) (left wing [0..10), right wing [42..52))
        // F14: [80, 150), cols [10, 42) (len 32) -> seam cut between F12 & F14 is row 90!
        // Rows [90, 100) are owned by F14, NOT F12 — F13's wings MUST survive on rows [90, 100) too!
        for (path, fnum, gid, az_s, az_n, sr_s, sr_n, bbox, s_utc, e_utc) in [
            (
                &f12,
                12u32,
                "NISAR_L1_PR_RSLC_037_155_A_012_2005_DHDH_A_20261209T223030_20261209T223105_P05036_N_F_J_001",
                100.0,
                100usize,
                sr_min + 10.0 * dr,
                32usize,
                [102.05, 23.0, 102.25, 23.2],
                "2026-12-09T00:01:40.000000",
                "2026-12-09T00:01:40.100000",
            ),
            (
                &f13,
                13u32,
                "NISAR_L1_PR_RSLC_037_155_A_013_2005_DHDH_A_20261209T223104_20261209T223138_P05036_N_F_J_001",
                100.0 + 60.0 * dt,
                40usize,
                sr_min,
                52usize,
                [101.95, 23.1, 102.35, 23.2],
                "2026-12-09T00:01:40.060000",
                "2026-12-09T00:01:40.100000",
            ),
            (
                &f14,
                14u32,
                "NISAR_L1_PR_RSLC_037_155_A_014_2005_DHDH_A_20261209T223137_20261209T223212_P05036_N_F_J_001",
                100.0 + 80.0 * dt,
                70usize,
                sr_min + 10.0 * dr,
                32usize,
                [102.05, 23.15, 102.25, 23.35],
                "2026-12-09T00:01:40.080000",
                "2026-12-09T00:01:40.150000",
            ),
        ] {
            synth_fixture::write_synth_rslc(&synth_fixture::SynthFrameSpec {
                path: path.clone(),
                band: "LSAR",
                granule_id: gid,
                frame_number: fnum,
                track: 155,
                pass_dir: "Ascending",
                epoch_units: "seconds since 2026-12-09T00:00:00",
                az_start_s: az_s,
                az_len: az_n,
                dt,
                sr_start_m: sr_s,
                sr_len: sr_n,
                dr,
                freqs: &["frequencyA"],
                pols: &["HH"],
                use_complex32: false,
                phase_shift_rad: 0.0,
                noise_amp: 0.0,
                flip_quats: false,
                orbit_pos_offset_m: 0.0,
                geo_sr_jitter_m: 0.0,
                geo_bbox: bbox,
                center_freq_hz: 1.257_5e9,
                range_bw_hz: 20e6,
                valid_sample_range: [0, sr_n as u32],
                has_exc_flag: 0,
                ident_start_utc: s_utc,
                ident_end_utc: e_utc,
            });
        }

        let res = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
            input_paths: vec![f12, f13.clone(), f14],
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: Some([102.0, 23.0, 102.3, 23.35]),
            output_dir: out_dir,
            output_filename: None,
        })
        .expect("3-frame wide contained wings across seam cut must succeed");
        assert_eq!(res.total_azimuth_lines, 150);
        assert_eq!(res.frequency_shapes["frequencyA"], [150, 52]);
        // Must verify F13 against BOTH F12 (rows 60..90) AND F14 (rows 90..100).
        assert!(
            res.seam_stats
                .iter()
                .any(|s| s.left_frame == 12 && s.right_frame == 13 && s.overlap_lines == 30),
            "missing F12-F13 overlap check: {:?}",
            res.seam_stats
        );
        assert!(
            res.seam_stats
                .iter()
                .any(|s| s.left_frame == 14 && s.right_frame == 13 && s.overlap_lines == 10),
            "missing F14-F13 overlap check: {:?}",
            res.seam_stats
        );

        let out_h5 = H5File::open(&res.output_path).unwrap();
        let src13 = H5File::open(&f13).unwrap();
        let out_ds = out_h5
            .dataset("/science/LSAR/RSLC/swaths/frequencyA/HH")
            .unwrap();
        let src13_ds = src13
            .dataset("/science/LSAR/RSLC/swaths/frequencyA/HH")
            .unwrap();

        // Rows [60..100) including rows [90..100) owned by F14 MUST retain F13's left & right wings.
        let out_left = read_2d_rows_raw(&out_ds, 60, 40, 0, 10, 8).unwrap();
        let src_left = read_2d_rows_raw(&src13_ds, 0, 40, 0, 10, 8).unwrap();
        assert_eq!(out_left, src_left, "left wing lost across seam cut 90");
        let out_right = read_2d_rows_raw(&out_ds, 60, 40, 42, 10, 8).unwrap();
        let src_right = read_2d_rows_raw(&src13_ds, 0, 40, 42, 10, 8).unwrap();
        assert_eq!(out_right, src_right, "right wing lost across seam cut 90");

        // boundingPolygon MUST cover F13's wider longitude bounds [101.95, 102.35].
        let out_bbox = parse_wkt_bbox(&res.bounding_polygon_wkt).expect("valid WKT bbox");
        assert!(
            out_bbox[0] <= 101.95 + 1e-6,
            "west bbox understated: {out_bbox:?}"
        );
        assert!(
            out_bbox[2] >= 102.35 - 1e-6,
            "east bbox understated: {out_bbox:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rslc_concat_keeps_uncopied_interior_mask_zero_and_never_bridges_valid_samples() {
        let _lock = lock_hdf5_test();
        let dir = test_temp_dir("concat-no-bridge-interior");
        let f13 = dir.join("NISAR_L1_PR_RSLC_037_155_A_013_2005_DHDH_A_20261209T223104_20261209T223138_P05036_N_F_J_001_SUBSET.h5");
        let f14 = dir.join("NISAR_L1_PR_RSLC_037_155_A_014_2005_DHDH_A_20261209T223137_20261209T223212_P05036_N_F_J_001_SUBSET.h5");
        let out_dir = dir.join("out");
        let dt = 0.001_f64;
        let dr = 6.25_f64;
        let sr0 = 1_025_000.0_f64;
        // F13: cols [0, 20), validSamplesSubSwath1 = [0, 15) (cols 15..20 are INVALID inside owner!).
        // F14 (contained): cols [0, 40), validSamplesSubSwath1 = [0, 40).
        // Must NOT bridge validSamplesSubSwath1 across the invalid interior [15, 20)!
        // Mask in F13 is 0 everywhere (valid), mask in F14 wing [20, 40) is 2u16.
        synth_fixture::write_synth_rslc(&synth_fixture::SynthFrameSpec {
            path: f13.clone(),
            band: "LSAR",
            granule_id: "NISAR_L1_PR_RSLC_037_155_A_013_2005_DHDH_A_20261209T223104_20261209T223138_P05036_N_F_J_001",
            frame_number: 13,
            track: 155,
            pass_dir: "Ascending",
            epoch_units: "seconds since 2026-12-09T00:00:00",
            az_start_s: 100.0,
            az_len: 100,
            dt,
            sr_start_m: sr0,
            sr_len: 20,
            dr,
            freqs: &["frequencyA"],
            pols: &["HH"],
            use_complex32: false,
            phase_shift_rad: 0.0,
            noise_amp: 0.0,
            flip_quats: false,
            orbit_pos_offset_m: 0.0,
            geo_sr_jitter_m: 0.0,
            geo_bbox: [102.0, 23.1, 102.15, 23.3],
            center_freq_hz: 1.257_5e9,
            range_bw_hz: 20e6,
            valid_sample_range: [0, 15],
            has_exc_flag: 0,
            ident_start_utc: "2026-12-09T00:01:40.000000",
            ident_end_utc: "2026-12-09T00:01:40.100000",
        });
        synth_fixture::write_synth_rslc(&synth_fixture::SynthFrameSpec {
            path: f14.clone(),
            band: "LSAR",
            granule_id: "NISAR_L1_PR_RSLC_037_155_A_014_2005_DHDH_A_20261209T223137_20261209T223212_P05036_N_F_J_001",
            frame_number: 14,
            track: 155,
            pass_dir: "Ascending",
            epoch_units: "seconds since 2026-12-09T00:00:00",
            az_start_s: 100.0 + 30.0 * dt,
            az_len: 40,
            dt,
            sr_start_m: sr0,
            sr_len: 40,
            dr,
            freqs: &["frequencyA"],
            pols: &["HH"],
            use_complex32: false,
            phase_shift_rad: 0.0,
            noise_amp: 0.0,
            flip_quats: false,
            orbit_pos_offset_m: 0.0,
            geo_sr_jitter_m: 0.0,
            geo_bbox: [102.0, 23.15, 102.3, 23.25],
            center_freq_hz: 1.257_5e9,
            range_bw_hz: 20e6,
            valid_sample_range: [0, 40],
            has_exc_flag: 1,
            ident_start_utc: "2026-12-09T00:01:40.030000",
            ident_end_utc: "2026-12-09T00:01:40.070000",
        });

        let res = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
            input_paths: vec![f13, f14],
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: Some([102.0, 23.1, 102.3, 23.3]),
            output_dir: out_dir,
            output_filename: None,
        })
        .expect("concat must succeed while preserving uncopied interior validity");

        let out_h5 = H5File::open(&res.output_path).unwrap();
        let (_, vs_bytes, _) = read_dataset_raw_bytes(
            &out_h5
                .dataset("/science/LSAR/RSLC/swaths/frequencyA/validSamplesSubSwath1")
                .unwrap(),
        )
        .unwrap();
        // On row 40 (inside F14), v1 MUST remain 15 — never bridged across [15, 20) to 40!
        let r40_s = u32::from_le_bytes(vs_bytes[40 * 8..40 * 8 + 4].try_into().unwrap());
        let r40_e = u32::from_le_bytes(vs_bytes[40 * 8 + 4..40 * 8 + 8].try_into().unwrap());
        assert_eq!((r40_s, r40_e), (0, 15));

        // On rows outside F14 (e.g., row 10), uncopied right wing mask [20..40) MUST be 0,
        // while copied wing on row 40 preserves exact F14 mask value (2u16).
        let mask_ds = out_h5
            .dataset("/science/LSAR/RSLC/swaths/frequencyA/inputDataExceptionMask")
            .unwrap();
        let uncopied_mask = read_2d_rows_raw(&mask_ds, 10, 1, 20, 20, 2).unwrap();
        assert!(uncopied_mask.iter().all(|&b| b == 0));
        let copied_wing_mask = read_2d_rows_raw(&mask_ds, 40, 1, 20, 20, 2).unwrap();
        assert!(copied_wing_mask
            .as_chunks::<2>()
            .0
            .iter()
            .all(|c| u16::from_le_bytes(*c) == 2));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rslc_concat_fails_closed_when_contained_frame_has_zero_shared_overlap_samples() {
        let _lock = lock_hdf5_test();
        let dir = test_temp_dir("concat-zero-overlap-contained");
        let f13 = dir.join("NISAR_L1_PR_RSLC_037_155_A_013_2005_DHDH_A_20261209T223104_20261209T223138_P05036_N_F_J_001_SUBSET.h5");
        let f14 = dir.join("NISAR_L1_PR_RSLC_037_155_A_014_2005_DHDH_A_20261209T223137_20261209T223212_P05036_N_F_J_001_SUBSET.h5");
        let out_dir = dir.join("out");
        let dt = 0.001_f64;
        let dr = 6.25_f64;
        let sr0 = 1_025_000.0_f64;
        synth_fixture::write_synth_rslc(&synth_fixture::SynthFrameSpec {
            path: f13.clone(),
            band: "LSAR",
            granule_id: "NISAR_L1_PR_RSLC_037_155_A_013_2005_DHDH_A_20261209T223104_20261209T223138_P05036_N_F_J_001",
            frame_number: 13,
            track: 155,
            pass_dir: "Ascending",
            epoch_units: "seconds since 2026-12-09T00:00:00",
            az_start_s: 100.0,
            az_len: 100,
            dt,
            sr_start_m: sr0,
            sr_len: 24,
            dr,
            freqs: &["frequencyA"],
            pols: &["HH"],
            use_complex32: false,
            phase_shift_rad: 0.0,
            noise_amp: 0.0,
            flip_quats: false,
            orbit_pos_offset_m: 0.0,
            geo_sr_jitter_m: 0.0,
            geo_bbox: [102.0, 23.1, 102.2, 23.3],
            center_freq_hz: 1.257_5e9,
            range_bw_hz: 20e6,
            valid_sample_range: [0, 24],
            has_exc_flag: 0,
            ident_start_utc: "2026-12-09T00:01:40.000000",
            ident_end_utc: "2026-12-09T00:01:40.100000",
        });
        synth_fixture::write_synth_rslc(&synth_fixture::SynthFrameSpec {
            path: f14.clone(),
            band: "LSAR",
            granule_id: "NISAR_L1_PR_RSLC_037_155_A_014_2005_DHDH_A_20261209T223137_20261209T223212_P05036_N_F_J_001",
            frame_number: 14,
            track: 155,
            pass_dir: "Ascending",
            epoch_units: "seconds since 2026-12-09T00:00:00",
            az_start_s: 100.0 + 20.0 * dt,
            az_len: 40,
            dt,
            sr_start_m: sr0,
            sr_len: 40,
            dr,
            freqs: &["frequencyA"],
            pols: &["HH"],
            use_complex32: false,
            phase_shift_rad: 0.0,
            noise_amp: 0.0,
            flip_quats: false,
            orbit_pos_offset_m: 0.0,
            geo_sr_jitter_m: 0.0,
            geo_bbox: [102.0, 23.15, 102.3, 23.25],
            center_freq_hz: 1.257_5e9,
            range_bw_hz: 20e6,
            valid_sample_range: [0, 40],
            has_exc_flag: 0,
            ident_start_utc: "2026-12-09T00:01:40.020000",
            ident_end_utc: "2026-12-09T00:01:40.060000",
        });

        // Zero out all overlapping columns [0, 24) in F14 so shared overlap samples == 0
        // while the unverified wing [24, 40) remains non-zero!
        {
            let h14 = H5File::open_rw(&f14).unwrap();
            let ds = h14
                .dataset("/science/LSAR/RSLC/swaths/frequencyA/HH")
                .unwrap();
            let mut raw = read_2d_rows_raw(&ds, 0, 40, 0, 40, 8).unwrap();
            for r in 0..40 {
                for c in 0..24 {
                    let off = (r * 40 + c) * 8;
                    raw[off..off + 8].fill(0);
                }
            }
            let _guard = hdf5_sys::LOCK.lock();
            unsafe {
                let tid = H5Dget_type(ds.id());
                assert!(
                    H5Dwrite(
                        ds.id(),
                        tid,
                        hdf5_sys::h5s::H5S_ALL,
                        hdf5_sys::h5s::H5S_ALL,
                        hdf5_sys::h5p::H5P_DEFAULT,
                        raw.as_ptr().cast(),
                    ) >= 0
                );
                H5Tclose(tid);
            }
            h14.flush().unwrap();
        }

        let err = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
            input_paths: vec![f13, f14],
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: Some([102.0, 23.1, 102.3, 23.3]),
            output_dir: out_dir.clone(),
            output_filename: None,
        })
        .expect_err("zero shared overlap samples on contained frame must fail closed");
        assert!(
            matches!(err, NisarRslcConcatError::IncompatibleSchema { .. }),
            "unexpected error: {err:?}"
        );
        assert!(
            !out_dir.exists(),
            "failed validation must leave zero staging output directory"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rslc_concat_geolocation_and_bounding_polygon_cover_wider_contained_wing() {
        let _lock = lock_hdf5_test();
        let dir = test_temp_dir("concat-geo-contained-wing");
        let f13 = dir.join("NISAR_L1_PR_RSLC_037_155_A_013_2005_DHDH_A_20261209T223104_20261209T223138_P05036_N_F_J_001_SUBSET.h5");
        let f14 = dir.join("NISAR_L1_PR_RSLC_037_155_A_014_2005_DHDH_A_20261209T223137_20261209T223212_P05036_N_F_J_001_SUBSET.h5");
        let out_dir = dir.join("out");
        let dt = 0.001_f64;
        let dr = 6.25_f64;
        let sr0 = 1_025_000.0_f64;
        synth_fixture::write_synth_rslc(&synth_fixture::SynthFrameSpec {
            path: f13.clone(),
            band: "LSAR",
            granule_id: "NISAR_L1_PR_RSLC_037_155_A_013_2005_DHDH_A_20261209T223104_20261209T223138_P05036_N_F_J_001",
            frame_number: 13,
            track: 155,
            pass_dir: "Ascending",
            epoch_units: "seconds since 2026-12-09T00:00:00",
            az_start_s: 100.0,
            az_len: 100,
            dt,
            sr_start_m: sr0,
            sr_len: 24,
            dr,
            freqs: &["frequencyA"],
            pols: &["HH"],
            use_complex32: false,
            phase_shift_rad: 0.0,
            noise_amp: 0.0,
            flip_quats: false,
            orbit_pos_offset_m: 0.0,
            geo_sr_jitter_m: 0.0,
            geo_bbox: [102.0, 23.1, 102.2, 23.3],
            center_freq_hz: 1.257_5e9,
            range_bw_hz: 20e6,
            valid_sample_range: [0, 24],
            has_exc_flag: 0,
            ident_start_utc: "2026-12-09T00:01:40.000000",
            ident_end_utc: "2026-12-09T00:01:40.100000",
        });
        synth_fixture::write_synth_rslc(&synth_fixture::SynthFrameSpec {
            path: f14.clone(),
            band: "LSAR",
            granule_id: "NISAR_L1_PR_RSLC_037_155_A_014_2005_DHDH_A_20261209T223137_20261209T223212_P05036_N_F_J_001",
            frame_number: 14,
            track: 155,
            pass_dir: "Ascending",
            epoch_units: "seconds since 2026-12-09T00:00:00",
            az_start_s: 100.0 + 20.0 * dt,
            az_len: 40,
            dt,
            sr_start_m: sr0,
            sr_len: 40,
            dr,
            freqs: &["frequencyA"],
            pols: &["HH"],
            use_complex32: false,
            phase_shift_rad: 0.0,
            noise_amp: 0.0,
            flip_quats: false,
            orbit_pos_offset_m: 0.0,
            geo_sr_jitter_m: 0.0,
            geo_bbox: [102.0, 23.15, 102.45, 23.25],
            center_freq_hz: 1.257_5e9,
            range_bw_hz: 20e6,
            valid_sample_range: [0, 40],
            has_exc_flag: 0,
            ident_start_utc: "2026-12-09T00:01:40.020000",
            ident_end_utc: "2026-12-09T00:01:40.060000",
        });

        // Give F14 a strictly wider geolocationGrid slantRange axis while keeping its time inside F13.
        {
            let h14 = H5File::open_rw(&f14).unwrap();
            let g14 = h14
                .group("/science/LSAR/RSLC/metadata/geolocationGrid")
                .unwrap();
            let wider_sr: Vec<f64> = (0..5).map(|c| sr0 + (c as f64) * 1000.0).collect();
            g14.dataset("slantRange")
                .unwrap()
                .write_raw(&wider_sr)
                .unwrap();
            let inner_t: Vec<f64> = (0..5).map(|r| 100.2 + (r as f64) * 0.2).collect();
            g14.dataset("zeroDopplerTime")
                .unwrap()
                .write_raw(&inner_t)
                .unwrap();
            h14.flush().unwrap();
        }

        let res = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
            input_paths: vec![f13, f14],
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: Some([102.0, 23.1, 102.45, 23.3]),
            output_dir: out_dir,
            output_filename: None,
        })
        .expect("concat must fill wider contained geolocation wing");

        let out_h5 = H5File::open(&res.output_path).unwrap();
        let geo = out_h5
            .group("/science/LSAR/RSLC/metadata/geolocationGrid")
            .unwrap();
        let out_sr = read_f64_1d(&geo, "slantRange").unwrap();
        assert!(
            *out_sr.last().unwrap() >= sr0 + 4000.0 - 1.0,
            "geolocation slantRange axis must cover wider contained wing: {out_sr:?}"
        );
        let (_, cx_bytes, _) =
            read_dataset_raw_bytes(&geo.dataset("coordinateX").unwrap()).unwrap();
        let ny = read_f64_1d(&geo, "zeroDopplerTime").unwrap().len();
        let nx = out_sr.len();
        let mut wing_has_finite = false;
        for r in 0..ny {
            let val = read_f64_elem(&cx_bytes, r * nx + (nx - 1));
            if val.is_finite() {
                wing_has_finite = true;
                assert!(val >= 102.4, "unexpected wing lon {val}");
            }
        }
        assert!(
            wing_has_finite,
            "expected finite coordinateX values in wider contained wing column"
        );
        let out_bbox = parse_wkt_bbox(&res.bounding_polygon_wkt).expect("valid WKT bbox");
        assert!(
            out_bbox[2] >= 102.45 - 1e-6,
            "boundingPolygon must enclose wider contained wing east bound: {out_bbox:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rslc_concat_rejects_mismatched_contained_geolocation_dtype_and_dims() {
        let _lock = lock_hdf5_test();
        let dir = test_temp_dir("geo-dtype-dims-guard");
        let out_dir = dir.join("out");
        let dt = 0.001;
        let dr = 10.0;
        let sr0 = 1_000_000.0;

        for case in ["f32_dtype", "bad_height_dim", "unsupported_coord_y_dtype"] {
            let sub = dir.join(case);
            fs::create_dir_all(&sub).unwrap();
            let f13 = sub.join("F13.h5");
            let f14 = sub.join("F14.h5");
            synth_fixture::write_synth_rslc(&synth_fixture::SynthFrameSpec {
                path: f13.clone(),
                band: "LSAR",
                granule_id: "NISAR_L1_PR_RSLC_037_155_A_013_2005_DHDH_A_20261209T223104_20261209T223138_P05036_N_F_J_001",
                frame_number: 13,
                track: 155,
                pass_dir: "Ascending",
                epoch_units: "seconds since 2026-12-09T00:00:00",
                az_start_s: 100.0,
                az_len: 100,
                dt,
                sr_start_m: sr0,
                sr_len: 24,
                dr,
                freqs: &["frequencyA"],
                pols: &["HH"],
                use_complex32: false,
                phase_shift_rad: 0.0,
                noise_amp: 0.0,
                flip_quats: false,
                orbit_pos_offset_m: 0.0,
                geo_sr_jitter_m: 0.0,
                geo_bbox: [102.0, 23.1, 102.2, 23.3],
                center_freq_hz: 1.257_5e9,
                range_bw_hz: 20e6,
                valid_sample_range: [0, 24],
                has_exc_flag: 0,
                ident_start_utc: "2026-12-09T00:01:40.000000",
                ident_end_utc: "2026-12-09T00:01:40.100000",
            });
            synth_fixture::write_synth_rslc(&synth_fixture::SynthFrameSpec {
                path: f14.clone(),
                band: "LSAR",
                granule_id: "NISAR_L1_PR_RSLC_037_155_A_014_2005_DHDH_A_20261209T223137_20261209T223212_P05036_N_F_J_001",
                frame_number: 14,
                track: 155,
                pass_dir: "Ascending",
                epoch_units: "seconds since 2026-12-09T00:00:00",
                az_start_s: 100.0 + 20.0 * dt,
                az_len: 40,
                dt,
                sr_start_m: sr0,
                sr_len: 32,
                dr,
                freqs: &["frequencyA"],
                pols: &["HH"],
                use_complex32: false,
                phase_shift_rad: 0.0,
                noise_amp: 0.0,
                flip_quats: false,
                orbit_pos_offset_m: 0.0,
                geo_sr_jitter_m: 0.0,
                geo_bbox: [102.0, 23.15, 102.35, 23.25],
                center_freq_hz: 1.257_5e9,
                range_bw_hz: 20e6,
                valid_sample_range: [0, 32],
                has_exc_flag: 0,
                ident_start_utc: "2026-12-09T00:01:40.020000",
                ident_end_utc: "2026-12-09T00:01:40.060000",
            });
            {
                let h14 = H5File::open_rw(&f14).unwrap();
                let g14 = h14
                    .group("/science/LSAR/RSLC/metadata/geolocationGrid")
                    .unwrap();
                let inner_t: Vec<f64> = (0..5).map(|r| 100.2 + (r as f64) * 0.2).collect();
                g14.dataset("zeroDopplerTime")
                    .unwrap()
                    .write_raw(&inner_t)
                    .unwrap();
                let _ = g14.unlink("coordinateX");
                if case == "f32_dtype" {
                    let bad_cx = vec![102.1_f32; 2 * 5 * 5];
                    let ds = g14
                        .new_dataset::<f32>()
                        .shape([2, 5, 5])
                        .create("coordinateX")
                        .unwrap();
                    ds.write_raw(&bad_cx).unwrap();
                } else if case == "unsupported_coord_y_dtype" {
                    let ok_cx = vec![102.1_f64; 2 * 5 * 5];
                    let dsx = g14
                        .new_dataset::<f64>()
                        .shape([2, 5, 5])
                        .create("coordinateX")
                        .unwrap();
                    dsx.write_raw(&ok_cx).unwrap();
                    let _ = g14.unlink("coordinateY");
                    let bad_cy = vec![23_i32; 2 * 5 * 5];
                    let dsy = g14
                        .new_dataset::<i32>()
                        .shape([2, 5, 5])
                        .create("coordinateY")
                        .unwrap();
                    dsy.write_raw(&bad_cy).unwrap();
                } else {
                    let bad_cx = vec![102.1_f64; 5 * 5];
                    let ds = g14
                        .new_dataset::<f64>()
                        .shape([1, 5, 5])
                        .create("coordinateX")
                        .unwrap();
                    ds.write_raw(&bad_cx).unwrap();
                }
                h14.flush().unwrap();
            }
            let err = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
                input_paths: vec![f13, f14],
                product_level: "RSLC".to_owned(),
                band: "L".to_owned(),
                frame_numbers: vec![],
                source_granule_ids: vec![],
                aoi_bbox_wgs84: Some([102.0, 23.1, 102.35, 23.3]),
                output_dir: out_dir.join(case),
                output_filename: None,
            })
            .expect_err("incompatible contained geolocationGrid must fail cleanly");
            assert!(
                matches!(err, NisarRslcConcatError::IncompatibleSchema { .. }),
                "case={case}: expected IncompatibleSchema, got {err:?}"
            );
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rslc_concat_rejects_conflicting_phase_offsets_across_envelope_owners() {
        let _lock = lock_hdf5_test();
        let dir = test_temp_dir("conflicting-owner-phase");
        let out_dir = dir.join("out");
        let f13 = dir.join("F13.h5");
        let f14 = dir.join("F14.h5");
        let f15 = dir.join("F15.h5");
        let dt = 0.001;
        let dr = 10.0;
        let sr0 = 1_000_000.0;

        // Envelope owners: F13 [0, 100), F15 [80, 150) (seam cut at row 90).
        // Contained frame: F14 [60, 100) wider [0, 32) overlapping F13 on [60, 90) and F15 on [90, 100).
        synth_fixture::write_synth_rslc(&synth_fixture::SynthFrameSpec {
            path: f13.clone(),
            band: "LSAR",
            granule_id: "NISAR_L1_PR_RSLC_037_155_A_013_2005_DHDH_A_20261209T223104_20261209T223138_P05036_N_F_J_001",
            frame_number: 13,
            track: 155,
            pass_dir: "Ascending",
            epoch_units: "seconds since 2026-12-09T00:00:00",
            az_start_s: 100.0,
            az_len: 100,
            dt,
            sr_start_m: sr0,
            sr_len: 24,
            dr,
            freqs: &["frequencyA"],
            pols: &["HH"],
            use_complex32: false,
            phase_shift_rad: 0.0,
            noise_amp: 0.0,
            flip_quats: false,
            orbit_pos_offset_m: 0.0,
            geo_sr_jitter_m: 0.0,
            geo_bbox: [102.0, 23.0, 102.2, 23.2],
            center_freq_hz: 1.257_5e9,
            range_bw_hz: 20e6,
            valid_sample_range: [0, 24],
            has_exc_flag: 0,
            ident_start_utc: "2026-12-09T00:01:40.000000",
            ident_end_utc: "2026-12-09T00:01:40.100000",
        });
        synth_fixture::write_synth_rslc(&synth_fixture::SynthFrameSpec {
            path: f14.clone(),
            band: "LSAR",
            granule_id: "NISAR_L1_PR_RSLC_037_155_A_014_2005_DHDH_A_20261209T223137_20261209T223212_P05036_N_F_J_001",
            frame_number: 14,
            track: 155,
            pass_dir: "Ascending",
            epoch_units: "seconds since 2026-12-09T00:00:00",
            az_start_s: 100.0 + 60.0 * dt,
            az_len: 40,
            dt,
            sr_start_m: sr0,
            sr_len: 32,
            dr,
            freqs: &["frequencyA"],
            pols: &["HH"],
            use_complex32: false,
            phase_shift_rad: 0.0,
            noise_amp: 0.0,
            flip_quats: false,
            orbit_pos_offset_m: 0.0,
            geo_sr_jitter_m: 0.0,
            geo_bbox: [102.0, 23.06, 102.35, 23.1],
            center_freq_hz: 1.257_5e9,
            range_bw_hz: 20e6,
            valid_sample_range: [0, 32],
            has_exc_flag: 0,
            ident_start_utc: "2026-12-09T00:01:40.060000",
            ident_end_utc: "2026-12-09T00:01:40.100000",
        });
        synth_fixture::write_synth_rslc(&synth_fixture::SynthFrameSpec {
            path: f15.clone(),
            band: "LSAR",
            granule_id: "NISAR_L1_PR_RSLC_037_155_A_015_2005_DHDH_A_20261209T223210_20261209T223245_P05036_N_F_J_001",
            frame_number: 15,
            track: 155,
            pass_dir: "Ascending",
            epoch_units: "seconds since 2026-12-09T00:00:00",
            az_start_s: 100.0 + 80.0 * dt,
            az_len: 70,
            dt,
            sr_start_m: sr0,
            sr_len: 24,
            dr,
            freqs: &["frequencyA"],
            pols: &["HH"],
            use_complex32: false,
            phase_shift_rad: 0.0,
            noise_amp: 0.0,
            flip_quats: false,
            orbit_pos_offset_m: 0.0,
            geo_sr_jitter_m: 0.0,
            geo_bbox: [102.0, 23.08, 102.2, 23.35],
            center_freq_hz: 1.257_5e9,
            range_bw_hz: 20e6,
            valid_sample_range: [0, 24],
            has_exc_flag: 0,
            ident_start_utc: "2026-12-09T00:01:40.080000",
            ident_end_utc: "2026-12-09T00:01:40.150000",
        });
        // Rotate F14's local rows [30..40) (global [90..100), owned by F15) by +0.5 rad so F14
        // agrees with F13 (0 rad) and coherently disagrees with F15 (+0.5 rad) while F13-F15 agrees.
        {
            let h14 = H5File::open_rw(&f14).unwrap();
            let ds = h14
                .dataset("/science/LSAR/RSLC/swaths/frequencyA/HH")
                .unwrap();
            let (_, mut raw, kind) = read_dataset_raw_bytes(&ds).unwrap();
            let (cos_v, sin_v) = (0.5_f64.cos(), 0.5_f64.sin());
            for r in 30..40 {
                for c in 0..32 {
                    let idx = r * 32 + c;
                    if let Some((re, im)) = read_complex_elem(&raw, idx, kind) {
                        write_complex_elem_rotated(&mut raw, idx, kind, re, im, cos_v, sin_v);
                    }
                }
            }
            let _h5_lock = hdf5_sys::LOCK.lock();
            unsafe {
                hdf5_sys::h5d::H5Dwrite(
                    ds.id(),
                    ds.dtype().unwrap().id(),
                    hdf5_sys::h5s::H5S_ALL,
                    hdf5_sys::h5s::H5S_ALL,
                    hdf5_sys::h5p::H5P_DEFAULT,
                    raw.as_ptr() as *const std::ffi::c_void,
                );
            }
            h14.flush().unwrap();
        }

        let err = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
            input_paths: vec![f13, f14, f15],
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: Some([102.0, 23.0, 102.35, 23.35]),
            output_dir: out_dir,
            output_filename: None,
        })
        .expect_err("conflicting phase offsets across owners must fail closed");
        assert!(
            matches!(&err, NisarRslcConcatError::IncompatibleSchema { reason } if reason.contains("phase mismatch")),
            "expected phase mismatch error, got {err:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rslc_concat_exact_donor_mask_parity_two_contained_frames() {
        let _lock = lock_hdf5_test();
        let dir = test_temp_dir("donor-mask-parity");
        let out_dir = dir.join("out");
        let f13 = dir.join("F13.h5");
        let f14 = dir.join("F14.h5");
        let f15 = dir.join("F15.h5");
        let dt = 0.001;
        let dr = 10.0;
        let sr0 = 1_000_000.0;

        // Owner F13: rows [0, 80), cols [0, 24).
        // First donor F14: rows [20, 60), cols [0, 32), validSamples=[0, 28] (cols [28, 32) invalid mask=0!).
        // Second donor F15: rows [20, 60), cols [0, 40), validSamples=[0, 40] (all valid mask=11!).
        // F14 donates SLC cols [24, 32); F15 donates ONLY [32, 40).
        // F15 MUST NOT mark F14's invalid [28, 32) mask cells valid or bridge validSamples past 28!
        synth_fixture::write_synth_rslc(&synth_fixture::SynthFrameSpec {
            path: f13.clone(),
            band: "LSAR",
            granule_id: "NISAR_L1_PR_RSLC_037_155_A_013_2005_DHDH_A_20261209T223104_20261209T223138_P05036_N_F_J_001",
            frame_number: 13,
            track: 155,
            pass_dir: "Ascending",
            epoch_units: "seconds since 2026-12-09T00:00:00",
            az_start_s: 100.0,
            az_len: 80,
            dt,
            sr_start_m: sr0,
            sr_len: 24,
            dr,
            freqs: &["frequencyA"],
            pols: &["HH"],
            use_complex32: false,
            phase_shift_rad: 0.0,
            noise_amp: 0.0,
            flip_quats: false,
            orbit_pos_offset_m: 0.0,
            geo_sr_jitter_m: 0.0,
            geo_bbox: [102.0, 23.0, 102.2, 23.2],
            center_freq_hz: 1.257_5e9,
            range_bw_hz: 20e6,
            valid_sample_range: [0, 24],
            has_exc_flag: 0,
            ident_start_utc: "2026-12-09T00:01:40.000000",
            ident_end_utc: "2026-12-09T00:01:40.080000",
        });
        synth_fixture::write_synth_rslc(&synth_fixture::SynthFrameSpec {
            path: f14.clone(),
            band: "LSAR",
            granule_id: "NISAR_L1_PR_RSLC_037_155_A_014_2005_DHDH_A_20261209T223137_20261209T223212_P05036_N_F_J_001",
            frame_number: 14,
            track: 155,
            pass_dir: "Ascending",
            epoch_units: "seconds since 2026-12-09T00:00:00",
            az_start_s: 100.0 + 20.0 * dt,
            az_len: 40,
            dt,
            sr_start_m: sr0,
            sr_len: 32,
            dr,
            freqs: &["frequencyA"],
            pols: &["HH"],
            use_complex32: false,
            phase_shift_rad: 0.0,
            noise_amp: 0.0,
            flip_quats: false,
            orbit_pos_offset_m: 0.0,
            geo_sr_jitter_m: 0.0,
            geo_bbox: [102.0, 23.02, 102.3, 23.06],
            center_freq_hz: 1.257_5e9,
            range_bw_hz: 20e6,
            valid_sample_range: [0, 28],
            has_exc_flag: 0,
            ident_start_utc: "2026-12-09T00:01:40.020000",
            ident_end_utc: "2026-12-09T00:01:40.060000",
        });
        synth_fixture::write_synth_rslc(&synth_fixture::SynthFrameSpec {
            path: f15.clone(),
            band: "LSAR",
            granule_id: "NISAR_L1_PR_RSLC_037_155_A_015_2005_DHDH_A_20261209T223210_20261209T223245_P05036_N_F_J_001",
            frame_number: 15,
            track: 155,
            pass_dir: "Ascending",
            epoch_units: "seconds since 2026-12-09T00:00:00",
            az_start_s: 100.0 + 20.0 * dt,
            az_len: 40,
            dt,
            sr_start_m: sr0,
            sr_len: 40,
            dr,
            freqs: &["frequencyA"],
            pols: &["HH"],
            use_complex32: false,
            phase_shift_rad: 0.0,
            noise_amp: 0.0,
            flip_quats: false,
            orbit_pos_offset_m: 0.0,
            geo_sr_jitter_m: 0.0,
            geo_bbox: [102.0, 23.02, 102.4, 23.06],
            center_freq_hz: 1.257_5e9,
            range_bw_hz: 20e6,
            valid_sample_range: [0, 40],
            has_exc_flag: 0,
            ident_start_utc: "2026-12-09T00:01:40.020000",
            ident_end_utc: "2026-12-09T00:01:40.060000",
        });

        // Stamp distinct uint8 mask values on F14 (cols [24..28) -> 7, cols [28..32) -> 0)
        // and F15 (cols [0..40) -> 11) and keep geolocation times inside F13.
        for (p, rows, cols, mode) in [
            (&f13, 80, 24, 1u8),
            (&f14, 40, 32, 2u8),
            (&f15, 40, 40, 3u8),
        ] {
            let h = H5File::open_rw(p).unwrap();
            let fg = h.group("/science/LSAR/RSLC/swaths/frequencyA").unwrap();
            let mut mdata = vec![1u8; rows * cols];
            if mode == 2 {
                for r in 0..rows {
                    for c in 24..28 {
                        mdata[r * cols + c] = 7;
                    }
                    for c in 28..32 {
                        mdata[r * cols + c] = 0;
                    }
                }
            } else if mode == 3 {
                mdata.fill(11);
            }
            let _ = fg.unlink("inputDataExceptionMask");
            let mds = fg
                .new_dataset::<u8>()
                .shape([rows, cols])
                .create("inputDataExceptionMask")
                .unwrap();
            mds.write_raw(&mdata).unwrap();
            if mode != 1 {
                let geo = h
                    .group("/science/LSAR/RSLC/metadata/geolocationGrid")
                    .unwrap();
                let inner_t: Vec<f64> = (0..5).map(|r| 100.2 + (r as f64) * 0.1).collect();
                geo.dataset("zeroDopplerTime")
                    .unwrap()
                    .write_raw(&inner_t)
                    .unwrap();
            }
            h.flush().unwrap();
        }

        let res = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
            input_paths: vec![f13, f14, f15],
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: Some([102.0, 23.0, 102.4, 23.2]),
            output_dir: out_dir,
            output_filename: None,
        })
        .expect("donor mask parity concat must succeed");

        let out_h5 = H5File::open(&res.output_path).unwrap();
        let fg = out_h5
            .group("/science/LSAR/RSLC/swaths/frequencyA")
            .unwrap();
        let (_, mask_bytes, _) =
            read_dataset_raw_bytes(&fg.dataset("inputDataExceptionMask").unwrap()).unwrap();
        let (_, vs_bytes, vskind) =
            read_dataset_raw_bytes(&fg.dataset("validSamplesSubSwath1").unwrap()).unwrap();
        assert_eq!(vskind, ScalarKind::U32);
        for r in 20..60 {
            let base = r * 40;
            // F14 donated [24, 32): [24, 28) is 7, [28, 32) MUST stay 0 (NOT 11 from F15!).
            assert_eq!(mask_bytes[base + 24], 7, "row {r} col 24");
            assert_eq!(mask_bytes[base + 27], 7, "row {r} col 27");
            assert_eq!(mask_bytes[base + 28], 0, "row {r} col 28 must stay invalid");
            assert_eq!(mask_bytes[base + 31], 0, "row {r} col 31 must stay invalid");
            // F15 donated [32, 40): MUST be 11.
            assert_eq!(mask_bytes[base + 32], 11, "row {r} col 32");
            assert_eq!(mask_bytes[base + 39], 11, "row {r} col 39");
            let v0 = u32::from_le_bytes(vs_bytes[r * 8..r * 8 + 4].try_into().unwrap());
            let v1 = u32::from_le_bytes(vs_bytes[r * 8 + 4..r * 8 + 8].try_into().unwrap());
            assert_eq!(
                (v0, v1),
                (0, 28),
                "row {r} validSamplesSubSwath1 must NOT bridge across F14's invalid [28, 32)"
            );
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rslc_concat_geolocation_retains_contained_wing_timestamps_between_covering_samples() {
        let _lock = lock_hdf5_test();
        let dir = test_temp_dir("geo-retain-contained-ts");
        let out_dir = dir.join("out");
        let f13 = dir.join("F13.h5");
        let f14 = dir.join("F14.h5");
        let dt = 0.001;
        let dr = 10.0;
        let sr0 = 1_000_000.0;

        synth_fixture::write_synth_rslc(&synth_fixture::SynthFrameSpec {
            path: f13.clone(),
            band: "LSAR",
            granule_id: "NISAR_L1_PR_RSLC_037_155_A_013_2005_DHDH_A_20261209T223104_20261209T223138_P05036_N_F_J_001",
            frame_number: 13,
            track: 155,
            pass_dir: "Ascending",
            epoch_units: "seconds since 2026-12-09T00:00:00",
            az_start_s: 100.0,
            az_len: 100,
            dt,
            sr_start_m: sr0,
            sr_len: 24,
            dr,
            freqs: &["frequencyA"],
            pols: &["HH"],
            use_complex32: false,
            phase_shift_rad: 0.0,
            noise_amp: 0.0,
            flip_quats: false,
            orbit_pos_offset_m: 0.0,
            geo_sr_jitter_m: 0.0,
            geo_bbox: [102.0, 23.1, 102.2, 23.3],
            center_freq_hz: 1.257_5e9,
            range_bw_hz: 20e6,
            valid_sample_range: [0, 24],
            has_exc_flag: 0,
            ident_start_utc: "2026-12-09T00:01:40.000000",
            ident_end_utc: "2026-12-09T00:01:40.100000",
        });
        synth_fixture::write_synth_rslc(&synth_fixture::SynthFrameSpec {
            path: f14.clone(),
            band: "LSAR",
            granule_id: "NISAR_L1_PR_RSLC_037_155_A_014_2005_DHDH_A_20261209T223137_20261209T223212_P05036_N_F_J_001",
            frame_number: 14,
            track: 155,
            pass_dir: "Ascending",
            epoch_units: "seconds since 2026-12-09T00:00:00",
            az_start_s: 100.0 + 20.0 * dt,
            az_len: 40,
            dt,
            sr_start_m: sr0,
            sr_len: 40,
            dr,
            freqs: &["frequencyA"],
            pols: &["HH"],
            use_complex32: false,
            phase_shift_rad: 0.0,
            noise_amp: 0.0,
            flip_quats: false,
            orbit_pos_offset_m: 0.0,
            geo_sr_jitter_m: 0.0,
            geo_bbox: [102.0, 23.15, 102.45, 23.25],
            center_freq_hz: 1.257_5e9,
            range_bw_hz: 20e6,
            valid_sample_range: [0, 40],
            has_exc_flag: 0,
            ident_start_utc: "2026-12-09T00:01:40.020000",
            ident_end_utc: "2026-12-09T00:01:40.060000",
        });

        // Replace geolocation grids with deterministic covering [0.0, 10.0] (2 sr cols) and
        // wider contained [2.0, 3.0] (4 sr cols) strictly between covering timestamps.
        {
            let h13 = H5File::open_rw(&f13).unwrap();
            let g13 = h13
                .group("/science/LSAR/RSLC/metadata/geolocationGrid")
                .unwrap();
            for ds_name in g13.member_names().unwrap() {
                if !matches!(ds_name.as_str(), "heightAboveEllipsoid" | "epsg") {
                    let _ = g13.unlink(&ds_name);
                }
            }
            let zt13 = vec![0.0_f64, 10.0_f64];
            let sr13 = vec![sr0, sr0 + 1000.0];
            let zt_ds = g13
                .new_dataset::<f64>()
                .shape([2])
                .create("zeroDopplerTime")
                .unwrap();
            zt_ds.write_raw(&zt13).unwrap();
            write_str_attr(zt_ds.id(), "units", "seconds since 2026-12-09T00:00:00").unwrap();
            g13.new_dataset::<f64>()
                .shape([2])
                .create("slantRange")
                .unwrap()
                .write_raw(&sr13)
                .unwrap();
            // 2 heights x 2 times x 2 sr: at t=0 -> [102.0, 102.1], at t=10 -> [103.0, 103.1]
            let cx13 = vec![102.0, 102.1, 103.0, 103.1, 102.0, 102.1, 103.0, 103.1];
            let cy13 = vec![23.0, 23.0, 24.0, 24.0, 23.0, 23.0, 24.0, 24.0];
            g13.new_dataset::<f64>()
                .shape([2, 2, 2])
                .create("coordinateX")
                .unwrap()
                .write_raw(&cx13)
                .unwrap();
            g13.new_dataset::<f64>()
                .shape([2, 2, 2])
                .create("coordinateY")
                .unwrap()
                .write_raw(&cy13)
                .unwrap();
            h13.flush().unwrap();

            let h14 = H5File::open_rw(&f14).unwrap();
            let g14 = h14
                .group("/science/LSAR/RSLC/metadata/geolocationGrid")
                .unwrap();
            for ds_name in g14.member_names().unwrap() {
                if !matches!(ds_name.as_str(), "heightAboveEllipsoid" | "epsg") {
                    let _ = g14.unlink(&ds_name);
                }
            }
            let zt14 = vec![2.0_f64, 3.0_f64];
            let sr14 = vec![sr0, sr0 + 1000.0, sr0 + 2000.0, sr0 + 3000.0];
            let zt_ds14 = g14
                .new_dataset::<f64>()
                .shape([2])
                .create("zeroDopplerTime")
                .unwrap();
            zt_ds14.write_raw(&zt14).unwrap();
            write_str_attr(zt_ds14.id(), "units", "seconds since 2026-12-09T00:00:00").unwrap();
            g14.new_dataset::<f64>()
                .shape([4])
                .create("slantRange")
                .unwrap()
                .write_raw(&sr14)
                .unwrap();
            // Wing columns (cols 2, 3) carry 104.2/104.3 at t=2 and 104.5/104.6 at t=3.
            let cx14 = vec![
                102.2, 102.3, 104.2, 104.3, 102.3, 102.4, 104.5, 104.6, 102.2, 102.3, 104.2, 104.3,
                102.3, 102.4, 104.5, 104.6,
            ];
            let cy14 = vec![
                23.2, 23.2, 23.25, 23.25, 23.3, 23.3, 23.35, 23.35, 23.2, 23.2, 23.25, 23.25, 23.3,
                23.3, 23.35, 23.35,
            ];
            g14.new_dataset::<f64>()
                .shape([2, 2, 4])
                .create("coordinateX")
                .unwrap()
                .write_raw(&cx14)
                .unwrap();
            g14.new_dataset::<f64>()
                .shape([2, 2, 4])
                .create("coordinateY")
                .unwrap()
                .write_raw(&cy14)
                .unwrap();
            h14.flush().unwrap();
        }

        let res = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
            input_paths: vec![f13, f14],
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: Some([102.0, 23.0, 104.6, 24.0]),
            output_dir: out_dir,
            output_filename: None,
        })
        .expect("concat must retain contained geolocation timestamps");

        let out_h5 = H5File::open(&res.output_path).unwrap();
        let geo = out_h5
            .group("/science/LSAR/RSLC/metadata/geolocationGrid")
            .unwrap();
        let out_t = read_f64_1d(&geo, "zeroDopplerTime").unwrap();
        assert_eq!(out_t, vec![0.0, 2.0, 3.0, 10.0]);
        let out_sr = read_f64_1d(&geo, "slantRange").unwrap();
        assert_eq!(out_sr.len(), 4);
        let (_, cx_bytes, _) =
            read_dataset_raw_bytes(&geo.dataset("coordinateX").unwrap()).unwrap();
        // Row 1 (t=2.0): interior interpolated (102.2, 102.3), wings populated (104.2, 104.3)
        assert!((read_f64_elem(&cx_bytes, 4) - 102.2).abs() < 1e-9);
        assert!((read_f64_elem(&cx_bytes, 5) - 102.3).abs() < 1e-9);
        assert!((read_f64_elem(&cx_bytes, 6) - 104.2).abs() < 1e-9);
        assert!((read_f64_elem(&cx_bytes, 7) - 104.3).abs() < 1e-9);
        // Row 2 (t=3.0): interior interpolated (102.3, 102.4), wings populated (104.5, 104.6)
        assert!((read_f64_elem(&cx_bytes, 8) - 102.3).abs() < 1e-9);
        assert!((read_f64_elem(&cx_bytes, 9) - 102.4).abs() < 1e-9);
        assert!((read_f64_elem(&cx_bytes, 10) - 104.5).abs() < 1e-9);
        assert!((read_f64_elem(&cx_bytes, 11) - 104.6).abs() < 1e-9);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "requires caller-supplied local RSLC HDF5 files via env vars"]
    fn run_rslc_concat_from_env() {
        let _lock = lock_hdf5_test();
        let inputs_raw = std::env::var("EOSTAGE_RSLC_CONCAT_INPUTS")
            .expect("set EOSTAGE_RSLC_CONCAT_INPUTS=path1,path2,...");
        let out_dir = PathBuf::from(
            std::env::var("EOSTAGE_RSLC_CONCAT_OUT_DIR")
                .expect("set EOSTAGE_RSLC_CONCAT_OUT_DIR=..."),
        );
        let band = std::env::var("EOSTAGE_RSLC_CONCAT_BAND").unwrap_or_else(|_| "L".to_owned());
        let aoi_bbox = std::env::var("EOSTAGE_RSLC_CONCAT_AOI_BBOX")
            .ok()
            .and_then(|s| {
                let parts: Vec<f64> = s.split(',').filter_map(|p| p.trim().parse().ok()).collect();
                if parts.len() == 4 {
                    Some([parts[0], parts[1], parts[2], parts[3]])
                } else {
                    None
                }
            });
        let input_paths: Vec<PathBuf> = inputs_raw
            .split(',')
            .map(|p| PathBuf::from(p.trim()))
            .collect();
        let res = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
            input_paths,
            product_level: "RSLC".to_owned(),
            band,
            frame_numbers: vec![],
            source_granule_ids: vec![],
            aoi_bbox_wgs84: aoi_bbox,
            output_dir: out_dir,
            output_filename: None,
        })
        .expect("env-driven RSLC concat failed");
        println!("{}", serde_json::to_string_pretty(&res).unwrap());
    }

    #[test]
    fn ssar_compact_pol_rslc_concat_and_strict_negative_guards() {
        let _lock = lock_hdf5_test();
        let dir = test_temp_dir("ssar_compact_pol_concat");
        let out_dir = dir.join("out");
        let g74 = "NISAR_S1_PR_RSLC_032_077_D_074_3700_CRNA_A_20261005T131450_20261005T131527_P00500_M_F_I_001";
        let g75 = "NISAR_S1_PR_RSLC_032_077_D_075_3700_CRNA_A_20261005T131523_20261005T131559_P00500_M_F_I_001";
        let p74 = dir.join(format!("{g74}_SUBSET.h5"));
        let p75 = dir.join(format!("{g75}_SUBSET.h5"));

        write_synth_rslc(&SynthFrameSpec {
            path: p74.clone(),
            band: "SSAR",
            granule_id: g74,
            frame_number: 74,
            track: 77,
            pass_dir: "Descending",
            epoch_units: "seconds since 2026-10-05T00:00:00",
            az_start_s: 0.0,
            az_len: 16,
            dt: 0.1,
            sr_start_m: 800_000.0,
            sr_len: 12,
            dr: 4.0,
            freqs: &["frequencyA"],
            pols: &["RH", "RV"],
            use_complex32: false,
            phase_shift_rad: 0.0,
            noise_amp: 0.0,
            flip_quats: false,
            orbit_pos_offset_m: 0.0,
            geo_sr_jitter_m: 0.0,
            geo_bbox: [75.0, 20.0, 76.0, 21.0],
            center_freq_hz: 3.2e9,
            range_bw_hz: 37.5e6,
            valid_sample_range: [0, 12],
            has_exc_flag: 0,
            ident_start_utc: "2026-10-05T13:14:50.000000000",
            ident_end_utc: "2026-10-05T13:15:27.000000000",
        });
        write_synth_rslc(&SynthFrameSpec {
            path: p75.clone(),
            band: "SSAR",
            granule_id: g75,
            frame_number: 75,
            track: 77,
            pass_dir: "Descending",
            epoch_units: "seconds since 2026-10-05T00:00:00",
            az_start_s: 1.0,
            az_len: 16,
            dt: 0.1,
            sr_start_m: 800_000.0,
            sr_len: 12,
            dr: 4.0,
            freqs: &["frequencyA"],
            pols: &["RH", "RV"],
            use_complex32: false,
            phase_shift_rad: 0.0,
            noise_amp: 0.0,
            flip_quats: false,
            orbit_pos_offset_m: 0.0,
            geo_sr_jitter_m: 0.0,
            geo_bbox: [75.0, 19.0, 76.0, 20.0],
            center_freq_hz: 3.2e9,
            range_bw_hz: 37.5e6,
            valid_sample_range: [0, 12],
            has_exc_flag: 0,
            ident_start_utc: "2026-10-05T13:15:23.000000000",
            ident_end_utc: "2026-10-05T13:15:59.000000000",
        });

        // 1. Positive: SSAR A-only compact-pol RH/RV along-track concat succeeds.
        let res = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
            input_paths: vec![p74.clone(), p75.clone()],
            product_level: "RSLC".to_owned(),
            band: "S".to_owned(),
            frame_numbers: vec![74, 75],
            source_granule_ids: vec![g74.to_owned(), g75.to_owned()],
            aoi_bbox_wgs84: None,
            output_dir: out_dir.clone(),
            output_filename: None,
        })
        .expect("SSAR compact-pol RH/RV RSLC concat must succeed");
        assert!(res.output_filename.contains("_F074-075_"));
        assert!(res.output_filename.ends_with("_CONCAT_SUBSET.h5"));
        assert_eq!(res.total_azimuth_lines, 26);

        let out_h5 = H5File::open(&res.output_path).unwrap();
        assert!(out_h5.group("/science/SSAR/RSLC/swaths/frequencyA").is_ok());
        assert!(out_h5.group("/science/LSAR").is_err());
        let fa = out_h5
            .group("/science/SSAR/RSLC/swaths/frequencyA")
            .unwrap();
        for pol in ["RH", "RV"] {
            let ds = fa.dataset(pol).unwrap();
            assert_eq!(ds.shape(), vec![26, 12]);
            let (_, bytes, _) = read_dataset_raw_bytes(&ds).unwrap();
            let mut nonzero = 0usize;
            for chunk in bytes.as_chunks::<4>().0 {
                let v = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                assert!(v.is_finite(), "non-finite sample in SSAR {pol}");
                if v != 0.0 {
                    nonzero += 1;
                }
            }
            assert!(nonzero > 0, "SSAR {pol} must contain nonzero complex data");
        }
        // Self-describing synthesis metadata under /science/SSAR/identification
        let ident = out_h5.group("/science/SSAR/identification").unwrap();
        assert!(ident.attr("eostageConcatFrameCount").is_ok());
        assert!(ident.dataset("eostage_concat_identity").is_ok());
        // Check seam continuity: overlap row 10 in output equals row 10 in frame 74.
        let (_, out_rh, _) = read_dataset_raw_bytes(&fa.dataset("RH").unwrap()).unwrap();
        let f74_h5 = H5File::open(&p74).unwrap();
        let (_, f74_rh, _) = read_dataset_raw_bytes(
            &f74_h5
                .dataset("/science/SSAR/RSLC/swaths/frequencyA/RH")
                .unwrap(),
        )
        .unwrap();
        let row_bytes = 12 * 8;
        assert_eq!(
            &out_rh[10 * row_bytes..11 * row_bytes],
            &f74_rh[10 * row_bytes..11 * row_bytes],
            "seam row must preserve exact complex samples across SSAR frame boundary"
        );
        drop(out_h5);
        drop(f74_h5);

        // 2. Negative: declared L-Band on SSAR-only files MUST fail (no silent fallback!).
        let neg_out = dir.join("neg_out");
        let err_declared = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
            input_paths: vec![p74.clone(), p75.clone()],
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            frame_numbers: vec![74, 75],
            source_granule_ids: vec![g74.to_owned(), g75.to_owned()],
            aoi_bbox_wgs84: None,
            output_dir: neg_out.clone(),
            output_filename: None,
        })
        .unwrap_err();
        assert!(
            matches!(
                err_declared,
                NisarRslcConcatError::MixedBandOrLevel {
                    ref expected_band,
                    ref actual_band,
                    ..
                } if expected_band == "LSAR" && actual_band == "SSAR"
            ),
            "unexpected error: {err_declared:?}"
        );
        assert!(!neg_out.exists(), "zero side effects before rejection");

        // 3. Negative: mixed LSAR + SSAR pair MUST fail with MixedBandOrLevel.
        let l75 = "NISAR_L1_PR_RSLC_032_077_D_075_3700_CRNA_A_20261005T131523_20261005T131559_P00500_M_F_I_001";
        let pl75 = dir.join(format!("{l75}_SUBSET.h5"));
        write_synth_rslc(&SynthFrameSpec {
            path: pl75.clone(),
            band: "LSAR",
            granule_id: l75,
            frame_number: 75,
            track: 77,
            pass_dir: "Descending",
            epoch_units: "seconds since 2026-10-05T00:00:00",
            az_start_s: 1.0,
            az_len: 16,
            dt: 0.1,
            sr_start_m: 800_000.0,
            sr_len: 12,
            dr: 4.0,
            freqs: &["frequencyA"],
            pols: &["RH", "RV"],
            use_complex32: false,
            phase_shift_rad: 0.0,
            noise_amp: 0.0,
            flip_quats: false,
            orbit_pos_offset_m: 0.0,
            geo_sr_jitter_m: 0.0,
            geo_bbox: [75.0, 19.0, 76.0, 20.0],
            center_freq_hz: 3.2e9,
            range_bw_hz: 37.5e6,
            valid_sample_range: [0, 12],
            has_exc_flag: 0,
            ident_start_utc: "2026-10-05T13:15:23.000000000",
            ident_end_utc: "2026-10-05T13:15:59.000000000",
        });
        let err_mixed = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
            input_paths: vec![p74.clone(), pl75],
            product_level: "RSLC".to_owned(),
            band: "S".to_owned(),
            frame_numbers: vec![74, 75],
            source_granule_ids: vec![g74.to_owned(), l75.to_owned()],
            aoi_bbox_wgs84: None,
            output_dir: neg_out.clone(),
            output_filename: None,
        })
        .unwrap_err();
        assert!(
            matches!(
                err_mixed,
                NisarRslcConcatError::MixedBandOrLevel {
                    ref expected_band,
                    ref actual_band,
                    ..
                } if expected_band == "SSAR" && actual_band == "LSAR"
            ),
            "unexpected error: {err_mixed:?}"
        );

        // 4. Negative: bandwidth token mismatch (3700 vs 2500) MUST fail with PassMismatch.
        let g75_2500 = "NISAR_S1_PR_RSLC_032_077_D_075_2500_CRNA_A_20261005T131523_20261005T131559_P00500_M_F_I_001";
        let err_bw_tok = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
            input_paths: vec![p74.clone(), p75.clone()],
            product_level: "RSLC".to_owned(),
            band: "S".to_owned(),
            frame_numbers: vec![74, 75],
            source_granule_ids: vec![g74.to_owned(), g75_2500.to_owned()],
            aoi_bbox_wgs84: None,
            output_dir: neg_out.clone(),
            output_filename: None,
        })
        .unwrap_err();
        assert!(
            matches!(err_bw_tok, NisarRslcConcatError::PassMismatch { .. }),
            "expected PassMismatch for bandwidth token mismatch, got {err_bw_tok:?}"
        );

        // 5. Negative: non-adjacent seam break (F074 + F076) MUST fail with NonContiguousFrames.
        let err_gap = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
            input_paths: vec![p74.clone(), p75.clone()],
            product_level: "RSLC".to_owned(),
            band: "S".to_owned(),
            frame_numbers: vec![74, 76],
            source_granule_ids: vec![g74.to_owned(), g75.to_owned()],
            aoi_bbox_wgs84: None,
            output_dir: neg_out.clone(),
            output_filename: None,
        })
        .unwrap_err();
        assert!(
            matches!(err_gap, NisarRslcConcatError::NonContiguousFrames { .. }),
            "expected NonContiguousFrames, got {err_gap:?}"
        );

        // 6. Negative: optional carrier frequency presence mismatch MUST fail with IncompatibleRangeGrid.
        let p75_nocf = dir.join("p75_nocf.h5");
        fs::copy(&p75, &p75_nocf).unwrap();
        {
            let f = H5File::open_rw(&p75_nocf).unwrap();
            let fa = f.group("/science/SSAR/RSLC/swaths/frequencyA").unwrap();
            fa.unlink("processedCenterFrequency").unwrap();
        }
        let err_cf = execute_nisar_rslc_concat(&NisarRslcConcatRequest {
            input_paths: vec![p74, p75_nocf],
            product_level: "RSLC".to_owned(),
            band: "S".to_owned(),
            frame_numbers: vec![74, 75],
            source_granule_ids: vec![g74.to_owned(), g75.to_owned()],
            aoi_bbox_wgs84: None,
            output_dir: neg_out,
            output_filename: None,
        })
        .unwrap_err();
        assert!(
            matches!(err_cf, NisarRslcConcatError::IncompatibleRangeGrid { .. }),
            "expected IncompatibleRangeGrid for missing processedCenterFrequency, got {err_cf:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
