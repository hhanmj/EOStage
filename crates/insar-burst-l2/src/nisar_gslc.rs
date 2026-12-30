//! Pure-Rust NISAR L2 GSLC same-grid lightweight interferometry engine.
//!
//! Operates on pre-geocoded, identical-grid UTM complex SLC subsets staged from
//! NISAR L2 GSLC HDF5 products (zero native HDF5 linkage). Enforces fail-closed
//! grid consistency, forms multilooked interferograms and boxcar coherence, reuses
//! Goldstein filtering, MCF/QGFF unwrapping, WebMercator previews, and UTM GeoTIFF
//! writers, and exports MintPy-ready UTM pair directories with explicit NISAR L-band
//! `.rsc` and JSON metadata.

use std::collections::HashSet;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use num_complex::Complex32;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::atomic_io::{compute_file_artifact, write_synced_file, StagingDir};
use crate::error::BurstL2Error;
use crate::geocode::{write_mercator_overlay_pngs, GeocodedProduct};
use crate::goldstein::{apply_goldstein_filter_cancellable, GoldsteinConfig};
use crate::nisar_gslc_stream::{
    stream_stage1_ifg_and_goldstein, write_decimated_utm_mercator_pngs, ComplexGridReader,
    FileSeekComplexReader, Stage1OutputPaths, Stage1StreamSummary,
};
use crate::tiff_out::{
    is_valid_utm_epsg, write_projected_float32_geotiff, write_projected_u8_geotiff,
    ProjectedGeoTiffReader, StreamingProjectedGeoTiffWriter, StreamingTiffOptions,
};
use crate::tiled_unwrap::{
    compute_effective_tile_fingerprint, create_default_backend, run_tiled_unwrap_to_geotiffs,
    TiledUnwrapConfig, TiledUnwrapOutputPaths, TiledUnwrapperBackend, TILE_CHECKPOINT_DIR_NAME,
};
use crate::types::{ArtifactEntry, StageProgress};
use crate::unwrap::{unwrap_phase_2d, UnwrapConfig, UnwrapMethod, UnwrapQcReport};

/// Nominal NISAR L-band radar wavelength in meters (`f0 = 1.2575 GHz`).
pub const NISAR_L_BAND_DEFAULT_WAVELENGTH_M: f64 = 0.238_403_5;
pub const NISAR_GSLC_MIN_OVERLAP_RATIO: f64 = 0.20;
pub const NISAR_GSLC_SPACING_TOL: f64 = 1e-6;
pub const NISAR_GSLC_ORIGIN_REL_TOL: f64 = 1e-3;
pub const NISAR_GSLC_WAVELENGTH_TOL: f64 = 1e-6;
pub const NISAR_GSLC_SCHEMA_VERSION: u32 = 1;
pub const NISAR_GSLC_STREAM_SCHEMA_VERSION: u32 = 2;
pub const NISAR_GSLC_QC_FILENAME: &str = "gslc_ifg_qc.json";
pub const NISAR_GSLC_PAIR_DONE_FILENAME: &str = "pair_done.json";
pub const NISAR_GSLC_SBAS_QC_FILENAME: &str = "nisar_sbas_qc.json";
pub const MAX_GSLC_PIXELS: usize = 64_000_000;
pub const MAX_GSLC_JSON_BYTES: u64 = 16 * 1024 * 1024;
const DEM_SOURCE_PLACEHOLDER: &str = "ellipsoid_zero_placeholder";

static ATOMIC_FILE_NONCE: AtomicU64 = AtomicU64::new(0);

fn def_lam() -> f64 {
    NISAR_L_BAND_DEFAULT_WAVELENGTH_M
}
fn def_ml() -> usize {
    2
}
fn def_coh() -> [usize; 2] {
    [5, 5]
}
fn def_true() -> bool {
    true
}
fn def_dt() -> f64 {
    60.0
}
fn def_k() -> usize {
    3
}
type Res<T = ()> = Result<T, BurstL2Error>;
fn inv(m: impl Into<String>) -> BurstL2Error {
    BurstL2Error::InvalidRequest(m.into())
}
fn ioe(c: &str) -> impl FnOnce(std::io::Error) -> BurstL2Error + '_ {
    move |e| BurstL2Error::io(c, e)
}
fn emit(cb: Option<&dyn Fn(StageProgress)>, s: &str, f: f64) {
    if let Some(c) = cb {
        let (stage, message) = (s.into(), s.into());
        c(StageProgress {
            stage,
            fraction: f,
            message,
        });
    }
}

/// Fail-closed error codes for NISAR L2 GSLC grid consistency validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NisarGslcErrorCode {
    #[serde(rename = "NISAR_GSLC_CRS_MISMATCH")]
    CrsMismatch,
    #[serde(rename = "NISAR_GSLC_SPACING_MISMATCH")]
    SpacingMismatch,
    #[serde(rename = "NISAR_GSLC_ORIGIN_MISALIGNED")]
    OriginMisaligned,
    #[serde(rename = "NISAR_GSLC_LOW_OVERLAP")]
    LowOverlap,
    #[serde(rename = "NISAR_GSLC_POL_UNSUPPORTED")]
    PolUnsupported,
    #[serde(rename = "NISAR_GSLC_PASS_OR_FREQ_MISMATCH")]
    PassOrFreqMismatch,
}
impl NisarGslcErrorCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CrsMismatch => "NISAR_GSLC_CRS_MISMATCH",
            Self::SpacingMismatch => "NISAR_GSLC_SPACING_MISMATCH",
            Self::OriginMisaligned => "NISAR_GSLC_ORIGIN_MISALIGNED",
            Self::LowOverlap => "NISAR_GSLC_LOW_OVERLAP",
            Self::PolUnsupported => "NISAR_GSLC_POL_UNSUPPORTED",
            Self::PassOrFreqMismatch => "NISAR_GSLC_PASS_OR_FREQ_MISMATCH",
        }
    }
}
impl fmt::Display for NisarGslcErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Structured fail-closed validation error carrying a `NisarGslcErrorCode`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GslcValidationError {
    pub code: NisarGslcErrorCode,
    pub message: String,
}
impl GslcValidationError {
    pub fn new(code: NisarGslcErrorCode, msg: impl Into<String>) -> Self {
        Self {
            code,
            message: msg.into(),
        }
    }
}
impl fmt::Display for GslcValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}
impl std::error::Error for GslcValidationError {}
impl From<GslcValidationError> for BurstL2Error {
    fn from(e: GslcValidationError) -> Self {
        inv(e.to_string())
    }
}

/// Grid and radar acquisition metadata for a staged NISAR L2 GSLC complex subset.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GslcGridMeta {
    pub epsg: u32,
    pub origin_x: f64,
    pub origin_y: f64,
    pub dx: f64,
    pub dy: f64,
    pub width: usize,
    pub height: usize,
    #[serde(default = "def_lam")]
    pub wavelength_m: f64,
    pub pass_direction: String,
    pub track: Option<u32>,
    pub frame: Option<u32>,
    pub frequency: String,
    pub polarization: String,
    pub acq_time_utc: String,
    pub incidence_deg: Option<f64>,
    pub look_vector_enu: Option<[f64; 3]>,
    pub heading_deg: Option<f64>,
    pub granule_id: Option<String>,
}
impl GslcGridMeta {
    pub fn load_from_json(p: &Path) -> Result<Self, BurstL2Error> {
        let raw = read_bounded_regular_file_string(p, "GSLC meta JSON", MAX_GSLC_JSON_BYTES)?;
        serde_json::from_str(&raw).map_err(|e| inv(format!("parse GSLC meta: {e}")))
    }
    pub fn compact_timestamp(&self) -> Result<String, BurstL2Error> {
        Ok(parse_iso8601_utc(&self.acq_time_utc)?.1)
    }
    pub fn compact_date(&self) -> Result<String, BurstL2Error> {
        Ok(parse_iso8601_utc(&self.acq_time_utc)?.0)
    }
}

/// Staged complex GSLC subset loaded into memory (`[height * width]`, row-major).
#[derive(Debug, Clone)]
pub struct GslcExtractedLayer {
    pub meta: GslcGridMeta,
    pub complex_data: Vec<Complex32>,
}
impl GslcExtractedLayer {
    pub fn load_from_files(meta_json: &Path, complex_bin: &Path) -> Res<Self> {
        let meta = GslcGridMeta::load_from_json(meta_json)?;
        let n = checked_pixels(meta.width, meta.height, "GSLC")?;
        if n == 0 {
            return Err(inv("GSLC dimensions must be non-zero"));
        }
        let exp = n
            .checked_mul(8)
            .ok_or_else(|| BurstL2Error::ArithmeticOverflow("bytes".into()))?;
        validate_complex_bin_file(complex_bin, exp as u64, "GSLC complex bin")?;
        let raw = fs::read(complex_bin).map_err(ioe("read GSLC bin"))?;
        if raw.len() != exp {
            return Err(inv("invalid GSLC bin size"));
        }
        let mut complex_data = Vec::with_capacity(n);
        for &[b0, b1, b2, b3, b4, b5, b6, b7] in raw.as_chunks::<8>().0 {
            let re = f32::from_le_bytes([b0, b1, b2, b3]);
            let im = f32::from_le_bytes([b4, b5, b6, b7]);
            complex_data.push(Complex32::new(re, im));
        }
        Ok(Self { meta, complex_data })
    }
}

/// Exact integer-pixel aligned overlap window shared by two UTM GSLC grids.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct GslcOverlapWindow {
    pub epsg: u32,
    pub origin_x: f64,
    pub origin_y: f64,
    pub dx: f64,
    pub dy_abs: f64,
    pub width: usize,
    pub height: usize,
    pub master_col_offset: usize,
    pub master_row_offset: usize,
    pub secondary_col_offset: usize,
    pub secondary_row_offset: usize,
    pub overlap_ratio: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NisarGslcIfgRequest {
    pub master_meta_json: PathBuf,
    pub master_complex_bin: PathBuf,
    pub secondary_meta_json: PathBuf,
    pub secondary_complex_bin: PathBuf,
    pub output_dir: PathBuf,
    #[serde(default = "def_ml")]
    pub multilook_x: usize,
    #[serde(default = "def_ml")]
    pub multilook_y: usize,
    #[serde(default = "def_coh")]
    pub coherence_window: [usize; 2],
    #[serde(default)]
    pub goldstein: GoldsteinConfig,
    #[serde(default)]
    pub unwrap: UnwrapConfig,
    #[serde(default = "def_true")]
    pub export_mintpy_compat: bool,
    #[serde(default)]
    pub overwrite: bool,
    /// Optional externally locked overlap window (used by SBAS to enforce a single
    /// congruent grid across all N epochs in `mintpy_ready/`).
    #[serde(default)]
    pub target_window: Option<GslcOverlapWindow>,
    /// Enables `O(W)` chunked streaming + tile-parallel phase unwrapping (removes 64M-pixel cap).
    #[serde(default)]
    pub streaming_mode: bool,
    /// Optional tile-parallel unwrap configuration used when `streaming_mode` is active.
    #[serde(default)]
    pub tiled_unwrap: Option<TiledUnwrapConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NisarGslcEpochInput {
    pub meta_json: PathBuf,
    pub complex_bin: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NisarGslcSbasRequest {
    pub epochs: Vec<NisarGslcEpochInput>,
    pub output_dir: PathBuf,
    #[serde(default = "def_dt")]
    pub max_temporal_baseline_days: f64,
    #[serde(default = "def_k")]
    pub k_nearest: usize,
    #[serde(default = "def_ml")]
    pub multilook_x: usize,
    #[serde(default = "def_ml")]
    pub multilook_y: usize,
    #[serde(default = "def_coh")]
    pub coherence_window: [usize; 2],
    #[serde(default)]
    pub goldstein: GoldsteinConfig,
    #[serde(default)]
    pub unwrap: UnwrapConfig,
    #[serde(default = "def_true")]
    pub export_mintpy_compat: bool,
    #[serde(default = "def_true")]
    pub resume_skip_valid: bool,
    #[serde(default)]
    pub overwrite: bool,
    #[serde(default)]
    pub streaming_mode: bool,
    #[serde(default)]
    pub tiled_unwrap: Option<TiledUnwrapConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NisarGslcPreflightReport {
    pub ok: bool,
    pub overlap: GslcOverlapWindow,
    pub output_shape: [usize; 2],
    pub wavelength_m: f64,
    pub temporal_baseline_days: f64,
    pub wgs84_bbox: [f64; 4],
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NisarGslcQcReport {
    pub schema_version: u32,
    pub epsg: u32,
    pub origin_m: [f64; 2],
    pub pixel_scale_m: [f64; 2],
    pub output_shape: [usize; 2],
    #[serde(default)]
    pub multilook: Option<[usize; 2]>,
    pub overlap_ratio: f64,
    pub wavelength_m: f64,
    pub pass_direction: String,
    pub frequency: String,
    pub polarization: String,
    pub master_date: String,
    pub secondary_date: String,
    pub temporal_baseline_days: f64,
    pub wgs84_bbox: [f64; 4],
    pub valid_pixel_ratio: f64,
    pub mean_coherence: f64,
    pub goldstein_mean_alpha: f64,
    pub unwrap_qc: UnwrapQcReport,
    pub mintpy_pair_stem: Option<String>,
    pub warnings: Vec<String>,
    pub total_elapsed_ms: u64,
    pub artifacts: Vec<ArtifactEntry>,
    #[serde(default)]
    pub streaming_mode: bool,
    #[serde(default)]
    pub tile_grid: Option<[usize; 2]>,
    #[serde(default)]
    pub tile_size: Option<usize>,
    #[serde(default)]
    pub tile_overlap: Option<usize>,
    #[serde(default)]
    pub unwrapper_backend: Option<String>,
    #[serde(default)]
    pub seam_closure_loops_checked: usize,
    #[serde(default)]
    pub seam_closure_residuals: usize,
    #[serde(default)]
    pub seam_max_phase_jump_rad: f64,
    #[serde(default)]
    pub tiles_resumed: usize,
    #[serde(default)]
    pub peak_rss_mb: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct NisarGslcPairResult {
    pub output_dir: PathBuf,
    pub mintpy_pair_dir: Option<PathBuf>,
    pub qc_json_path: PathBuf,
    pub qc_report: NisarGslcQcReport,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NisarGslcSbasPairPlan {
    pub pair_stem: String,
    pub master_date: String,
    pub secondary_date: String,
    pub temporal_baseline_days: f64,
    pub master_index: usize,
    pub secondary_index: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NisarGslcSbasPlan {
    pub ok: bool,
    pub epoch_count: usize,
    pub pair_count: usize,
    pub epsg: u32,
    pub global_overlap: GslcOverlapWindow,
    pub pairs: Vec<NisarGslcSbasPairPlan>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NisarGslcSbasPairSummary {
    pub pair_stem: String,
    pub temporal_baseline_days: f64,
    pub resumed: bool,
    pub mean_coherence: f64,
    pub unwrapped_valid_ratio: f64,
    pub pair_dir: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NisarGslcSbasReport {
    pub schema_version: u32,
    pub output_dir: String,
    pub mintpy_ready_dir: String,
    pub epoch_count: usize,
    pub pair_count: usize,
    pub completed_pairs: usize,
    pub resumed_pairs: usize,
    pub pairs: Vec<NisarGslcSbasPairSummary>,
    pub warnings: Vec<String>,
    pub total_elapsed_ms: u64,
}

fn norm_tag(s: &str, kind: u8) -> Option<&'static str> {
    match (kind, s.trim().to_ascii_uppercase().as_str()) {
        (0, "ASCENDING" | "ASC") => Some("ASCENDING"),
        (0, "DESCENDING" | "DESC") => Some("DESCENDING"),
        (1, "A" | "FREQUENCYA" | "FREQ_A") => Some("A"),
        (1, "B" | "FREQUENCYB" | "FREQ_B") => Some("B"),
        (2, "HH") => Some("HH"),
        (2, "VV") => Some("VV"),
        _ => None,
    }
}

fn checked_pixels(w: usize, h: usize, ctx: &str) -> Result<usize, BurstL2Error> {
    let n = w
        .checked_mul(h)
        .ok_or_else(|| BurstL2Error::ArithmeticOverflow(ctx.into()))?;
    if n > MAX_GSLC_PIXELS {
        return Err(inv(format!("{ctx} {w}x{h} exceeds {MAX_GSLC_PIXELS}")));
    }
    Ok(n)
}

fn validate_coherence_window(cw: [usize; 2]) -> Res {
    if cw[0] == 0 || cw[1] == 0 || cw[0].is_multiple_of(2) || cw[1].is_multiple_of(2) {
        return Err(inv(format!(
            "coherence_window dimensions must be positive odd integers, got {cw:?}"
        )));
    }
    Ok(())
}

fn read_bounded_regular_file_string(path: &Path, label: &str, max_bytes: u64) -> Res<String> {
    let md = fs::symlink_metadata(path)
        .map_err(|e| BurstL2Error::io(format!("stat {label} '{}'", path.display()), e))?;
    if md.file_type().is_symlink() || !md.file_type().is_file() {
        return Err(inv(format!(
            "{label} '{}' must be a regular non-symlink file",
            path.display()
        )));
    }
    if md.len() == 0 || md.len() > max_bytes {
        return Err(inv(format!(
            "{label} '{}' size {} bytes is empty or exceeds {max_bytes}-byte limit",
            path.display(),
            md.len()
        )));
    }
    fs::read_to_string(path)
        .map_err(|e| BurstL2Error::io(format!("read {label} '{}'", path.display()), e))
}

fn validate_complex_bin_file(path: &Path, expected_bytes: u64, label: &str) -> Res<u64> {
    let md = fs::symlink_metadata(path)
        .map_err(|e| BurstL2Error::io(format!("stat {label} '{}'", path.display()), e))?;
    if md.file_type().is_symlink() || !md.file_type().is_file() {
        return Err(inv(format!(
            "{label} '{}' must be a regular non-symlink file",
            path.display()
        )));
    }
    if expected_bytes == 0 || md.len() != expected_bytes {
        return Err(inv(format!(
            "{label} '{}' size {} bytes does not match expected {expected_bytes} bytes",
            path.display(),
            md.len()
        )));
    }
    Ok(md.len())
}

fn normalize_target_path(path: &Path) -> PathBuf {
    if let Ok(c) = fs::canonicalize(path) {
        return c;
    }
    let mut suffix = Vec::new();
    let mut cur = path;
    loop {
        if let Ok(c) = fs::canonicalize(cur) {
            let mut out = c;
            for part in suffix.into_iter().rev() {
                out.push(part);
            }
            return out;
        }
        match (cur.parent(), cur.file_name()) {
            (Some(parent), Some(name)) if parent != cur => {
                suffix.push(name.to_os_string());
                cur = parent;
            }
            _ => return path.to_path_buf(),
        }
    }
}

fn is_os_root_symlink(p: &Path) -> bool {
    p.parent() == Some(Path::new("/"))
        && matches!(
            p.file_name().and_then(|s| s.to_str()),
            Some("var" | "tmp" | "etc")
        )
}

pub(crate) fn check_no_symlink_ancestors(path: &Path, label: &str) -> Res {
    let mut cur = Some(path);
    while let Some(p) = cur {
        if p.as_os_str().is_empty() {
            break;
        }
        if !is_os_root_symlink(p) {
            match fs::symlink_metadata(p) {
                Ok(md) => {
                    if md.file_type().is_symlink() {
                        return Err(inv(format!(
                            "{label} '{}' traverses symlink '{}'",
                            path.display(),
                            p.display()
                        )));
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    return Err(BurstL2Error::io(
                        format!("stat {label} ancestor '{}'", p.display()),
                        e,
                    ))
                }
            }
        }
        cur = p.parent().filter(|parent| *parent != p);
    }
    Ok(())
}

fn check_safe_output_dir(
    out: &Path,
    inputs: &[&Path],
    overwrite: bool,
    allow_existing_dir: bool,
) -> Res {
    if out.as_os_str().is_empty() {
        return Err(inv("empty output_dir"));
    }
    check_no_symlink_ancestors(out, "output_dir")?;
    match fs::symlink_metadata(out) {
        Ok(md) => {
            if md.file_type().is_symlink() || !md.file_type().is_dir() {
                return Err(inv(format!(
                    "output_dir '{}' must be a real non-symlink directory",
                    out.display()
                )));
            }
            if !allow_existing_dir && !overwrite {
                return Err(BurstL2Error::OutputAlreadyExists {
                    path: out.display().to_string(),
                });
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(BurstL2Error::io(
                format!("stat output_dir '{}'", out.display()),
                e,
            ))
        }
    }
    let out_norm = normalize_target_path(out);
    for ip in inputs {
        let ip_norm = normalize_target_path(ip);
        if out_norm == ip_norm || ip_norm.starts_with(&out_norm) || out_norm.starts_with(&ip_norm) {
            return Err(inv(format!(
                "output_dir '{}' overlaps with input path '{}'",
                out_norm.display(),
                ip_norm.display()
            )));
        }
    }
    Ok(())
}

fn is_regular_non_symlink_file(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|md| !md.file_type().is_symlink() && md.file_type().is_file())
        .unwrap_or(false)
}

fn verify_artifact_entry(path: &Path, expected_bytes: u64, expected_sha256: &str) -> bool {
    let meta_ok = fs::symlink_metadata(path)
        .map(|md| {
            !md.file_type().is_symlink() && md.file_type().is_file() && md.len() == expected_bytes
        })
        .unwrap_or(false);
    if !meta_ok {
        return false;
    }
    compute_file_artifact(path, "")
        .map(|a| a.bytes == expected_bytes && a.sha256 == expected_sha256)
        .unwrap_or(false)
}

fn write_atomic_file(path: &Path, bytes: &[u8]) -> Res {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let fname = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("output");
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
        ^ (ATOMIC_FILE_NONCE.fetch_add(1, Ordering::Relaxed) as u128);
    let tmp = parent.join(format!(".tmp_{fname}_{}_{nonce:x}", std::process::id()));
    if let Err(e) = write_synced_file(&tmp, bytes) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(BurstL2Error::io(
            format!("atomic rename to '{}'", path.display()),
            e,
        ));
    }
    Ok(())
}

fn wr_f32(p: &Path, wh: [usize; 2], d: &[f32], o: GslcOverlapWindow, s: [f64; 2]) -> Res {
    write_projected_float32_geotiff(
        p, wh[0], wh[1], d, o.epsg, o.origin_x, o.origin_y, s[0], s[1],
    )
}
fn wr_u8(p: &Path, wh: [usize; 2], d: &[u8], o: GslcOverlapWindow, s: [f64; 2]) -> Res {
    write_projected_u8_geotiff(
        p, wh[0], wh[1], d, o.epsg, o.origin_x, o.origin_y, s[0], s[1],
    )
}

/// Computes the exact integer-pixel aligned overlap window between two North-up UTM GSLC grids.
pub fn compute_overlap_window(
    m: &GslcGridMeta,
    s: &GslcGridMeta,
) -> Result<GslcOverlapWindow, GslcValidationError> {
    compute_overlap_window_impl(m, s, true)
}

/// Computes the exact integer-pixel aligned overlap window without the legacy 64M-pixel cap,
/// for use by the `O(W)` streaming + tile-parallel NISAR GSLC pipeline.
pub fn compute_overlap_window_streaming(
    m: &GslcGridMeta,
    s: &GslcGridMeta,
) -> Result<GslcOverlapWindow, GslcValidationError> {
    compute_overlap_window_impl(m, s, false)
}

fn compute_overlap_window_impl(
    m: &GslcGridMeta,
    s: &GslcGridMeta,
    enforce_64m_cap: bool,
) -> Result<GslcOverlapWindow, GslcValidationError> {
    use NisarGslcErrorCode as E;
    let fail = |c, msg| Err(GslcValidationError::new(c, msg));
    if !is_valid_utm_epsg(m.epsg) || m.epsg != s.epsg {
        return fail(E::CrsMismatch, "UTM EPSG mismatch");
    }
    let d_fin = [m.dx, m.dy, s.dx, s.dy].iter().all(|v| v.is_finite());
    if !d_fin
        || m.dx <= 0.0
        || s.dx <= 0.0
        || m.dy >= 0.0
        || s.dy >= 0.0
        || (m.dx - s.dx).abs() >= NISAR_GSLC_SPACING_TOL
        || (m.dy - s.dy).abs() >= NISAR_GSLC_SPACING_TOL
    {
        return fail(
            E::SpacingMismatch,
            "grid spacing must be finite, North-up (dx > 0, dy < 0), and matching",
        );
    }
    let o_fin = [m.origin_x, m.origin_y, s.origin_x, s.origin_y]
        .iter()
        .all(|v| v.is_finite());
    if !o_fin {
        return fail(E::OriginMisaligned, "non-finite origin");
    }
    if m.width == 0 || m.height == 0 || s.width == 0 || s.height == 0 {
        return fail(E::LowOverlap, "zero grid dimension");
    }
    if enforce_64m_cap {
        if checked_pixels(m.width, m.height, "master").is_err()
            || checked_pixels(s.width, s.height, "secondary").is_err()
        {
            return fail(E::LowOverlap, "grid dimensions exceed pixel limit");
        }
    } else if m.width.checked_mul(m.height).is_none() || s.width.checked_mul(s.height).is_none() {
        return fail(E::LowOverlap, "grid dimensions overflow pixel count");
    }
    let (dx, dy) = (m.dx, -m.dy);
    let rx = (s.origin_x - m.origin_x) / dx;
    let ry = (m.origin_y - s.origin_y) / dy;
    let max_w = m.width.max(s.width) as f64 + 1.0;
    let max_h = m.height.max(s.height) as f64 + 1.0;
    if !rx.is_finite() || !ry.is_finite() || rx.abs() > max_w || ry.abs() > max_h {
        return fail(E::LowOverlap, "grids do not overlap");
    }
    if (rx - rx.round()).abs() >= NISAR_GSLC_ORIGIN_REL_TOL
        || (ry - ry.round()).abs() >= NISAR_GSLC_ORIGIN_REL_TOL
    {
        return fail(E::OriginMisaligned, "sub-pixel origin misalignment");
    }
    let sx = rx.round() as i64;
    let sy = ry.round() as i64;
    let (mc0, mr0) = (0_i64.max(sx), 0_i64.max(sy));
    let mc1 = (m.width as i64).min(sx.saturating_add(s.width as i64));
    let mr1 = (m.height as i64).min(sy.saturating_add(s.height as i64));
    if mc1 <= mc0 || mr1 <= mr0 {
        return fail(E::LowOverlap, "grids do not overlap");
    }
    let (w, h) = ((mc1 - mc0) as usize, (mr1 - mr0) as usize);
    let a = (w as f64) * (h as f64);
    let ratio = (a / ((m.width as f64) * (m.height as f64)))
        .min(a / ((s.width as f64) * (s.height as f64)));
    if ratio < NISAR_GSLC_MIN_OVERLAP_RATIO {
        return fail(E::LowOverlap, "overlap below 20% minimum");
    }
    Ok(GslcOverlapWindow {
        epsg: m.epsg,
        origin_x: m.origin_x + mc0 as f64 * dx,
        origin_y: m.origin_y - mr0 as f64 * dy,
        dx,
        dy_abs: dy,
        width: w,
        height: h,
        master_col_offset: mc0 as usize,
        master_row_offset: mr0 as usize,
        secondary_col_offset: (mc0 - sx) as usize,
        secondary_row_offset: (mr0 - sy) as usize,
        overlap_ratio: ratio,
    })
}

/// Fail-closed grid and radar consistency gate for a NISAR L2 GSLC pair.
pub fn validate_gslc_grid_pair(
    m: &GslcGridMeta,
    s: &GslcGridMeta,
) -> Result<GslcOverlapWindow, GslcValidationError> {
    validate_gslc_grid_pair_impl(m, s, true)
}

/// Fail-closed grid and radar consistency gate for streaming full-frame NISAR L2 GSLC pairs
/// (no 64M-pixel cap).
pub fn validate_gslc_grid_pair_streaming(
    m: &GslcGridMeta,
    s: &GslcGridMeta,
) -> Result<GslcOverlapWindow, GslcValidationError> {
    validate_gslc_grid_pair_impl(m, s, false)
}

fn validate_gslc_grid_pair_impl(
    m: &GslcGridMeta,
    s: &GslcGridMeta,
    enforce_64m_cap: bool,
) -> Result<GslcOverlapWindow, GslcValidationError> {
    use NisarGslcErrorCode as E;
    let fail = |c, msg| Err(GslcValidationError::new(c, msg));
    if !is_valid_utm_epsg(m.epsg) || m.epsg != s.epsg {
        return fail(E::CrsMismatch, "UTM EPSG mismatch");
    }
    let pm = norm_tag(&m.polarization, 2);
    if pm.is_none() || pm != norm_tag(&s.polarization, 2) {
        return fail(E::PolUnsupported, "only matching co-pol HH/VV supported");
    }
    let tf = m.track == s.track && m.frame == s.frame;
    let (pa, fa) = (norm_tag(&m.pass_direction, 0), norm_tag(&m.frequency, 1));
    let pf = pa.is_some()
        && pa == norm_tag(&s.pass_direction, 0)
        && fa.is_some()
        && fa == norm_tag(&s.frequency, 1);
    if !pf || !tf {
        return fail(E::PassOrFreqMismatch, "pass/frequency/track/frame mismatch");
    }
    for w in [m.wavelength_m, s.wavelength_m] {
        if w != 0.0 && (!w.is_finite() || w <= 0.0 || w > 2.0) {
            return fail(
                E::PassOrFreqMismatch,
                "invalid radar wavelength (must be finite and in (0, 2.0] m)",
            );
        }
    }
    if m.wavelength_m != 0.0
        && s.wavelength_m != 0.0
        && (m.wavelength_m - s.wavelength_m).abs() >= NISAR_GSLC_WAVELENGTH_TOL
    {
        return fail(
            E::PassOrFreqMismatch,
            "master and secondary radar wavelengths do not match",
        );
    }
    compute_overlap_window_impl(m, s, enforce_64m_cap)
}

fn lock_overlap_to_target(
    m: &GslcGridMeta,
    s: &GslcGridMeta,
    pair_ov: GslcOverlapWindow,
    tw: GslcOverlapWindow,
    enforce_64m_cap: bool,
) -> Res<GslcOverlapWindow> {
    if tw.epsg != pair_ov.epsg
        || tw.width == 0
        || tw.height == 0
        || !tw.origin_x.is_finite()
        || !tw.origin_y.is_finite()
        || !tw.dx.is_finite()
        || !tw.dy_abs.is_finite()
        || (tw.dx - pair_ov.dx).abs() >= NISAR_GSLC_SPACING_TOL
        || (tw.dy_abs - pair_ov.dy_abs).abs() >= NISAR_GSLC_SPACING_TOL
    {
        return Err(inv("target_window grid metadata does not match pair grid"));
    }
    if enforce_64m_cap {
        checked_pixels(tw.width, tw.height, "target_window")?;
    } else if tw.width.checked_mul(tw.height).is_none() {
        return Err(BurstL2Error::ArithmeticOverflow("target_window".into()));
    }
    let resolve_offset = |g: &GslcGridMeta, label: &str| -> Res<(usize, usize)> {
        let rx = (tw.origin_x - g.origin_x) / pair_ov.dx;
        let ry = (g.origin_y - tw.origin_y) / pair_ov.dy_abs;
        if !rx.is_finite()
            || !ry.is_finite()
            || (rx - rx.round()).abs() >= NISAR_GSLC_ORIGIN_REL_TOL
            || (ry - ry.round()).abs() >= NISAR_GSLC_ORIGIN_REL_TOL
        {
            return Err(inv(format!(
                "target_window origin is not integer-aligned with {label} grid"
            )));
        }
        let ci = rx.round() as i64;
        let ri = ry.round() as i64;
        if ci < 0
            || ri < 0
            || (ci as usize).saturating_add(tw.width) > g.width
            || (ri as usize).saturating_add(tw.height) > g.height
        {
            return Err(inv(format!(
                "target_window extends outside {label} grid bounds"
            )));
        }
        Ok((ci as usize, ri as usize))
    };
    let (mc, mr) = resolve_offset(m, "master")?;
    let (sc, sr) = resolve_offset(s, "secondary")?;
    let a = (tw.width as f64) * (tw.height as f64);
    let ratio = (a / ((m.width as f64) * (m.height as f64)))
        .min(a / ((s.width as f64) * (s.height as f64)));
    if ratio < NISAR_GSLC_MIN_OVERLAP_RATIO {
        return Err(GslcValidationError::new(
            NisarGslcErrorCode::LowOverlap,
            "target_window overlap below 20% minimum",
        )
        .into());
    }
    Ok(GslcOverlapWindow {
        epsg: tw.epsg,
        origin_x: tw.origin_x,
        origin_y: tw.origin_y,
        dx: pair_ov.dx,
        dy_abs: pair_ov.dy_abs,
        width: tw.width,
        height: tw.height,
        master_col_offset: mc,
        master_row_offset: mr,
        secondary_col_offset: sc,
        secondary_row_offset: sr,
        overlap_ratio: ratio,
    })
}

fn resolve_wavelength(m: &GslcGridMeta, s: &GslcGridMeta) -> Res<f64> {
    let lam = if m.wavelength_m != 0.0 {
        m.wavelength_m
    } else if s.wavelength_m != 0.0 {
        s.wavelength_m
    } else {
        NISAR_L_BAND_DEFAULT_WAVELENGTH_M
    };
    if !lam.is_finite() || lam <= 0.0 || lam > 2.0 {
        return Err(inv(format!("invalid radar wavelength {lam}")));
    }
    Ok(lam)
}

/// Strictly read-only preflight validation for a NISAR L2 GSLC pair. Writes zero bytes.
pub fn preflight_nisar_gslc_pair(req: &NisarGslcIfgRequest) -> Res<NisarGslcPreflightReport> {
    if req.multilook_x == 0 || req.multilook_y == 0 {
        return Err(inv("multilook_x and multilook_y must be >= 1"));
    }
    validate_coherence_window(req.coherence_window)?;
    req.goldstein.validate()?;
    req.unwrap.validate()?;
    let m = GslcGridMeta::load_from_json(&req.master_meta_json)?;
    let s = GslcGridMeta::load_from_json(&req.secondary_meta_json)?;
    let use_stream = req.streaming_mode || req.tiled_unwrap.is_some();
    if let Some(ref tc) = req.tiled_unwrap {
        tc.validate()?;
    }
    let m_exp = if use_stream {
        (m.width as u64)
            .checked_mul(m.height as u64)
            .and_then(|n| n.checked_mul(8))
            .ok_or_else(|| BurstL2Error::ArithmeticOverflow("master bytes".into()))?
    } else {
        checked_pixels(m.width, m.height, "master")?
            .checked_mul(8)
            .ok_or_else(|| BurstL2Error::ArithmeticOverflow("master bytes".into()))? as u64
    };
    let s_exp = if use_stream {
        (s.width as u64)
            .checked_mul(s.height as u64)
            .and_then(|n| n.checked_mul(8))
            .ok_or_else(|| BurstL2Error::ArithmeticOverflow("secondary bytes".into()))?
    } else {
        checked_pixels(s.width, s.height, "secondary")?
            .checked_mul(8)
            .ok_or_else(|| BurstL2Error::ArithmeticOverflow("secondary bytes".into()))?
            as u64
    };
    validate_complex_bin_file(&req.master_complex_bin, m_exp, "master_complex_bin")?;
    validate_complex_bin_file(&req.secondary_complex_bin, s_exp, "secondary_complex_bin")?;
    let pair_ov = validate_gslc_grid_pair_impl(&m, &s, !use_stream)?;
    let ov = match req.target_window {
        Some(tw) => lock_overlap_to_target(&m, &s, pair_ov, tw, !use_stream)?,
        None => pair_ov,
    };
    let (ow, oh) = (ov.width / req.multilook_x, ov.height / req.multilook_y);
    let lam = resolve_wavelength(&m, &s)?;
    if ow == 0 || oh == 0 {
        return Err(inv("multilooked overlap dimensions must be >= 1"));
    }
    let t1 = parse_iso8601_utc(&m.acq_time_utc)?.2;
    let t2 = parse_iso8601_utc(&s.acq_time_utc)?.2;
    let dt = (t2 - t1) as f64 / 86_400.0;
    if dt == 0.0 {
        return Err(inv(
            "zero temporal baseline: master and secondary have identical acquisition timestamp",
        ));
    }
    let x1 = ov.origin_x + ow as f64 * ov.dx * req.multilook_x as f64;
    let y1 = ov.origin_y - oh as f64 * ov.dy_abs * req.multilook_y as f64;
    let b = compute_utm_wgs84_bbox(ov.epsg, ov.origin_x, x1, ov.origin_y, y1)?;
    let mut warnings = Vec::new();
    if ov.overlap_ratio < 0.80 {
        warnings.push(format!(
            "PARTIAL_GSLC_OVERLAP ({:.1}%)",
            ov.overlap_ratio * 100.0
        ));
    }
    Ok(NisarGslcPreflightReport {
        ok: true,
        overlap: ov,
        output_shape: [oh, ow],
        wavelength_m: lam,
        temporal_baseline_days: dt,
        wgs84_bbox: b,
        warnings,
    })
}

fn check_cancelled(cancel: Option<&AtomicBool>) -> Res<()> {
    if cancel.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
        return Err(inv("NISAR_GSLC_CANCELLED: job cancelled by user"));
    }
    Ok(())
}

/// Runs the single-pair NISAR L2 GSLC interferometry pipeline with fail-closed validation.
pub fn run_nisar_gslc_pair(
    req: &NisarGslcIfgRequest,
    progress: Option<&dyn Fn(StageProgress)>,
) -> Res<NisarGslcPairResult> {
    run_nisar_gslc_pair_cancellable(req, progress, None)
}

/// Runs the single-pair NISAR L2 GSLC interferometry pipeline with cooperative cancellation.
pub fn run_nisar_gslc_pair_cancellable(
    req: &NisarGslcIfgRequest,
    progress: Option<&dyn Fn(StageProgress)>,
    cancel: Option<&AtomicBool>,
) -> Res<NisarGslcPairResult> {
    if req.streaming_mode || req.tiled_unwrap.is_some() {
        let m_meta = GslcGridMeta::load_from_json(&req.master_meta_json)?;
        let s_meta = GslcGridMeta::load_from_json(&req.secondary_meta_json)?;
        let inputs = [
            req.master_meta_json.as_path(),
            req.master_complex_bin.as_path(),
            req.secondary_meta_json.as_path(),
            req.secondary_complex_bin.as_path(),
        ];
        let mut tiled_cfg = req
            .tiled_unwrap
            .clone()
            .unwrap_or_else(|| TiledUnwrapConfig {
                unwrap: req.unwrap,
                ..Default::default()
            });
        tiled_cfg.unwrap = req.unwrap;
        let backend = create_default_backend(tiled_cfg.backend);
        let mut m_reader = FileSeekComplexReader::open_with_meta(m_meta, &req.master_complex_bin)?;
        let mut s_reader =
            FileSeekComplexReader::open_with_meta(s_meta, &req.secondary_complex_bin)?;
        return run_nisar_gslc_pair_streaming_with_readers(
            &mut m_reader,
            &mut s_reader,
            &NisarGslcStreamingParams {
                output_dir: req.output_dir.clone(),
                protected_inputs: inputs.iter().map(|p| p.to_path_buf()).collect(),
                multilook_x: req.multilook_x,
                multilook_y: req.multilook_y,
                coherence_window: req.coherence_window,
                goldstein: req.goldstein,
                tiled_unwrap: tiled_cfg,
                export_mintpy_compat: req.export_mintpy_compat,
                overwrite: req.overwrite,
                target_window: req.target_window,
                tiff_options: StreamingTiffOptions::default(),
                overlap_ratio_override: None,
            },
            backend.as_ref(),
            progress,
            cancel,
        );
    }
    let t0 = Instant::now();
    check_cancelled(cancel)?;
    emit(progress, "validate_grid", 0.05);
    let inputs = [
        req.master_meta_json.as_path(),
        req.master_complex_bin.as_path(),
        req.secondary_meta_json.as_path(),
        req.secondary_complex_bin.as_path(),
    ];
    check_safe_output_dir(&req.output_dir, &inputs, req.overwrite, false)?;
    let pre = preflight_nisar_gslc_pair(req)?;
    check_cancelled(cancel)?;
    let (o, load) = (pre.overlap, GslcExtractedLayer::load_from_files);
    let master = load(&req.master_meta_json, &req.master_complex_bin)?;
    let sec = load(&req.secondary_meta_json, &req.secondary_complex_bin)?;
    check_cancelled(cancel)?;
    emit(progress, "interferogram", 0.35);
    let ifg = compute_ifg(&master, &sec, o, req, cancel)?;
    let (w, h) = (ifg.w, ifg.h);
    let mask: Vec<bool> = ifg.wph.iter().map(|v| v.is_finite()).collect();
    check_cancelled(cancel)?;
    let (filt, alpha) = if req.goldstein.enabled {
        emit(progress, "goldstein", 0.55);
        let g = apply_goldstein_filter_cancellable(
            w,
            h,
            &ifg.ml_c,
            &ifg.coh,
            &mask,
            &req.goldstein,
            cancel,
        )?;
        (Some(g.filtered_phase), g.mean_alpha)
    } else {
        (None, 0.0)
    };
    check_cancelled(cancel)?;
    let phase = filt.as_deref().unwrap_or(&ifg.wph);
    emit(progress, "unwrap", 0.70);
    let (unw, uname, wopt) = unwrap_phase_2d(w, h, phase, &ifg.coh, pre.wavelength_m, &req.unwrap)?;
    check_cancelled(cancel)?;
    let mut warnings = pre.warnings;
    let method = wopt.map_or(req.unwrap.method, |msg| {
        warnings.push(msg);
        UnwrapMethod::QualityGuided
    });
    let sc = [
        o.dx * req.multilook_x as f64,
        o.dy_abs * req.multilook_y as f64,
    ];
    let rx = o.origin_x + (unw.reference_pixel[1] as f64 + 0.5) * sc[0];
    let ry = o.origin_y - (unw.reference_pixel[0] as f64 + 0.5) * sc[1];
    let (rlat, rlon) = utm_to_wgs84(o.epsg, rx, ry)?;
    let unwrap_qc = UnwrapQcReport {
        unwrapper: uname.into(),
        unwrap_method: method,
        unwrapped_valid_ratio: unw.unwrapped_valid_ratio,
        residue_count: unw.residue_count,
        residue_density: unw.residue_density,
        connected_components: unw.connected_components,
        main_component_ratio: unw.main_component_ratio,
        re_wrapped_rmse_rad: unw.re_wrapped_rmse_rad,
        reference_pixel: unw.reference_pixel,
        reference_latlon: [rlat, rlon],
        reference_wrapped_phase_rad: unw.reference_wrapped_phase_rad,
        los_min_mm: unw.los_min_mm,
        los_max_mm: unw.los_max_mm,
        los_mean_mm: unw.los_mean_mm,
        los_p98_abs_mm: unw.los_p98_abs_mm,
        los_robust_clip_abs_mm: unw.los_robust_clip_abs_mm,
    };
    check_cancelled(cancel)?;
    emit(progress, "export_geotiff", 0.85);
    let staging = StagingDir::create_sibling(&req.output_dir, "nisar_gslc")?;
    let sdir = staging.path();
    let mut f32s: Vec<(&str, &[f32])> = vec![
        ("wrapped_phase_utm.tif", &ifg.wph),
        ("coherence_utm.tif", &ifg.coh),
        ("amplitude_db_utm.tif", &ifg.amp_db),
        ("unwrapped_phase_utm.tif", &unw.unwrapped_phase),
        ("los_displacement_mm_utm.tif", &unw.los_displacement_mm),
    ];
    if let Some(ref fp) = filt {
        f32s.push(("filtered_phase_utm.tif", fp));
    }
    let mut names = Vec::with_capacity(20);
    for (n, d) in f32s {
        wr_f32(&sdir.join(n), [w, h], d, o, sc)?;
        names.push(n.into());
    }
    let cc_u8: Vec<u8> = unw.conn_comp.iter().map(|&v| v.min(255) as u8).collect();
    wr_u8(&sdir.join("conncomp_utm.tif"), [w, h], &cc_u8, o, sc)?;
    let gp = resample_utm_to_geocoded(
        o.epsg,
        o.origin_x,
        o.origin_y,
        sc,
        w,
        h,
        pre.wgs84_bbox,
        &unw.los_displacement_mm,
        &unw.unwrapped_phase,
        phase,
        &ifg.coh,
        ifg.valid_ratio,
        cancel,
    )?;
    write_mercator_overlay_pngs(sdir, &gp, unw.los_robust_clip_abs_mm)?;
    let base = [
        "conncomp_utm.tif",
        "los_displacement_map_3857.png",
        "wrapped_phase_map_3857.png",
        "coherence_map_3857.png",
    ];
    names.extend(base.map(String::from));
    let (mp_stem, mp_dir) = if req.export_mintpy_compat {
        let st = mintpy_stem(&master.meta, &sec.meta, pre.temporal_baseline_days)?;
        let mp = sdir.join("mintpy_compat").join(&st);
        fs::create_dir_all(&mp).map_err(ioe("create mintpy_compat"))?;
        let files = write_nisar_mintpy_compat_pair(
            &mp,
            &st,
            &master.meta,
            &sec.meta,
            o,
            req.multilook_x,
            req.multilook_y,
            pre.wavelength_m,
            &unw.unwrapped_phase,
            &ifg.coh,
            &cc_u8,
            method.as_str(),
        )?;
        names.extend(files.into_iter().map(|f| format!("mintpy_compat/{st}/{f}")));
        let md = req.output_dir.join("mintpy_compat").join(&st);
        (Some(st), Some(md))
    } else {
        (None, None)
    };
    let mut artifacts = Vec::with_capacity(names.len());
    for r in &names {
        artifacts.push(compute_file_artifact(&sdir.join(r), r)?);
    }
    let mm = &master.meta;
    let pass = norm_tag(&mm.pass_direction, 0).unwrap_or("ASCENDING");
    let qc_report = NisarGslcQcReport {
        schema_version: NISAR_GSLC_SCHEMA_VERSION,
        epsg: o.epsg,
        origin_m: [o.origin_x, o.origin_y],
        pixel_scale_m: sc,
        output_shape: [h, w],
        multilook: Some([req.multilook_x, req.multilook_y]),
        overlap_ratio: o.overlap_ratio,
        wavelength_m: pre.wavelength_m,
        pass_direction: pass.into(),
        frequency: norm_tag(&mm.frequency, 1).unwrap_or("A").into(),
        polarization: norm_tag(&mm.polarization, 2).unwrap_or("HH").into(),
        master_date: mm.compact_date()?,
        secondary_date: sec.meta.compact_date()?,
        temporal_baseline_days: pre.temporal_baseline_days,
        wgs84_bbox: pre.wgs84_bbox,
        valid_pixel_ratio: ifg.valid_ratio,
        mean_coherence: ifg.mean_coh,
        goldstein_mean_alpha: alpha,
        unwrap_qc,
        mintpy_pair_stem: mp_stem,
        warnings,
        total_elapsed_ms: t0.elapsed().as_millis() as u64,
        artifacts,
        streaming_mode: false,
        tile_grid: None,
        tile_size: None,
        tile_overlap: None,
        unwrapper_backend: None,
        seam_closure_loops_checked: 0,
        seam_closure_residuals: 0,
        seam_max_phase_jump_rad: 0.0,
        tiles_resumed: 0,
        peak_rss_mb: read_peak_rss_mb(),
    };
    let jb = serde_json::to_vec_pretty(&qc_report).map_err(|e| inv(e.to_string()))?;
    write_synced_file(&sdir.join(NISAR_GSLC_QC_FILENAME), &jb)?;
    staging.commit_to(&req.output_dir, req.overwrite)?;
    emit(progress, "done", 1.0);
    let qc_json_path = req.output_dir.join(NISAR_GSLC_QC_FILENAME);
    Ok(NisarGslcPairResult {
        output_dir: req.output_dir.clone(),
        mintpy_pair_dir: mp_dir,
        qc_json_path,
        qc_report,
    })
}

/// Parameters for executing the `O(W)` chunked streaming & tile-parallel NISAR L2 GSLC
/// interferometry pipeline over arbitrary [`ComplexGridReader`] sources (e.g., HDF5 strip pipes
/// or `FileSeekComplexReader`).
#[derive(Debug, Clone)]
pub struct NisarGslcStreamingParams {
    pub output_dir: PathBuf,
    pub protected_inputs: Vec<PathBuf>,
    pub multilook_x: usize,
    pub multilook_y: usize,
    pub coherence_window: [usize; 2],
    pub goldstein: GoldsteinConfig,
    pub tiled_unwrap: TiledUnwrapConfig,
    pub export_mintpy_compat: bool,
    pub overwrite: bool,
    pub target_window: Option<GslcOverlapWindow>,
    pub tiff_options: StreamingTiffOptions,
    /// Optional true global/pair overlap ratio when callers pre-crop streaming HDF5 readers
    /// to an overlap window prior to invoking this function.
    pub overlap_ratio_override: Option<f64>,
}

fn dir_contains_only_tile_checkpoints(dir: &Path) -> bool {
    let Ok(rd) = fs::read_dir(dir) else {
        return false;
    };
    let mut saw_ckpt = false;
    for entry in rd.flatten() {
        let name = entry.file_name();
        if name == TILE_CHECKPOINT_DIR_NAME {
            saw_ckpt = true;
        } else {
            return false;
        }
    }
    saw_ckpt
}

fn read_peak_rss_mb() -> Option<f64> {
    #[cfg(target_os = "linux")]
    {
        let status = fs::read_to_string("/proc/self/status").ok()?;
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("VmHWM:") {
                let kb = rest.split_whitespace().next()?.parse::<f64>().ok()?;
                return Some((kb / 1024.0 * 10.0).round() / 10.0);
            }
        }
        None
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

fn compute_streaming_tile_fingerprint(
    m: &GslcGridMeta,
    s: &GslcGridMeta,
    ov: GslcOverlapWindow,
    p: &NisarGslcStreamingParams,
    lam: f64,
    st1: &Stage1StreamSummary,
    backend_id: &str,
) -> Res<String> {
    let base = format!(
        "v3|{}|{}|{}|{}|{:016x}|{:016x}|{:016x}|{:016x}|{}x{}|ml={}x{}|cw={:?}|g={:?}|lam={:016x}|m_acq={}|s_acq={}|m_id={:?}|s_id={:?}",
        ov.epsg,
        m.frequency,
        m.polarization,
        m.pass_direction,
        ov.origin_x.to_bits(),
        ov.origin_y.to_bits(),
        ov.dx.to_bits(),
        ov.dy_abs.to_bits(),
        ov.width,
        ov.height,
        p.multilook_x,
        p.multilook_y,
        p.coherence_window,
        p.goldstein,
        lam.to_bits(),
        m.acq_time_utc,
        s.acq_time_utc,
        m.granule_id,
        s.granule_id,
    );
    compute_effective_tile_fingerprint(
        &base,
        &st1.phase_for_unwrap_sha256,
        &st1.coherence_sha256,
        &p.tiled_unwrap,
        backend_id,
    )
}

/// Runs the full 3-stage `O(W)` chunked streaming + tile-parallel NISAR L2 GSLC pipeline
/// directly from any pair of [`ComplexGridReader`] sources without loading full scenes into RAM.
pub fn run_nisar_gslc_pair_streaming_with_readers(
    master: &mut dyn ComplexGridReader,
    secondary: &mut dyn ComplexGridReader,
    params: &NisarGslcStreamingParams,
    backend: &dyn TiledUnwrapperBackend,
    progress: Option<&dyn Fn(StageProgress)>,
    cancel: Option<&AtomicBool>,
) -> Res<NisarGslcPairResult> {
    let t0 = Instant::now();
    check_cancelled(cancel)?;
    emit(progress, "validate_grid", 0.05);

    if params.multilook_x == 0 || params.multilook_y == 0 {
        return Err(inv("multilook_x and multilook_y must be >= 1"));
    }
    validate_coherence_window(params.coherence_window)?;
    params.goldstein.validate()?;
    params.tiled_unwrap.validate()?;

    let resuming_ckpt_dir = params.tiled_unwrap.resume_skip_valid
        && !params.overwrite
        && params.output_dir.is_dir()
        && dir_contains_only_tile_checkpoints(&params.output_dir);
    let input_refs: Vec<&Path> = params
        .protected_inputs
        .iter()
        .map(PathBuf::as_path)
        .collect();
    check_safe_output_dir(
        &params.output_dir,
        &input_refs,
        params.overwrite || resuming_ckpt_dir,
        false,
    )?;

    let m_meta = master.meta().clone();
    let s_meta = secondary.meta().clone();
    let pair_ov = validate_gslc_grid_pair_streaming(&m_meta, &s_meta)?;
    let ov = match params.target_window {
        Some(tw) => lock_overlap_to_target(&m_meta, &s_meta, pair_ov, tw, false)?,
        None => pair_ov,
    };
    let ow = ov.width / params.multilook_x;
    let oh = ov.height / params.multilook_y;
    if ow == 0 || oh == 0 {
        return Err(inv("multilooked overlap dimensions must be >= 1"));
    }
    let lam = resolve_wavelength(&m_meta, &s_meta)?;
    let t1 = parse_iso8601_utc(&m_meta.acq_time_utc)?.2;
    let t2 = parse_iso8601_utc(&s_meta.acq_time_utc)?.2;
    let dt = (t2 - t1) as f64 / 86_400.0;
    if dt == 0.0 {
        return Err(inv(
            "zero temporal baseline: master and secondary have identical acquisition timestamp",
        ));
    }
    let sc = [
        ov.dx * (params.multilook_x as f64),
        ov.dy_abs * (params.multilook_y as f64),
    ];
    let x1 = ov.origin_x + (ow as f64) * sc[0];
    let y1 = ov.origin_y - (oh as f64) * sc[1];
    let wgs84_bbox = compute_utm_wgs84_bbox(ov.epsg, ov.origin_x, x1, ov.origin_y, y1)?;
    let effective_overlap_ratio = match params.overlap_ratio_override {
        Some(r) if r.is_finite() && (0.0..=1.0).contains(&r) => r.min(ov.overlap_ratio),
        _ => ov.overlap_ratio,
    };
    let mut warnings = Vec::new();
    if effective_overlap_ratio < 0.80 {
        warnings.push(format!(
            "PARTIAL_GSLC_OVERLAP ({:.1}%)",
            effective_overlap_ratio * 100.0
        ));
    }

    check_cancelled(cancel)?;
    let staging = StagingDir::create_sibling(&params.output_dir, "nisar_gslc_stream")?;
    let sdir = staging.path();

    // Stage 1: O(W) streaming interferogram + ring-buffer coherence + strip Goldstein.
    emit(progress, "interferogram", 0.25);
    let wph_tif = sdir.join("wrapped_phase_utm.tif");
    let coh_tif = sdir.join("coherence_utm.tif");
    let amp_tif = sdir.join("amplitude_db_utm.tif");
    let filt_tif = params
        .goldstein
        .enabled
        .then(|| sdir.join("filtered_phase_utm.tif"));

    let st1 = stream_stage1_ifg_and_goldstein(
        master,
        secondary,
        ov,
        params.multilook_x,
        params.multilook_y,
        params.coherence_window,
        params.goldstein,
        &Stage1OutputPaths {
            wrapped_phase_tif: &wph_tif,
            coherence_tif: &coh_tif,
            amplitude_db_tif: &amp_tif,
            filtered_phase_tif: filt_tif.as_deref(),
        },
        params.tiff_options,
        cancel,
    )?;
    check_cancelled(cancel)?;

    // Stage 2 + 3a/3b: Overlapped tile-parallel phase unwrapping, atomic checkpoints & seam stitching.
    emit(progress, "unwrap", 0.55);
    let phase_for_unwrap = filt_tif.as_deref().unwrap_or(&wph_tif);
    let ckpt_dir = params.output_dir.join(TILE_CHECKPOINT_DIR_NAME);
    let mut effective_tiled_cfg = params.tiled_unwrap.clone();
    if params.overwrite {
        effective_tiled_cfg.resume_skip_valid = false;
        check_no_symlink_ancestors(&ckpt_dir, "tile checkpoint dir")?;
        if let Ok(md) = fs::symlink_metadata(&ckpt_dir) {
            if md.file_type().is_symlink() || !md.file_type().is_dir() {
                return Err(inv(format!(
                    "tile checkpoint dir '{}' must be a real non-symlink directory",
                    ckpt_dir.display()
                )));
            }
            fs::remove_dir_all(&ckpt_dir).map_err(ioe("purge stale tile checkpoints"))?;
        }
    }
    let fp_sha = compute_streaming_tile_fingerprint(
        &m_meta,
        &s_meta,
        ov,
        params,
        lam,
        &st1,
        backend.backend_id(),
    )?;
    let unw_tif = sdir.join("unwrapped_phase_utm.tif");
    let los_tif = sdir.join("los_displacement_mm_utm.tif");
    let cc_tif = sdir.join("conncomp_utm.tif");

    let tiled = run_tiled_unwrap_to_geotiffs(
        phase_for_unwrap,
        &coh_tif,
        ov,
        sc,
        lam,
        &effective_tiled_cfg,
        backend,
        &ckpt_dir,
        &fp_sha,
        &TiledUnwrapOutputPaths {
            unwrapped_phase_tif: &unw_tif,
            los_displacement_tif: &los_tif,
            conncomp_tif: &cc_tif,
        },
        params.tiff_options,
        false, // cleaned up only after staging commit succeeds
        cancel,
    )?;
    warnings.extend(tiled.warnings.clone());
    check_cancelled(cancel)?;

    // Stage 3c: Decimated <=2048px WebMercator PNG previews directly from UTM GeoTIFFs.
    emit(progress, "export_geotiff", 0.85);
    write_decimated_utm_mercator_pngs(
        sdir,
        ov.epsg,
        ov.origin_x,
        ov.origin_y,
        sc,
        wgs84_bbox,
        &los_tif,
        phase_for_unwrap,
        &coh_tif,
        tiled.unwrap_qc.los_robust_clip_abs_mm,
        cancel,
    )?;

    let mut names: Vec<String> = vec![
        "wrapped_phase_utm.tif".into(),
        "coherence_utm.tif".into(),
        "amplitude_db_utm.tif".into(),
        "unwrapped_phase_utm.tif".into(),
        "los_displacement_mm_utm.tif".into(),
    ];
    if filt_tif.is_some() {
        names.push("filtered_phase_utm.tif".into());
    }
    names.extend(
        [
            "conncomp_utm.tif",
            "los_displacement_map_3857.png",
            "wrapped_phase_map_3857.png",
            "coherence_map_3857.png",
        ]
        .map(String::from),
    );

    // Stage 3d: Streaming MintPy-ready export (100% backward-compatible layout & WAVELENGTH).
    let (mp_stem, mp_dir) = if params.export_mintpy_compat {
        let st = mintpy_stem(&m_meta, &s_meta, dt)?;
        let mp = sdir.join("mintpy_compat").join(&st);
        fs::create_dir_all(&mp).map_err(ioe("create mintpy_compat"))?;
        let files = write_nisar_mintpy_compat_pair_streaming(
            &mp,
            &st,
            &m_meta,
            &s_meta,
            ov,
            params.multilook_x,
            params.multilook_y,
            lam,
            &unw_tif,
            &coh_tif,
            &cc_tif,
            tiled.unwrap_qc.unwrap_method.as_str(),
            params.tiff_options,
            cancel,
        )?;
        names.extend(files.into_iter().map(|f| format!("mintpy_compat/{st}/{f}")));
        let md = params.output_dir.join("mintpy_compat").join(&st);
        (Some(st), Some(md))
    } else {
        (None, None)
    };

    let mut artifacts = Vec::with_capacity(names.len());
    for r in &names {
        artifacts.push(compute_file_artifact(&sdir.join(r), r)?);
    }

    let pass = norm_tag(&m_meta.pass_direction, 0).unwrap_or("ASCENDING");
    let qc_report = NisarGslcQcReport {
        schema_version: NISAR_GSLC_STREAM_SCHEMA_VERSION,
        epsg: ov.epsg,
        origin_m: [ov.origin_x, ov.origin_y],
        pixel_scale_m: sc,
        output_shape: [oh, ow],
        multilook: Some([params.multilook_x, params.multilook_y]),
        overlap_ratio: effective_overlap_ratio,
        wavelength_m: lam,
        pass_direction: pass.into(),
        frequency: norm_tag(&m_meta.frequency, 1).unwrap_or("A").into(),
        polarization: norm_tag(&m_meta.polarization, 2).unwrap_or("HH").into(),
        master_date: m_meta.compact_date()?,
        secondary_date: s_meta.compact_date()?,
        temporal_baseline_days: dt,
        wgs84_bbox,
        valid_pixel_ratio: st1.valid_pixel_ratio,
        mean_coherence: st1.mean_coherence,
        goldstein_mean_alpha: st1.goldstein_mean_alpha,
        unwrap_qc: tiled.unwrap_qc,
        mintpy_pair_stem: mp_stem,
        warnings,
        total_elapsed_ms: t0.elapsed().as_millis() as u64,
        artifacts,
        streaming_mode: true,
        tile_grid: Some(tiled.tile_grid),
        tile_size: Some(tiled.tile_size),
        tile_overlap: Some(tiled.tile_overlap),
        unwrapper_backend: Some(tiled.unwrapper_backend),
        seam_closure_loops_checked: tiled.seam_closure_loops_checked,
        seam_closure_residuals: tiled.seam_closure_residuals,
        seam_max_phase_jump_rad: tiled.seam_max_phase_jump_rad,
        tiles_resumed: tiled.tiles_resumed,
        peak_rss_mb: read_peak_rss_mb(),
    };
    let jb = serde_json::to_vec_pretty(&qc_report).map_err(|e| inv(e.to_string()))?;
    write_synced_file(&sdir.join(NISAR_GSLC_QC_FILENAME), &jb)?;

    // Commit staged outputs atomically (which also replaces any `.tile_checkpoints/` dir).
    staging.commit_to(
        &params.output_dir,
        params.overwrite || resuming_ckpt_dir || ckpt_dir.exists(),
    )?;
    // Ensure no checkpoint dir remains after commit.
    if let Ok(md) = fs::symlink_metadata(&ckpt_dir) {
        if !md.file_type().is_symlink() && md.is_dir() {
            let _ = fs::remove_dir_all(&ckpt_dir);
        }
    }

    emit(progress, "done", 1.0);
    let qc_json_path = params.output_dir.join(NISAR_GSLC_QC_FILENAME);
    Ok(NisarGslcPairResult {
        output_dir: params.output_dir.clone(),
        mintpy_pair_dir: mp_dir,
        qc_json_path,
        qc_report,
    })
}

/// Streams a MintPy-ready UTM pair directory in `O(W)` RAM directly from on-disk UTM
/// GeoTIFF/BigTIFFs, preserving the exact `write_nisar_mintpy_compat_pair` contract.
#[allow(clippy::too_many_arguments)]
pub fn write_nisar_mintpy_compat_pair_streaming(
    dir: &Path,
    stem: &str,
    m: &GslcGridMeta,
    s: &GslcGridMeta,
    o: GslcOverlapWindow,
    ml_x: usize,
    ml_y: usize,
    lam: f64,
    unw_tif: &Path,
    coh_tif: &Path,
    cc_tif: &Path,
    unw_label: &str,
    tiff_opts: StreamingTiffOptions,
    cancel: Option<&AtomicBool>,
) -> Result<Vec<String>, BurstL2Error> {
    let (w, h) = (o.width / ml_x, o.height / ml_y);
    if w == 0 || h == 0 {
        return Err(inv("MintPy dimensions must be non-zero"));
    }
    let sc = [o.dx * ml_x as f64, o.dy_abs * ml_y as f64];
    let mut r_unw = ProjectedGeoTiffReader::open(unw_tif)?;
    let mut r_coh = ProjectedGeoTiffReader::open(coh_tif)?;
    let mut r_cc = ProjectedGeoTiffReader::open(cc_tif)?;
    if (r_unw.width(), r_unw.height()) != (w, h)
        || (r_coh.width(), r_coh.height()) != (w, h)
        || (r_cc.width(), r_cc.height()) != (w, h)
    {
        return Err(inv("MintPy streaming input GeoTIFF dimensions mismatch"));
    }

    let desc = norm_tag(&m.pass_direction, 0) == Some("DESCENDING");
    let (th, ph) = match m.look_vector_enu {
        Some([e, n_v, u]) if (e * e + n_v * n_v + u * u).sqrt() > 1e-6 => {
            let l = (e * e + n_v * n_v + u * u).sqrt();
            ((u / l).clamp(-1.0, 1.0).asin() as f32, n_v.atan2(e) as f32)
        }
        _ => {
            let inc = m.incidence_deg.unwrap_or(38.0).clamp(15.0, 65.0);
            let az = if desc { -12.0_f64 } else { 168.0 };
            ((90.0 - inc).to_radians() as f32, az.to_radians() as f32)
        }
    };

    let unw_nm = format!("{stem}_unw_phase_clip.tif");
    let corr_nm = format!("{stem}_corr_clip.tif");
    let lt_nm = format!("{stem}_lv_theta_clip.tif");
    let lp_nm = format!("{stem}_lv_phi_clip.tif");
    let dem_nm = format!("{stem}_dem_clip.tif");
    let cc_nm = format!("{stem}_conncomp_clip.tif");

    let mut w_unw = StreamingProjectedGeoTiffWriter::create_float32(
        &dir.join(&unw_nm),
        w,
        h,
        o.epsg,
        o.origin_x,
        o.origin_y,
        sc[0],
        sc[1],
        tiff_opts,
    )?;
    let mut w_corr = StreamingProjectedGeoTiffWriter::create_float32(
        &dir.join(&corr_nm),
        w,
        h,
        o.epsg,
        o.origin_x,
        o.origin_y,
        sc[0],
        sc[1],
        tiff_opts,
    )?;
    let mut w_lt = StreamingProjectedGeoTiffWriter::create_float32(
        &dir.join(&lt_nm),
        w,
        h,
        o.epsg,
        o.origin_x,
        o.origin_y,
        sc[0],
        sc[1],
        tiff_opts,
    )?;
    let mut w_lp = StreamingProjectedGeoTiffWriter::create_float32(
        &dir.join(&lp_nm),
        w,
        h,
        o.epsg,
        o.origin_x,
        o.origin_y,
        sc[0],
        sc[1],
        tiff_opts,
    )?;
    let mut w_dem = StreamingProjectedGeoTiffWriter::create_float32(
        &dir.join(&dem_nm),
        w,
        h,
        o.epsg,
        o.origin_x,
        o.origin_y,
        sc[0],
        sc[1],
        tiff_opts,
    )?;
    let mut w_cc = StreamingProjectedGeoTiffWriter::create_u8(
        &dir.join(&cc_nm),
        w,
        h,
        o.epsg,
        o.origin_x,
        o.origin_y,
        sc[0],
        sc[1],
        tiff_opts,
    )?;

    let batch_rows = (262_144 / w.max(1)).clamp(1, 256);
    let mut lt_buf = Vec::new();
    let mut lp_buf = Vec::new();
    let mut dem_buf = Vec::new();
    let mut r0 = 0usize;
    while r0 < h {
        check_cancelled(cancel)?;
        let r1 = (r0 + batch_rows).min(h);
        let unw_b = r_unw.read_f32_window(r0, r1, 0, w)?;
        let coh_b = r_coh.read_f32_window(r0, r1, 0, w)?;
        let cc_b = r_cc.read_u8_window(r0, r1, 0, w)?;
        let npx = (r1 - r0) * w;
        lt_buf.clear();
        lp_buf.clear();
        lt_buf.reserve(npx);
        lp_buf.reserve(npx);
        for &c in &coh_b {
            if c.is_finite() {
                lt_buf.push(th);
                lp_buf.push(ph);
            } else {
                lt_buf.push(f32::NAN);
                lp_buf.push(f32::NAN);
            }
        }
        dem_buf.resize(npx, 0.0f32);
        w_unw.write_f32_rows(&unw_b)?;
        w_corr.write_f32_rows(&coh_b)?;
        w_lt.write_f32_rows(&lt_buf)?;
        w_lp.write_f32_rows(&lp_buf)?;
        w_dem.write_f32_rows(&dem_buf)?;
        w_cc.write_u8_rows(&cc_b)?;
        r0 = r1;
    }
    let _ = w_unw.finish()?;
    let _ = w_corr.finish()?;
    let _ = w_lt.finish()?;
    let _ = w_lp.finish()?;
    let _ = w_dem.finish()?;
    let _ = w_cc.finish()?;

    let mut out = vec![unw_nm, corr_nm, lt_nm, lp_nm, dem_nm, cc_nm];
    write_nisar_mintpy_sidecars(dir, stem, m, s, o, ml_x, ml_y, lam, unw_label, &mut out)?;
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn write_nisar_mintpy_sidecars(
    dir: &Path,
    stem: &str,
    m: &GslcGridMeta,
    s: &GslcGridMeta,
    o: GslcOverlapWindow,
    ml_x: usize,
    ml_y: usize,
    lam: f64,
    unw_label: &str,
    out: &mut Vec<String>,
) -> Result<(), BurstL2Error> {
    let (w, h) = (o.width / ml_x, o.height / ml_y);
    let sc = [o.dx * ml_x as f64, o.dy_abs * ml_y as f64];
    let desc = norm_tag(&m.pass_direction, 0) == Some("DESCENDING");
    let (m_date, _, _, utc_s) = parse_iso8601_utc(&m.acq_time_utc)?;
    let s_date = s.compact_date()?;
    let date12 = format!("{m_date}-{s_date}");
    let utm_zone = utm_zone_label(o.epsg)?;
    let hdg = m.heading_deg.unwrap_or(if desc { -168.0 } else { -12.0 });
    let gn = |g: &GslcGridMeta| {
        let ts = g.compact_timestamp().unwrap_or_default();
        g.granule_id
            .clone()
            .unwrap_or_else(|| format!("NISAR_L2_PR_GSLC_{ts}"))
    };
    let (txt_n, tm, ts, epsg) = (
        format!("{stem}.txt"),
        m.track.unwrap_or(0),
        s.track.unwrap_or(0),
        o.epsg,
    );
    let txt = format!(
        "Reference Granule: {}\nSecondary Granule: {}\nReference Orbit Number: {tm}\n\
Secondary Orbit Number: {ts}\nBaseline: 0.000\nUTC time: {utc_s:.6}\nHeading: {hdg:.6}\n\
Spacecraft height: 747000.000\nEarth radius at nadir: 6371000.000\n\
Slant range near: 850000.000\nRadar wavelength: {lam:.7}\nEPSG: {epsg}\n\
Range looks: {ml_x}\nAzimuth looks: {ml_y}\nUnwrapping type: {unw_label}\n\
DEM source: {DEM_SOURCE_PLACEHOLDER}\n",
        gn(m),
        gn(s),
    );
    write_synced_file(&dir.join(&txt_n), txt.as_bytes())?;
    out.push(txt_n);

    let pass_dir = if desc { "DESCENDING" } else { "ASCENDING" };
    let rsc_n = format!("{stem}_unw_phase_clip.tif.rsc");
    let rsc = format!(
        "WIDTH                 {w}\n\
LENGTH                {h}\n\
X_FIRST               {:.6}\n\
Y_FIRST               {:.6}\n\
X_STEP                {:.6}\n\
Y_STEP                -{:.6}\n\
X_UNIT                meters\n\
Y_UNIT                meters\n\
EPSG                  {epsg}\n\
UTM_ZONE              {utm_zone}\n\
PLATFORM              NISAR\n\
SENSOR                NISAR\n\
ORBIT_DIRECTION       {pass_dir}\n\
CENTER_LINE_UTC       {utc_s:.6}\n\
WAVELENGTH            {lam:.7}\n\
DATE12                {date12}\n\
ALOOKS                {ml_y}\n\
RLOOKS                {ml_x}\n\
DEM_SOURCE            {DEM_SOURCE_PLACEHOLDER}\n",
        o.origin_x, o.origin_y, sc[0], sc[1],
    );
    write_synced_file(&dir.join(&rsc_n), rsc.as_bytes())?;
    out.push(rsc_n);

    let meta_n = format!("{stem}_nisar_mintpy_meta.json");
    let meta_json = serde_json::json!({
        "schema_version": NISAR_GSLC_SCHEMA_VERSION,
        "platform": "NISAR",
        "sensor": "NISAR",
        "pass_direction": pass_dir,
        "center_line_utc": utc_s,
        "lv_angle_convention": "hyp3_enu_elevation_radians",
        "wavelength_m": lam,
        "epsg": epsg,
        "utm_zone": utm_zone,
        "x_first": o.origin_x,
        "y_first": o.origin_y,
        "x_step": sc[0],
        "y_step": -sc[1],
        "width": w,
        "length": h,
        "date12": date12,
        "range_looks": ml_x,
        "azimuth_looks": ml_y,
        "dem_source": DEM_SOURCE_PLACEHOLDER,
    });
    let meta_bytes = serde_json::to_vec_pretty(&meta_json).map_err(|e| inv(e.to_string()))?;
    write_synced_file(&dir.join(&meta_n), &meta_bytes)?;
    out.push(meta_n);
    Ok(())
}

fn utm_zone_label(epsg: u32) -> Res<String> {
    match epsg {
        32_601..=32_660 => Ok(format!("{}N", epsg - 32_600)),
        32_701..=32_760 => Ok(format!("{}S", epsg - 32_700)),
        _ => Err(inv(format!("unsupported UTM EPSG {epsg}"))),
    }
}

/// Writes a MintPy-ready UTM pair directory (`*_clip.tif`, `{stem}_dem_clip.tif`,
/// `{stem}.txt`, `{stem}_unw_phase_clip.tif.rsc`, and `{stem}_nisar_mintpy_meta.json`).
///
/// NOTE: Unpatched upstream MintPy `prep_hyp3.py` hardcodes Sentinel-1 C-band wavelength
/// (`0.05546576 m`) and ignores `Radar wavelength` in `.txt`. Downstream NISAR L-band
/// MintPy loaders MUST consume the emitted `.rsc` sidecar or `_nisar_mintpy_meta.json`
/// (which carry the authoritative `WAVELENGTH = 0.2384035` m and `PLATFORM = NISAR`)
/// rather than unpatched `prep_hyp3.py`. When no external DEM is supplied, `{stem}_dem_clip.tif`
/// is emitted as a constant `0.0` m ellipsoid reference surface (`dem_source = "ellipsoid_zero_placeholder"`).
#[allow(clippy::too_many_arguments)]
pub fn write_nisar_mintpy_compat_pair(
    dir: &Path,
    stem: &str,
    m: &GslcGridMeta,
    s: &GslcGridMeta,
    o: GslcOverlapWindow,
    ml_x: usize,
    ml_y: usize,
    lam: f64,
    unw: &[f32],
    coh: &[f32],
    cc: &[u8],
    unw_label: &str,
) -> Result<Vec<String>, BurstL2Error> {
    let (w, h) = (o.width / ml_x, o.height / ml_y);
    let n = checked_pixels(w, h, "MintPy compat")?;
    if unw.len() != n || coh.len() != n || cc.len() != n {
        return Err(inv("MintPy len mismatch"));
    }
    let sc = [o.dx * ml_x as f64, o.dy_abs * ml_y as f64];
    let desc = norm_tag(&m.pass_direction, 0) == Some("DESCENDING");
    let (th, ph) = match m.look_vector_enu {
        Some([e, n_v, u]) if (e * e + n_v * n_v + u * u).sqrt() > 1e-6 => {
            let l = (e * e + n_v * n_v + u * u).sqrt();
            ((u / l).clamp(-1.0, 1.0).asin() as f32, n_v.atan2(e) as f32)
        }
        _ => {
            let inc = m.incidence_deg.unwrap_or(38.0).clamp(15.0, 65.0);
            let az = if desc { -12.0_f64 } else { 168.0 };
            ((90.0 - inc).to_radians() as f32, az.to_radians() as f32)
        }
    };
    let fill = |v| -> Vec<f32> {
        coh.iter()
            .map(|&c| if c.is_finite() { v } else { f32::NAN })
            .collect()
    };
    let (lt, lp) = (fill(th), fill(ph));
    let dem_zero = vec![0.0f32; n];
    let mut out = Vec::with_capacity(9);
    for (suf, d) in [
        ("unw_phase", unw),
        ("corr", coh),
        ("lv_theta", &lt[..]),
        ("lv_phi", &lp[..]),
        ("dem", &dem_zero[..]),
    ] {
        let nm = format!("{stem}_{suf}_clip.tif");
        wr_f32(&dir.join(&nm), [w, h], d, o, sc)?;
        out.push(nm);
    }
    let cc_n = format!("{stem}_conncomp_clip.tif");
    wr_u8(&dir.join(&cc_n), [w, h], cc, o, sc)?;
    out.push(cc_n);

    let (m_date, _, _, utc_s) = parse_iso8601_utc(&m.acq_time_utc)?;
    let s_date = s.compact_date()?;
    let date12 = format!("{m_date}-{s_date}");
    let utm_zone = utm_zone_label(o.epsg)?;
    let hdg = m.heading_deg.unwrap_or(if desc { -168.0 } else { -12.0 });
    let gn = |g: &GslcGridMeta| {
        let ts = g.compact_timestamp().unwrap_or_default();
        g.granule_id
            .clone()
            .unwrap_or_else(|| format!("NISAR_L2_PR_GSLC_{ts}"))
    };
    let (txt_n, tm, ts, epsg) = (
        format!("{stem}.txt"),
        m.track.unwrap_or(0),
        s.track.unwrap_or(0),
        o.epsg,
    );
    let txt = format!(
        "Reference Granule: {}\nSecondary Granule: {}\nReference Orbit Number: {tm}\n\
Secondary Orbit Number: {ts}\nBaseline: 0.000\nUTC time: {utc_s:.6}\nHeading: {hdg:.6}\n\
Spacecraft height: 747000.000\nEarth radius at nadir: 6371000.000\n\
Slant range near: 850000.000\nRadar wavelength: {lam:.7}\nEPSG: {epsg}\n\
Range looks: {ml_x}\nAzimuth looks: {ml_y}\nUnwrapping type: {unw_label}\n\
DEM source: {DEM_SOURCE_PLACEHOLDER}\n",
        gn(m),
        gn(s),
    );
    write_synced_file(&dir.join(&txt_n), txt.as_bytes())?;
    out.push(txt_n);

    let pass_dir = if desc { "DESCENDING" } else { "ASCENDING" };
    let rsc_n = format!("{stem}_unw_phase_clip.tif.rsc");
    let rsc = format!(
        "WIDTH                 {w}\n\
LENGTH                {h}\n\
X_FIRST               {:.6}\n\
Y_FIRST               {:.6}\n\
X_STEP                {:.6}\n\
Y_STEP                -{:.6}\n\
X_UNIT                meters\n\
Y_UNIT                meters\n\
EPSG                  {epsg}\n\
UTM_ZONE              {utm_zone}\n\
PLATFORM              NISAR\n\
SENSOR                NISAR\n\
ORBIT_DIRECTION       {pass_dir}\n\
CENTER_LINE_UTC       {utc_s:.6}\n\
WAVELENGTH            {lam:.7}\n\
DATE12                {date12}\n\
ALOOKS                {ml_y}\n\
RLOOKS                {ml_x}\n\
DEM_SOURCE            {DEM_SOURCE_PLACEHOLDER}\n",
        o.origin_x, o.origin_y, sc[0], sc[1],
    );
    write_synced_file(&dir.join(&rsc_n), rsc.as_bytes())?;
    out.push(rsc_n);

    let meta_n = format!("{stem}_nisar_mintpy_meta.json");
    let meta_json = serde_json::json!({
        "schema_version": NISAR_GSLC_SCHEMA_VERSION,
        "platform": "NISAR",
        "sensor": "NISAR",
        "pass_direction": pass_dir,
        "center_line_utc": utc_s,
        "lv_angle_convention": "hyp3_enu_elevation_radians",
        "wavelength_m": lam,
        "epsg": epsg,
        "utm_zone": utm_zone,
        "x_first": o.origin_x,
        "y_first": o.origin_y,
        "x_step": sc[0],
        "y_step": -sc[1],
        "width": w,
        "length": h,
        "date12": date12,
        "range_looks": ml_x,
        "azimuth_looks": ml_y,
        "dem_source": DEM_SOURCE_PLACEHOLDER,
    });
    let meta_bytes = serde_json::to_vec_pretty(&meta_json).map_err(|e| inv(e.to_string()))?;
    write_synced_file(&dir.join(&meta_n), &meta_bytes)?;
    out.push(meta_n);
    Ok(out)
}

fn mintpy_stem(m: &GslcGridMeta, s: &GslcGridMeta, dt: f64) -> Result<String, BurstL2Error> {
    let (mt, st) = (m.compact_timestamp()?, s.compact_timestamp()?);
    let f = norm_tag(&m.frequency, 1).unwrap_or("A");
    let p = norm_tag(&m.polarization, 2).unwrap_or("HH");
    let d = dt.abs().round().clamp(0.0, 999.0) as u32;
    Ok(format!("NISAR_{mt}_{st}_{f}_{p}P{d:03}"))
}

/// Strictly read-only preflight planning for a NISAR L2 GSLC SBAS stack.
pub fn preflight_nisar_gslc_sbas(req: &NisarGslcSbasRequest) -> Res<NisarGslcSbasPlan> {
    Ok(build_sbas_plan_impl(req, false)?.1)
}

/// Runs multi-pair NISAR L2 GSLC SBAS interferometry with deterministic resume-skip support.
pub fn run_nisar_gslc_sbas(
    req: &NisarGslcSbasRequest,
    progress: Option<&dyn Fn(StageProgress)>,
) -> Res<NisarGslcSbasReport> {
    run_nisar_gslc_sbas_cancellable(req, progress, None)
}

/// Verifies whether a completed SBAS pair directory and its `mintpy_ready/<pair_stem>`
/// export are intact (non-symlink regular files, exact marker match, exact byte lengths,
/// and exact SHA-256 digests on every recorded artifact and all 9 MintPy files).
pub fn verify_completed_sbas_pair(
    pair_dir: &Path,
    mintpy_ready_dir: &Path,
    pair_stem: &str,
    expected_marker: &str,
    export_mintpy_compat: bool,
) -> Option<NisarGslcQcReport> {
    if check_no_symlink_ancestors(pair_dir, "pair_dir").is_err() {
        return None;
    }
    let done_p = pair_dir.join(NISAR_GSLC_PAIR_DONE_FILENAME);
    if !is_regular_non_symlink_file(&done_p)
        || fs::read_to_string(&done_p).ok().as_deref() != Some(expected_marker)
    {
        return None;
    }
    let qc_path = pair_dir.join(NISAR_GSLC_QC_FILENAME);
    let qc = is_regular_non_symlink_file(&qc_path)
        .then(|| fs::read_to_string(&qc_path).ok())
        .flatten()
        .and_then(|v| serde_json::from_str::<NisarGslcQcReport>(&v).ok())?;
    let arts_ok = !qc.artifacts.is_empty()
        && qc
            .artifacts
            .iter()
            .all(|a| verify_artifact_entry(&pair_dir.join(&a.rel_path), a.bytes, &a.sha256));
    if !arts_ok {
        return None;
    }
    if export_mintpy_compat {
        let mp_dst = mintpy_ready_dir.join(pair_stem);
        if check_no_symlink_ancestors(&mp_dst, "mintpy_ready pair dir").is_err() {
            return None;
        }
        let dir_ok = fs::symlink_metadata(&mp_dst)
            .map(|md| !md.file_type().is_symlink() && md.file_type().is_dir())
            .unwrap_or(false);
        if !dir_ok {
            return None;
        }
        let req_mp_files = [
            format!("{pair_stem}_unw_phase_clip.tif"),
            format!("{pair_stem}_unw_phase_clip.tif.rsc"),
            format!("{pair_stem}_corr_clip.tif"),
            format!("{pair_stem}_conncomp_clip.tif"),
            format!("{pair_stem}_dem_clip.tif"),
            format!("{pair_stem}_lv_theta_clip.tif"),
            format!("{pair_stem}_lv_phi_clip.tif"),
            format!("{pair_stem}_nisar_mintpy_meta.json"),
            format!("{pair_stem}.txt"),
        ];
        let mp_ok = req_mp_files.iter().all(|f| {
            let rel = format!("mintpy_compat/{pair_stem}/{f}");
            qc.artifacts
                .iter()
                .find(|a| a.rel_path == rel)
                .is_some_and(|a| {
                    a.bytes > 0 && verify_artifact_entry(&mp_dst.join(f), a.bytes, &a.sha256)
                })
        });
        if !mp_ok {
            return None;
        }
    }
    Some(qc)
}

/// Atomically stages a completed MintPy pair directory into `dst_mp_dir` via a sibling
/// temporary directory and atomic rename (rejecting symlinks on ancestors and destination).
pub fn stage_mintpy_pair_atomic(src_mp_dir: &Path, dst_mp_dir: &Path) -> Res {
    check_no_symlink_ancestors(dst_mp_dir, "mintpy_ready pair dir")?;
    let mp_stage = StagingDir::create_sibling(dst_mp_dir, "nisar_mp")?;
    for e in fs::read_dir(src_mp_dir).map_err(ioe("read mp"))?.flatten() {
        let src = e.path();
        if is_regular_non_symlink_file(&src) {
            fs::copy(&src, mp_stage.path().join(e.file_name())).map_err(ioe("copy mp"))?;
        }
    }
    mp_stage.commit_to(dst_mp_dir, true)
}

/// Atomically writes `bytes` to `path` via sibling temp file + `sync_all` + `rename`.
pub fn write_atomic_file_synced(path: &Path, bytes: &[u8]) -> Res {
    check_no_symlink_ancestors(path, "atomic output file")?;
    write_atomic_file(path, bytes)
}

fn format_effective_sbas_mode_sig(
    streaming_mode: bool,
    tiled_unwrap: Option<&TiledUnwrapConfig>,
    unwrap: UnwrapConfig,
) -> Res<String> {
    let effective_streaming = streaming_mode || tiled_unwrap.is_some();
    if !effective_streaming {
        return Ok("stream=false|tiled=none".to_owned());
    }
    let mut tc = tiled_unwrap.cloned().unwrap_or_else(|| TiledUnwrapConfig {
        unwrap,
        ..Default::default()
    });
    tc.unwrap = unwrap;
    // `resume_skip_valid` and `ram_budget_mb` do not alter mathematical outputs.
    tc.resume_skip_valid = true;
    tc.ram_budget_mb = crate::tiled_unwrap::DEFAULT_RAM_BUDGET_MB;
    let cfg_json = serde_json::to_string(&tc)
        .map_err(|e| inv(format!("serialize tiled_unwrap config: {e}")))?;
    Ok(format!("stream=true|tiled={cfg_json}"))
}

/// Runs multi-pair NISAR L2 GSLC SBAS interferometry with cooperative cancellation.
pub fn run_nisar_gslc_sbas_cancellable(
    req: &NisarGslcSbasRequest,
    progress: Option<&dyn Fn(StageProgress)>,
    cancel: Option<&AtomicBool>,
) -> Res<NisarGslcSbasReport> {
    let t0 = Instant::now();
    check_cancelled(cancel)?;
    let input_paths: Vec<&Path> = req
        .epochs
        .iter()
        .flat_map(|ep| [ep.meta_json.as_path(), ep.complex_bin.as_path()])
        .collect();
    check_safe_output_dir(&req.output_dir, &input_paths, req.overwrite, true)?;
    let (epochs, plan) = build_sbas_plan_impl(req, true)?;
    check_cancelled(cancel)?;
    fs::create_dir_all(&req.output_dir).map_err(ioe("create SBAS dir"))?;
    let mp_root = req.output_dir.join("mintpy_ready");
    if req.export_mintpy_compat {
        check_no_symlink_ancestors(&mp_root, "mintpy_ready")?;
        if let Ok(md) = fs::symlink_metadata(&mp_root) {
            if md.file_type().is_symlink() || !md.file_type().is_dir() {
                return Err(inv("mintpy_ready must be a real non-symlink directory"));
            }
        }
        fs::create_dir_all(&mp_root).map_err(ioe("create mintpy_ready"))?;
    }
    let (mx, my, cw, mp_on) = (
        req.multilook_x,
        req.multilook_y,
        req.coherence_window,
        req.export_mintpy_compat,
    );
    let g = plan.global_overlap;
    let mode_sig =
        format_effective_sbas_mode_sig(req.streaming_mode, req.tiled_unwrap.as_ref(), req.unwrap)?;
    let base_cfg = format!(
        "{mx}x{my}|{cw:?}|{:?}|{:?}|{mp_on}|{mode_sig}|{}|{:016x}|{:016x}|{:016x}|{:016x}|{}x{}",
        req.goldstein,
        req.unwrap,
        g.epsg,
        g.origin_x.to_bits(),
        g.origin_y.to_bits(),
        g.dx.to_bits(),
        g.dy_abs.to_bits(),
        g.width,
        g.height
    );
    let (mut sums, mut done_n, mut res_n, mut warns) = (Vec::new(), 0usize, 0usize, Vec::new());
    let np = plan.pairs.len().max(1);
    for (i, p) in plan.pairs.iter().enumerate() {
        check_cancelled(cancel)?;
        let pdir = req.output_dir.join(&p.pair_stem);
        check_no_symlink_ancestors(&pdir, "pair_dir")?;
        let done_p = pdir.join(NISAR_GSLC_PAIR_DONE_FILENAME);
        let m_ep = &epochs[p.master_index];
        let s_ep = &epochs[p.secondary_index];
        let lam = resolve_wavelength(&m_ep.1, &s_ep.1)?;
        let pair_cfg = format!(
            "{base_cfg}|{:016x}|{}|{}|{}|{}",
            lam.to_bits(),
            m_ep.4,
            s_ep.4,
            m_ep.5,
            s_ep.5
        );
        let h16 = Sha256::digest(pair_cfg.as_bytes());
        let fp: String = h16[..16].iter().map(|b| format!("{b:02x}")).collect();
        let marker = format!("{}|{fp}", p.pair_stem);
        let can_resume = req.resume_skip_valid && !req.overwrite;
        let cached = if can_resume {
            verify_completed_sbas_pair(&pdir, &mp_root, &p.pair_stem, &marker, mp_on)
        } else {
            None
        };
        let (qc, was_res) = if let Some(qc) = cached {
            res_n += 1;
            (qc, true)
        } else {
            let preq = NisarGslcIfgRequest {
                master_meta_json: m_ep.0.meta_json.clone(),
                master_complex_bin: m_ep.0.complex_bin.clone(),
                secondary_meta_json: s_ep.0.meta_json.clone(),
                secondary_complex_bin: s_ep.0.complex_bin.clone(),
                output_dir: pdir.clone(),
                multilook_x: mx,
                multilook_y: my,
                coherence_window: cw,
                goldstein: req.goldstein,
                unwrap: req.unwrap,
                export_mintpy_compat: mp_on,
                overwrite: req.overwrite || req.resume_skip_valid,
                target_window: Some(g),
                streaming_mode: req.streaming_mode,
                tiled_unwrap: req.tiled_unwrap.clone(),
            };
            let res = run_nisar_gslc_pair_cancellable(&preq, None, cancel)?;
            check_cancelled(cancel)?;
            if let Some(ref mp) = res.mintpy_pair_dir {
                let dst = mp_root.join(&p.pair_stem);
                stage_mintpy_pair_atomic(mp, &dst)?;
            }
            write_atomic_file(&done_p, marker.as_bytes())?;
            done_n += 1;
            warns.extend(res.qc_report.warnings.clone());
            (res.qc_report, false)
        };
        let st = if was_res {
            "sbas_resume_skip"
        } else {
            "sbas_pair_done"
        };
        if let Some(cb) = progress {
            cb(StageProgress {
                stage: st.into(),
                fraction: (i + 1) as f64 / np as f64,
                message: format!("{}|{}|{}", p.pair_stem, i + 1, plan.pairs.len()),
            });
        }
        sums.push(NisarGslcSbasPairSummary {
            pair_stem: p.pair_stem.clone(),
            temporal_baseline_days: p.temporal_baseline_days,
            resumed: was_res,
            mean_coherence: qc.mean_coherence,
            unwrapped_valid_ratio: qc.unwrap_qc.unwrapped_valid_ratio,
            pair_dir: pdir.display().to_string(),
        });
    }
    let report = NisarGslcSbasReport {
        schema_version: NISAR_GSLC_SCHEMA_VERSION,
        output_dir: req.output_dir.display().to_string(),
        mintpy_ready_dir: mp_root.display().to_string(),
        epoch_count: plan.epoch_count,
        pair_count: plan.pair_count,
        completed_pairs: done_n,
        resumed_pairs: res_n,
        pairs: sums,
        warnings: warns,
        total_elapsed_ms: t0.elapsed().as_millis() as u64,
    };
    let jb = serde_json::to_vec_pretty(&report).map_err(|e| inv(e.to_string()))?;
    write_atomic_file(&req.output_dir.join(NISAR_GSLC_SBAS_QC_FILENAME), &jb)?;
    Ok(report)
}

/// `(input, meta, epoch_secs, yyyymmdd, bin_len_bytes, meta_sha256_hex)`
type SortedEpoch = (NisarGslcEpochInput, GslcGridMeta, i64, String, u64, String);

fn compute_global_overlap_window(
    epochs: &[SortedEpoch],
    ml_x: usize,
    ml_y: usize,
) -> Res<GslcOverlapWindow> {
    let ref_m = &epochs[0].1;
    let (ref_x, ref_y, dx, dy) = (ref_m.origin_x, ref_m.origin_y, ref_m.dx, -ref_m.dy);
    let mut gc0 = 0_i64;
    let mut gr0 = 0_i64;
    let mut gc1 = ref_m.width as i64;
    let mut gr1 = ref_m.height as i64;
    for ep in epochs.iter().skip(1) {
        let g = &ep.1;
        let sx = ((g.origin_x - ref_x) / dx).round() as i64;
        let sy = ((ref_y - g.origin_y) / dy).round() as i64;
        gc0 = gc0.max(sx);
        gr0 = gr0.max(sy);
        gc1 = gc1.min(sx.saturating_add(g.width as i64));
        gr1 = gr1.min(sy.saturating_add(g.height as i64));
    }
    if gc1 <= gc0 || gr1 <= gr0 {
        return Err(GslcValidationError::new(
            NisarGslcErrorCode::LowOverlap,
            "global multi-epoch intersection is empty",
        )
        .into());
    }
    let gw = (gc1 - gc0) as usize;
    let gh = (gr1 - gr0) as usize;
    let area = (gw as f64) * (gh as f64);
    let mut min_ratio = f64::INFINITY;
    for ep in epochs {
        let g = &ep.1;
        let r = area / ((g.width as f64) * (g.height as f64));
        min_ratio = min_ratio.min(r);
    }
    if min_ratio < NISAR_GSLC_MIN_OVERLAP_RATIO {
        return Err(GslcValidationError::new(
            NisarGslcErrorCode::LowOverlap,
            format!(
                "global multi-epoch overlap ratio {:.3} below {:.2} minimum",
                min_ratio, NISAR_GSLC_MIN_OVERLAP_RATIO
            ),
        )
        .into());
    }
    if gw / ml_x == 0 || gh / ml_y == 0 {
        return Err(inv(
            "multilooked global multi-epoch intersection has zero dimension",
        ));
    }
    Ok(GslcOverlapWindow {
        epsg: ref_m.epsg,
        origin_x: ref_x + gc0 as f64 * dx,
        origin_y: ref_y - gr0 as f64 * dy,
        dx,
        dy_abs: dy,
        width: gw,
        height: gh,
        master_col_offset: 0,
        master_row_offset: 0,
        secondary_col_offset: 0,
        secondary_row_offset: 0,
        overlap_ratio: min_ratio,
    })
}

const TRANSIENT_META_PATH_KEYS: &[&str] = &[
    "complex_bin_path",
    "meta_json_path",
    "output_dir",
    "scratch_dir",
    "staging_dir",
];

fn canonicalize_json_value(
    v: &serde_json::Value,
    strip_top_level_paths: bool,
) -> serde_json::Value {
    match v {
        serde_json::Value::Object(map) => {
            let mut sorted: std::collections::BTreeMap<String, serde_json::Value> =
                std::collections::BTreeMap::new();
            for (k, val) in map {
                if strip_top_level_paths && TRANSIENT_META_PATH_KEYS.contains(&k.as_str()) {
                    continue;
                }
                sorted.insert(k.clone(), canonicalize_json_value(val, false));
            }
            let mut out = serde_json::Map::with_capacity(sorted.len());
            for (k, val) in sorted {
                out.insert(k, val);
            }
            serde_json::Value::Object(out)
        }
        serde_json::Value::Array(arr) => serde_json::Value::Array(
            arr.iter()
                .map(|item| canonicalize_json_value(item, false))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn canonical_epoch_meta_sha256(raw_meta: &str) -> Res<String> {
    let val: serde_json::Value =
        serde_json::from_str(raw_meta).map_err(|e| inv(format!("parse GSLC meta: {e}")))?;
    let canon = canonicalize_json_value(&val, true);
    let bytes = serde_json::to_vec(&canon)
        .map_err(|e| inv(format!("serialize canonical GSLC meta: {e}")))?;
    let digest = Sha256::digest(&bytes);
    Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
}

fn build_sbas_plan_impl(
    req: &NisarGslcSbasRequest,
    hash_bins: bool,
) -> Res<(Vec<SortedEpoch>, NisarGslcSbasPlan)> {
    let dt_max = req.max_temporal_baseline_days;
    let ok = req.epochs.len() >= 2
        && req.multilook_x > 0
        && req.multilook_y > 0
        && dt_max.is_finite()
        && dt_max > 0.0
        && req.k_nearest > 0;
    if !ok {
        return Err(inv("invalid SBAS parameters"));
    }
    validate_coherence_window(req.coherence_window)?;
    req.goldstein.validate()?;
    req.unwrap.validate()?;
    let use_stream = req.streaming_mode || req.tiled_unwrap.is_some();
    if let Some(ref tc) = req.tiled_unwrap {
        tc.validate()?;
    }
    let mut loaded = Vec::with_capacity(req.epochs.len());
    for ep in &req.epochs {
        let raw_meta =
            read_bounded_regular_file_string(&ep.meta_json, "GSLC meta JSON", MAX_GSLC_JSON_BYTES)?;
        let m: GslcGridMeta =
            serde_json::from_str(&raw_meta).map_err(|e| inv(format!("parse GSLC meta: {e}")))?;
        let exp_bytes: u64 = if use_stream {
            if m.width == 0 || m.height == 0 {
                return Err(inv("SBAS epoch dimensions must be non-zero"));
            }
            (m.width as u64)
                .checked_mul(m.height as u64)
                .and_then(|n| n.checked_mul(8))
                .ok_or_else(|| BurstL2Error::ArithmeticOverflow("SBAS epoch bytes".into()))?
        } else {
            checked_pixels(m.width, m.height, "SBAS epoch")?
                .checked_mul(8)
                .ok_or_else(|| BurstL2Error::ArithmeticOverflow("SBAS epoch bytes".into()))?
                as u64
        };
        let bin_len = validate_complex_bin_file(&ep.complex_bin, exp_bytes, "epoch complex_bin")?;
        let epoch_fp = if hash_bins {
            let bin_art = compute_file_artifact(&ep.complex_bin, "complex_bin")?;
            if bin_art.bytes != bin_len {
                return Err(inv(format!(
                    "epoch complex_bin '{}' size changed during hashing (expected {bin_len}, got {})",
                    ep.complex_bin.display(),
                    bin_art.bytes
                )));
            }
            let meta_sha = canonical_epoch_meta_sha256(&raw_meta)?;
            format!("{meta_sha}:{}", bin_art.sha256)
        } else {
            String::new()
        };
        let (date, _, secs, _) = parse_iso8601_utc(&m.acq_time_utc)?;
        loaded.push((ep.clone(), m, secs, date, bin_len, epoch_fp));
    }
    loaded.sort_by_key(|e| e.2);
    for ep in loaded.iter().skip(1) {
        validate_gslc_grid_pair_impl(&loaded[0].1, &ep.1, !use_stream)?;
    }
    let global_overlap = compute_global_overlap_window(&loaded, req.multilook_x, req.multilook_y)?;
    let mut pairs = Vec::new();
    let mut seen_stems = HashSet::new();
    for i in 0..loaded.len() {
        let mut conn = 0usize;
        for j in (i + 1)..loaded.len() {
            let dt = (loaded[j].2 - loaded[i].2) as f64 / 86_400.0;
            if conn < req.k_nearest && dt > 0.0 && dt <= dt_max {
                validate_gslc_grid_pair_impl(&loaded[i].1, &loaded[j].1, !use_stream)?;
                let pair_stem = mintpy_stem(&loaded[i].1, &loaded[j].1, dt)?;
                if !seen_stems.insert(pair_stem.clone()) {
                    return Err(inv(format!(
                        "duplicate SBAS pair_stem '{pair_stem}' (colliding acquisition timestamps)"
                    )));
                }
                pairs.push(NisarGslcSbasPairPlan {
                    pair_stem,
                    master_date: loaded[i].3.clone(),
                    secondary_date: loaded[j].3.clone(),
                    temporal_baseline_days: dt,
                    master_index: i,
                    secondary_index: j,
                });
                conn += 1;
            }
        }
    }
    if pairs.is_empty() {
        return Err(inv("no SBAS pairs formed"));
    }
    let (epoch_count, pair_count, epsg) = (loaded.len(), pairs.len(), loaded[0].1.epsg);
    Ok((
        loaded,
        NisarGslcSbasPlan {
            ok: true,
            epoch_count,
            pair_count,
            epsg,
            global_overlap,
            pairs,
        },
    ))
}

struct IfgProd {
    w: usize,
    h: usize,
    ml_c: Vec<Complex32>,
    wph: Vec<f32>,
    coh: Vec<f32>,
    amp_db: Vec<f32>,
    valid_ratio: f64,
    mean_coh: f64,
}

type Ov = GslcOverlapWindow;
fn compute_ifg(
    m: &GslcExtractedLayer,
    s: &GslcExtractedLayer,
    ov: Ov,
    req: &NisarGslcIfgRequest,
    cancel: Option<&AtomicBool>,
) -> Res<IfgProd> {
    let (mx, my, cw) = (req.multilook_x, req.multilook_y, req.coherence_window);
    validate_coherence_window(cw)?;
    let (ow, oh) = (ov.width / mx, ov.height / my);
    let tot = checked_pixels(ow, oh, "GSLC multilook")?;
    let (st, mut valid) = (ow + 1, 0usize);
    let mut ml_c = vec![Complex32::default(); tot];
    let (mut wph, mut amp_db) = (vec![f32::NAN; tot], vec![f32::NAN; tot]);
    let mut sat = vec![[0.0f64; 4]; (oh + 1) * st];
    for mr in 0..oh {
        if mr % 64 == 0 {
            check_cancelled(cancel)?;
        }
        let mut row = [0.0f64; 4];
        for mc in 0..ow {
            let (mut acc, mut n) = ([0.0f64; 4], 0usize);
            for dr in 0..my {
                let mrw = (ov.master_row_offset + mr * my + dr) * m.meta.width;
                let srw = (ov.secondary_row_offset + mr * my + dr) * s.meta.width;
                for dc in 0..mx {
                    let z1 = m.complex_data[mrw + ov.master_col_offset + mc * mx + dc];
                    let z2 = s.complex_data[srw + ov.secondary_col_offset + mc * mx + dc];
                    let (r1, i1, r2, i2) = (z1.re as f64, z1.im as f64, z2.re as f64, z2.im as f64);
                    let (p1, p2) = (r1 * r1 + i1 * i1, r2 * r2 + i2 * i2);
                    if p1.is_finite() && p2.is_finite() && p1 > 0.0 && p2 > 0.0 {
                        acc = [
                            acc[0] + r1 * r2 + i1 * i2,
                            acc[1] + i1 * r2 - r1 * i2,
                            acc[2] + p1,
                            acc[3] + p2,
                        ];
                        n += 1;
                    }
                }
            }
            if n > 0 {
                let idx = mr * ow + mc;
                let den = (acc[2] * acc[3]).sqrt();
                if den.is_finite() && den > 0.0 && acc[0].is_finite() && acc[1].is_finite() {
                    // Always accumulate raw look-count-weighted sums (including denominator power
                    // even when the complex look sum cancels to zero).
                    row = [0, 1, 2, 3].map(|j| row[j] + acc[j]);
                    if acc[0] * acc[0] + acc[1] * acc[1] > 0.0 {
                        // Normalize in f64 before casting to Complex32 so Goldstein FFTs
                        // never underflow/overflow on extreme DN scales.
                        ml_c[idx] = Complex32::new((acc[0] / den) as f32, (acc[1] / den) as f32);
                        wph[idx] = acc[1].atan2(acc[0]) as f32;
                        amp_db[idx] = (10.0 * (0.5 * (acc[2] + acc[3]) / n as f64).log10()) as f32;
                        valid += 1;
                    }
                }
            }
            let up = sat[mr * st + mc + 1];
            sat[(mr + 1) * st + mc + 1] = [0, 1, 2, 3].map(|j| up[j] + row[j]);
        }
    }
    let (hx, hy) = (cw[0] / 2, cw[1] / 2);
    let (mut coh, mut csum, mut cn) = (vec![f32::NAN; tot], 0.0f64, 0usize);
    for r in 0..oh {
        if r % 64 == 0 {
            check_cancelled(cancel)?;
        }
        let (r0, r1) = (r.saturating_sub(hy), (r + hy + 1).min(oh));
        for c in 0..ow {
            let i = r * ow + c;
            if !wph[i].is_finite() {
                continue;
            }
            let (c0, c1) = (c.saturating_sub(hx), (c + hx + 1).min(ow));
            let s = [0, 1, 2, 3].map(|j| {
                sat[r1 * st + c1][j] - sat[r0 * st + c1][j] - sat[r1 * st + c0][j]
                    + sat[r0 * st + c0][j]
            });
            let den = (s[2] * s[3]).sqrt();
            if den > 1e-30 && den.is_finite() {
                let g = (s[0].hypot(s[1]) / den).clamp(0.0, 1.0);
                coh[i] = g as f32;
                csum += g;
                cn += 1;
            }
        }
    }
    let mean_coh = if cn > 0 { csum / cn as f64 } else { 0.0 };
    Ok(IfgProd {
        w: ow,
        h: oh,
        ml_c,
        wph,
        coh,
        amp_db,
        valid_ratio: valid as f64 / tot.max(1) as f64,
        mean_coh,
    })
}

fn wrap_lon_180(lon_deg: f64) -> f64 {
    let mut l = (lon_deg + 180.0).rem_euclid(360.0) - 180.0;
    if l == -180.0 && lon_deg > 0.0 {
        l = 180.0;
    }
    l
}

/// Computes continuous WGS84 `[west, south, east, north]` bounds for a UTM rectangle,
/// unwrapping across the antimeridian relative to the zone central meridian and sampling
/// the `E = 500,000 m` central-meridian arch whenever the frame straddles it.
pub(crate) fn compute_utm_wgs84_bbox(
    epsg: u32,
    x0: f64,
    x1: f64,
    y_top: f64,
    y_bot: f64,
) -> Res<[f64; 4]> {
    let zone = match epsg {
        32_601..=32_660 => (epsg - 32_600) as i32,
        32_701..=32_760 => (epsg - 32_700) as i32,
        _ => return Err(inv(format!("unsupported UTM EPSG {epsg}"))),
    };
    let lon0_deg = ((zone - 1) * 6 - 177) as f64;
    let mut pts = Vec::with_capacity(6);
    for e in [x0, x1] {
        for n in [y_top, y_bot] {
            pts.push((e, n));
        }
    }
    if (x0.min(x1)..=x0.max(x1)).contains(&500_000.0) {
        pts.push((500_000.0, y_top));
        pts.push((500_000.0, y_bot));
    }
    let (mut west_u, mut south, mut east_u, mut north) = (
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    );
    for (e, n) in pts {
        let (lat, lon) = utm_to_wgs84(epsg, e, n)?;
        let lon_u = lon0_deg + wrap_lon_180(lon - lon0_deg);
        west_u = west_u.min(lon_u);
        east_u = east_u.max(lon_u);
        south = south.min(lat);
        north = north.max(lat);
    }
    if east_u <= -180.0 {
        west_u += 360.0;
        east_u += 360.0;
    } else if west_u >= 180.0 {
        west_u -= 360.0;
        east_u -= 360.0;
    } else if west_u < -180.0 && east_u > -180.0 {
        west_u += 360.0;
        east_u += 360.0;
    }
    Ok([west_u, south, east_u, north])
}

/// Inverse Transverse Mercator from WGS84 UTM (`32601..=32660` / `32701..=32760`) to `(lat, lon)` deg.
pub(crate) fn utm_to_wgs84(epsg: u32, e_m: f64, n_m: f64) -> Res<(f64, f64)> {
    if !e_m.is_finite() || !n_m.is_finite() {
        return Err(inv("non-finite UTM coordinates"));
    }
    let (zone, south) = match epsg {
        32_601..=32_660 => ((epsg - 32_600) as i32, false),
        32_701..=32_760 => ((epsg - 32_700) as i32, true),
        _ => return Err(inv(format!("unsupported UTM EPSG {epsg}"))),
    };
    let (a, e2, e1): (f64, f64, f64) = (
        6_378_137.0,
        6.694_379_990_141_316e-3,
        1.679_220_386_383_704_7e-3,
    );
    let (ep2, x, y) = (
        e2 / (1.0 - e2),
        e_m - 500_000.0,
        if south { n_m - 1e7 } else { n_m },
    );
    let m0 = a * (1.0 - e2 / 4.0 - 3.0 * e2 * e2 / 64.0 - 5.0 * e2.powi(3) / 256.0);
    let mu = (y / 0.9996) / m0;
    let phi1 = mu
        + (1.5 * e1 - 27.0 * e1.powi(3) / 32.0) * (2.0 * mu).sin()
        + (21.0 * e1 * e1 / 16.0 - 55.0 * e1.powi(4) / 32.0) * (4.0 * mu).sin()
        + (151.0 * e1.powi(3) / 96.0) * (6.0 * mu).sin()
        + (1097.0 * e1.powi(4) / 512.0) * (8.0 * mu).sin();
    let (sp, cp) = phi1.sin_cos();
    let (tp, n1) = (sp / cp, a / (1.0 - e2 * sp * sp).sqrt());
    let (t1, c1, d) = (tp * tp, ep2 * cp * cp, x / (n1 * 0.9996));
    let r1 = a * (1.0 - e2) / (1.0 - e2 * sp * sp).powf(1.5);
    let l4 = (5.0 + 3.0 * t1 + 10.0 * c1 - 4.0 * c1 * c1 - 9.0 * ep2) * d.powi(4) / 24.0;
    let k6 = 61.0 + 90.0 * t1 + 298.0 * c1 + 45.0 * t1 * t1 - 252.0 * ep2 - 3.0 * c1 * c1;
    let k5 = 5.0 - 2.0 * c1 + 28.0 * t1 - 3.0 * c1 * c1 + 8.0 * ep2 + 24.0 * t1 * t1;
    let lat = phi1 - (n1 * tp / r1) * (d * d / 2.0 - l4 + k6 * d.powi(6) / 720.0);
    let lon0 = (((zone - 1) * 6 - 177) as f64).to_radians();
    let lon = lon0 + (d - (1.0 + 2.0 * t1 + c1) * d.powi(3) / 6.0 + k5 * d.powi(5) / 120.0) / cp;
    let lat_deg = lat.to_degrees();
    let lon_deg = wrap_lon_180(lon.to_degrees());
    if !lat_deg.is_finite() || !lon_deg.is_finite() {
        return Err(inv("UTM-to-WGS84 projection diverged"));
    }
    Ok((lat_deg, lon_deg))
}

/// Forward 6th-order Transverse Mercator from WGS84 `(lat, lon)` deg to UTM `(easting, northing)` m.
pub(crate) fn wgs84_to_utm(epsg: u32, lat_deg: f64, lon_deg: f64) -> Res<(f64, f64)> {
    if !lat_deg.is_finite() || !lon_deg.is_finite() || !(-85.0..=85.0).contains(&lat_deg) {
        return Err(inv("invalid WGS84 coordinates for UTM projection"));
    }
    let (zone, south) = match epsg {
        32_601..=32_660 => ((epsg - 32_600) as i32, false),
        32_701..=32_760 => ((epsg - 32_700) as i32, true),
        _ => return Err(inv(format!("unsupported UTM EPSG {epsg}"))),
    };
    let (a, e2, k0) = (6_378_137.0_f64, 6.694_379_990_141_316e-3_f64, 0.9996_f64);
    let ep2 = e2 / (1.0 - e2);
    let lon0_deg = ((zone - 1) * 6 - 177) as f64;
    let dlon = wrap_lon_180(lon_deg - lon0_deg).to_radians();
    let phi = lat_deg.to_radians();
    let (sp, cp) = phi.sin_cos();
    let tp = sp / cp;
    let t = tp * tp;
    let c = ep2 * cp * cp;
    let aa = cp * dlon;
    let n = a / (1.0 - e2 * sp * sp).sqrt();
    let m = a
        * ((1.0 - e2 / 4.0 - 3.0 * e2 * e2 / 64.0 - 5.0 * e2.powi(3) / 256.0) * phi
            - (3.0 * e2 / 8.0 + 3.0 * e2 * e2 / 32.0 + 45.0 * e2.powi(3) / 1024.0)
                * (2.0 * phi).sin()
            + (15.0 * e2 * e2 / 256.0 + 45.0 * e2.powi(3) / 1024.0) * (4.0 * phi).sin()
            - (35.0 * e2.powi(3) / 3072.0) * (6.0 * phi).sin());
    let e_m = 500_000.0
        + k0 * n
            * (aa
                + (1.0 - t + c) * aa.powi(3) / 6.0
                + (5.0 - 18.0 * t + t * t + 72.0 * c - 58.0 * ep2) * aa.powi(5) / 120.0);
    let mut n_m = k0
        * (m + n
            * tp
            * (aa * aa / 2.0
                + (5.0 - t + 9.0 * c + 4.0 * c * c) * aa.powi(4) / 24.0
                + (61.0 - 58.0 * t + t * t + 600.0 * c - 330.0 * ep2) * aa.powi(6) / 720.0));
    if south {
        n_m += 10_000_000.0;
    }
    if !e_m.is_finite() || !n_m.is_finite() {
        return Err(inv("WGS84-to-UTM projection diverged"));
    }
    Ok((e_m, n_m))
}

fn bilinear_scalar(
    buf: &[f32],
    w: usize,
    r0: usize,
    r1: usize,
    c0: usize,
    c1: usize,
    wt: [f64; 4],
) -> f32 {
    let vals = [
        buf[r0 * w + c0],
        buf[r0 * w + c1],
        buf[r1 * w + c0],
        buf[r1 * w + c1],
    ];
    let (mut sum, mut wsum) = (0.0f64, 0.0f64);
    for (v, k) in vals.into_iter().zip(wt) {
        if v.is_finite() && k > 0.0 {
            sum += v as f64 * k;
            wsum += k;
        }
    }
    if wsum > 0.0 {
        (sum / wsum) as f32
    } else {
        f32::NAN
    }
}

fn bilinear_wrapped_phase(
    buf: &[f32],
    w: usize,
    r0: usize,
    r1: usize,
    c0: usize,
    c1: usize,
    wt: [f64; 4],
) -> f32 {
    let vals = [
        buf[r0 * w + c0],
        buf[r0 * w + c1],
        buf[r1 * w + c0],
        buf[r1 * w + c1],
    ];
    let (mut sc, mut ss, mut wsum) = (0.0f64, 0.0f64, 0.0f64);
    for (v, k) in vals.into_iter().zip(wt) {
        if v.is_finite() && k > 0.0 {
            let (sv, cv) = (v as f64).sin_cos();
            sc += cv * k;
            ss += sv * k;
            wsum += k;
        }
    }
    if wsum > 0.0 && (sc * sc + ss * ss) > 0.0 {
        ss.atan2(sc) as f32
    } else {
        f32::NAN
    }
}

/// Resamples North-up UTM rasters onto an axis-aligned WGS84 `EPSG:4326` grid via
/// forward `wgs84_to_utm` projection so WebMercator preview overlays are free of
/// UTM meridian-convergence skew and transparent outside the UTM footprint.
#[allow(clippy::too_many_arguments)]
fn resample_utm_to_geocoded(
    epsg: u32,
    origin_x: f64,
    origin_y: f64,
    sc: [f64; 2],
    w: usize,
    h: usize,
    bbox: [f64; 4],
    los: &[f32],
    unw: &[f32],
    wph: &[f32],
    coh: &[f32],
    valid_ratio: f64,
    cancel: Option<&AtomicBool>,
) -> Res<GeocodedProduct> {
    let [west, south, east, north] = bbox;
    let n = w * h;
    let mut g_los = vec![f32::NAN; n];
    let mut g_unw = vec![f32::NAN; n];
    let mut g_wph = vec![f32::NAN; n];
    let mut g_coh = vec![f32::NAN; n];
    let dlon = (east - west) / w.max(1) as f64;
    let dlat = (north - south) / h.max(1) as f64;
    let max_c = (w.saturating_sub(1)) as f64;
    let max_r = (h.saturating_sub(1)) as f64;
    for r in 0..h {
        if r % 64 == 0 {
            check_cancelled(cancel)?;
        }
        let lat = north - (r as f64 + 0.5) * dlat;
        for c in 0..w {
            let lon = west + (c as f64 + 0.5) * dlon;
            let (e, n_m) = wgs84_to_utm(epsg, lat, lon)?;
            let fc = (e - origin_x) / sc[0] - 0.5;
            let fr = (origin_y - n_m) / sc[1] - 0.5;
            if fc < 0.0 || fr < 0.0 || fc > max_c || fr > max_r {
                continue;
            }
            let c0 = (fc.floor() as usize).min(w - 1);
            let r0 = (fr.floor() as usize).min(h - 1);
            let c1 = (c0 + 1).min(w - 1);
            let r1 = (r0 + 1).min(h - 1);
            let tx = (fc - c0 as f64).clamp(0.0, 1.0);
            let ty = (fr - r0 as f64).clamp(0.0, 1.0);
            let wt = [
                (1.0 - tx) * (1.0 - ty),
                tx * (1.0 - ty),
                (1.0 - tx) * ty,
                tx * ty,
            ];
            let idx = r * w + c;
            g_los[idx] = bilinear_scalar(los, w, r0, r1, c0, c1, wt);
            g_unw[idx] = bilinear_scalar(unw, w, r0, r1, c0, c1, wt);
            g_coh[idx] = bilinear_scalar(coh, w, r0, r1, c0, c1, wt);
            g_wph[idx] = bilinear_wrapped_phase(wph, w, r0, r1, c0, c1, wt);
        }
    }
    Ok(GeocodedProduct {
        width: w,
        height: h,
        west_deg: west,
        south_deg: south,
        east_deg: east,
        north_deg: north,
        resolution_deg: dlon.abs().max(1e-6),
        los_displacement_mm: g_los,
        unwrapped_phase: g_unw,
        wrapped_phase: g_wph,
        coherence: g_coh,
        conn_comp: None,
        dem_hae_m: None,
        lv_theta_rad: None,
        lv_phi_rad: None,
        valid_pixel_ratio: valid_ratio,
        dem_fallback_ratio: 0.0,
    })
}

fn days_in_month(yr: i64, mo: i64) -> i64 {
    let leap = (yr % 4 == 0 && yr % 100 != 0) || (yr % 400 == 0);
    match mo {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if leap {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let yr = y + i64::from(m <= 2);
    (yr, m as i64, d as i64)
}

fn parse_uint_exact(s: &str, len: usize) -> Option<i64> {
    if s.len() != len || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<i64>().ok()
}

/// Strictly parses an ISO-8601 UTC/offset timestamp (`YYYY-MM-DDTHH:MM:SS[.frac](Z|±HH:MM)`).
/// Returns `(YYYYMMDD, YYYYMMDDTHHMMSS, epoch_seconds, utc_seconds_of_day)`.
fn parse_iso8601_utc(raw: &str) -> Res<(String, String, i64, f64)> {
    let err = || inv(format!("invalid ISO-8601 timestamp '{raw}'"));
    let s = raw.trim();
    if s.len() < 19 || !s.is_ascii() {
        return Err(err());
    }
    let sep = s.as_bytes()[10];
    if sep != b'T' && sep != b' ' {
        return Err(err());
    }
    let date_part = &s[..10];
    let rest = &s[11..];
    if date_part.as_bytes()[4] != b'-' || date_part.as_bytes()[7] != b'-' {
        return Err(err());
    }
    let yr = parse_uint_exact(&date_part[0..4], 4).ok_or_else(err)?;
    let mo = parse_uint_exact(&date_part[5..7], 2).ok_or_else(err)?;
    let dy = parse_uint_exact(&date_part[8..10], 2).ok_or_else(err)?;
    if !(1900..=2999).contains(&yr) || !(1..=12).contains(&mo) {
        return Err(err());
    }
    let dim = days_in_month(yr, mo);
    if dy < 1 || dy > dim {
        return Err(err());
    }
    if rest.len() < 8 || rest.as_bytes()[2] != b':' || rest.as_bytes()[5] != b':' {
        return Err(err());
    }
    let h = parse_uint_exact(&rest[0..2], 2).ok_or_else(err)?;
    let m = parse_uint_exact(&rest[3..5], 2).ok_or_else(err)?;
    let sec = parse_uint_exact(&rest[6..8], 2).ok_or_else(err)?;
    if h >= 24 || m >= 60 || sec > 60 {
        return Err(err());
    }
    let mut tail = &rest[8..];
    let frac = if let Some(after_dot) = tail.strip_prefix('.') {
        let n_digits = after_dot.bytes().take_while(|b| b.is_ascii_digit()).count();
        if n_digits == 0 {
            return Err(err());
        }
        let frac_str = format!("0.{}", &after_dot[..n_digits]);
        tail = &after_dot[n_digits..];
        frac_str.parse::<f64>().map_err(|_| err())?
    } else {
        0.0
    };
    let offset_secs: i64 = if tail.is_empty() || tail == "Z" || tail == "z" {
        0
    } else if (tail.starts_with('+') || tail.starts_with('-'))
        && tail.len() == 6
        && tail.as_bytes()[3] == b':'
    {
        let sign = if tail.starts_with('+') { 1 } else { -1 };
        let oh = parse_uint_exact(&tail[1..3], 2).ok_or_else(err)?;
        let om = parse_uint_exact(&tail[4..6], 2).ok_or_else(err)?;
        if oh >= 24 || om >= 60 {
            return Err(err());
        }
        sign * (oh * 3600 + om * 60)
    } else {
        return Err(err());
    };
    let y = yr - i64::from(mo <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let (yoe, m_adj) = (
        (y - era * 400) as u64,
        if mo > 2 { mo - 3 } else { mo + 9 } as u64,
    );
    let doy = (153 * m_adj + 2) / 5 + (dy - 1) as u64;
    let days = era * 146_097 + ((yoe * 365 + yoe / 4 - yoe / 100 + doy) as i64) - 719_468;
    let sec_civil = sec.min(59);
    let epoch_secs = days * 86_400 + h * 3600 + m * 60 + sec_civil - offset_secs;
    let utc_days = epoch_secs.div_euclid(86_400);
    let utc_sod = epoch_secs.rem_euclid(86_400);
    let (uy, umo, udy) = civil_from_days(utc_days);
    let uh = utc_sod / 3600;
    let um = (utc_sod % 3600) / 60;
    let us = utc_sod % 60;
    let d8 = format!("{uy:04}{umo:02}{udy:02}");
    let ts = format!("{d8}T{uh:02}{um:02}{us:02}");
    let utc_s = (utc_sod as f64) + frac + if sec == 60 { 1.0 } else { 0.0 };
    Ok((d8, ts, epoch_secs, utc_s))
}

#[cfg(test)]
pub(crate) struct IfgParityRef {
    pub wph: Vec<f32>,
    pub coh: Vec<f32>,
    pub amp_db: Vec<f32>,
    pub ml_c: Vec<Complex32>,
    pub valid_ratio: f64,
    pub mean_coh: f64,
}

#[cfg(test)]
pub(crate) fn compute_ifg_reference_for_parity(
    m_meta: &GslcGridMeta,
    m_data: &[Complex32],
    s_meta: &GslcGridMeta,
    s_data: &[Complex32],
    ml_x: usize,
    ml_y: usize,
    cw: [usize; 2],
) -> Res<IfgParityRef> {
    let ov = compute_overlap_window(m_meta, s_meta)?;
    let ml = GslcExtractedLayer {
        meta: m_meta.clone(),
        complex_data: m_data.to_vec(),
    };
    let sl = GslcExtractedLayer {
        meta: s_meta.clone(),
        complex_data: s_data.to_vec(),
    };
    let req = NisarGslcIfgRequest {
        master_meta_json: PathBuf::new(),
        master_complex_bin: PathBuf::new(),
        secondary_meta_json: PathBuf::new(),
        secondary_complex_bin: PathBuf::new(),
        output_dir: PathBuf::new(),
        multilook_x: ml_x,
        multilook_y: ml_y,
        coherence_window: cw,
        goldstein: GoldsteinConfig::default(),
        unwrap: UnwrapConfig::default(),
        export_mintpy_compat: false,
        overwrite: true,
        target_window: None,
        streaming_mode: false,
        tiled_unwrap: None,
    };
    let p = compute_ifg(&ml, &sl, ov, &req, None)?;
    Ok(IfgParityRef {
        wph: p.wph,
        coh: p.coh,
        amp_db: p.amp_db,
        ml_c: p.ml_c,
        valid_ratio: p.valid_ratio,
        mean_coh: p.mean_coh,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::unwrap::phase_to_los_mm;
    use std::f64::consts::PI;
    use std::time::{SystemTime, UNIX_EPOCH};

    type MutCase = (&'static str, NisarGslcErrorCode, fn(&mut GslcGridMeta));
    fn c32(p: f64) -> Complex32 {
        Complex32::new(p.cos() as f32, p.sin() as f32)
    }
    fn tmp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "eostage_nisar_{tag}_{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&d).unwrap();
        d
    }
    fn meta(w: usize, h: usize, t: &str) -> GslcGridMeta {
        serde_json::from_str(&format!(
            r#"{{"epsg":32645,"origin_x":500000,"origin_y":3400000,"dx":20,"dy":-20,"width":{w},"height":{h},"pass_direction":"ASCENDING","track":128,"frame":42,"frequency":"A","polarization":"HH","acq_time_utc":"{t}","incidence_deg":38,"heading_deg":-12}}"#
        )).unwrap()
    }
    fn stage(dir: &Path, nm: &str, m: &GslcGridMeta, data: &[Complex32]) -> NisarGslcEpochInput {
        let (meta_json, complex_bin) = (
            dir.join(format!("{nm}.json")),
            dir.join(format!("{nm}.bin")),
        );
        fs::write(&meta_json, serde_json::to_vec(m).unwrap()).unwrap();
        let mut raw = Vec::with_capacity(data.len() * 8);
        for z in data {
            raw.extend_from_slice(&z.re.to_le_bytes());
            raw.extend_from_slice(&z.im.to_le_bytes());
        }
        fs::write(&complex_bin, raw).unwrap();
        NisarGslcEpochInput {
            meta_json,
            complex_bin,
        }
    }
    type Ep = NisarGslcEpochInput;
    fn req_for(m: &Ep, s: &Ep, out: PathBuf) -> NisarGslcIfgRequest {
        let j = serde_json::json!({
            "master_meta_json": m.meta_json, "master_complex_bin": m.complex_bin,
            "secondary_meta_json": s.meta_json, "secondary_complex_bin": s.complex_bin,
            "output_dir": out, "multilook_x": 1, "multilook_y": 1, "overwrite": true
        });
        let mut req: NisarGslcIfgRequest = serde_json::from_value(j).unwrap();
        req.goldstein.enabled = false;
        req.unwrap.coherence_threshold = 0.25;
        req.unwrap.min_component_pixels = 32;
        req
    }
    fn read_f32(p: &Path, n: usize) -> Vec<f32> {
        let b = fs::read(p).unwrap();
        let mut out = Vec::with_capacity(n);
        for &c in b[b.len() - n * 4..].as_chunks::<4>().0 {
            out.push(f32::from_le_bytes(c));
        }
        out
    }

    #[test]
    fn synthetic_complex_ramp_phase_recovery_under_0_05_rad() {
        let tmp = tmp_dir("ramp");
        let (w, h, amp, mut st) = (128usize, 128usize, 10.0f64, 0x5eed_cafe_1234_5678u64);
        let sig = amp * 10.0_f64.powf(-30.0 / 20.0) / 2.0_f64.sqrt();
        let mut n2 = || {
            let mut u = || {
                st = st
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                ((st >> 11) as f64 / ((1u64 << 53) as f64)).clamp(1e-12, 1.0 - 1e-12)
            };
            let (r, t) = ((-2.0 * u().ln()).sqrt(), 2.0 * PI * u());
            (r * t.cos(), r * t.sin())
        };
        let (mut s1, mut s2, mut phi_t) = (Vec::new(), Vec::new(), Vec::new());
        for r in 0..h {
            for c in 0..w {
                let p0 = 0.37 * r as f64 - 0.21 * c as f64;
                let pt = 0.08 * r as f64 + 0.06 * c as f64;
                let ((a, b), (x, y), p2) = (n2(), n2(), p0 - pt);
                phi_t.push(pt);
                let (r1, i1) = (amp * p0.cos() + sig * a, amp * p0.sin() + sig * b);
                let (r2, i2) = (amp * p2.cos() + sig * x, amp * p2.sin() + sig * y);
                s1.push(Complex32::new(r1 as f32, i1 as f32));
                s2.push(Complex32::new(r2 as f32, i2 as f32));
            }
        }
        let m = stage(&tmp, "m", &meta(w, h, "2026-01-12T01:23:45Z"), &s1);
        let s = stage(&tmp, "s", &meta(w, h, "2026-01-24T01:23:45Z"), &s2);
        let mut req = req_for(&m, &s, tmp.join("out"));
        req.goldstein.enabled = true;
        (req.goldstein.patch_size, req.goldstein.overlap) = (32, 16);
        let res = run_nisar_gslc_pair(&req, None).unwrap();
        let out = &res.output_dir;
        assert!(res.qc_report.unwrap_qc.unwrapped_valid_ratio > 0.99 && res.qc_json_path.is_file());
        assert!(out.join("los_displacement_map_3857.png").is_file());
        let mp_dir = res.mintpy_pair_dir.as_ref().unwrap();
        assert!(mp_dir.is_dir());
        let stem = res.qc_report.mintpy_pair_stem.as_ref().unwrap();
        // Verify [P0-1] MintPy L-band .rsc sidecar, JSON metadata, and {stem}_dem_clip.tif.
        let rsc_text =
            fs::read_to_string(mp_dir.join(format!("{stem}_unw_phase_clip.tif.rsc"))).unwrap();
        assert!(rsc_text.contains("WAVELENGTH            0.2384035"));
        assert!(rsc_text.contains("PLATFORM              NISAR"));
        assert!(rsc_text.contains("UTM_ZONE              45N"));
        let dem_vals = read_f32(&mp_dir.join(format!("{stem}_dem_clip.tif")), w * h);
        assert!(dem_vals.iter().all(|&v| v == 0.0));
        let meta_val: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(mp_dir.join(format!("{stem}_nisar_mintpy_meta.json"))).unwrap(),
        )
        .unwrap();
        assert_eq!(meta_val["platform"], "NISAR");
        assert_eq!(meta_val["dem_source"], DEM_SOURCE_PLACEHOLDER);

        let unw = read_f32(&out.join("unwrapped_phase_utm.tif"), w * h);
        let los = read_f32(&out.join("los_displacement_mm_utm.tif"), w * h);
        let valid: Vec<usize> = (0..w * h).filter(|&i| unw[i].is_finite()).collect();
        let off = valid.iter().map(|&i| unw[i] as f64 - phi_t[i]).sum::<f64>() / valid.len() as f64;
        let (mut se, mut lse) = (0.0, 0.0);
        for &i in &valid {
            let ep = phi_t[i] + off;
            se += (unw[i] as f64 - ep).powi(2);
            lse += (los[i] as f64 - phase_to_los_mm(ep, NISAR_L_BAND_DEFAULT_WAVELENGTH_M)).powi(2);
        }
        let (nv, k0, k1) = (valid.len() as f64, w + 1, (h - 2) * w + w - 2);
        assert!((se / nv).sqrt() < 0.05 && (lse / nv).sqrt() < 0.95);
        assert!(unw[k1] > unw[k0] + 10.0 && los[k1] < los[k0] - 150.0);
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn grid_consistency_rejects_all_mismatch_modes() {
        use NisarGslcErrorCode as E;
        let tmp = tmp_dir("mismatch");
        let base = meta(64, 64, "2026-01-12T00:00:00Z");
        let dummy = vec![Complex32::new(1.0, 0.0); 64 * 64];
        let m = stage(&tmp, "m", &base, &dummy);
        let muts: [MutCase; 6] = [
            ("crs", E::CrsMismatch, |g| g.epsg = 32_646),
            ("spacing", E::SpacingMismatch, |g| g.dx = 20.0001),
            ("origin", E::OriginMisaligned, |g| g.origin_x = 500_003.0),
            ("low_ov", E::LowOverlap, |g| g.origin_x = 501_100.0),
            ("pol", E::PolUnsupported, |g| g.polarization = "HV".into()),
            ("pass", E::PassOrFreqMismatch, |g| g.frequency = "B".into()),
        ];
        for (lbl, code, f) in muts {
            let mut sm = meta(64, 64, "2026-01-24T00:00:00Z");
            f(&mut sm);
            assert_eq!(validate_gslc_grid_pair(&base, &sm).unwrap_err().code, code);
            let out = tmp.join(format!("out_{lbl}"));
            let s = stage(&tmp, &format!("s_{lbl}"), &sm, &dummy);
            let mut req = req_for(&m, &s, out.clone());
            req.overwrite = false;
            let err = run_nisar_gslc_pair(&req, None).unwrap_err().to_string();
            assert!(err.contains(code.as_str()) && !out.exists());
        }
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn partial_overlap_integer_shift_aligns_exactly() {
        let tmp = tmp_dir("shift");
        let (w, h, sc, sr) = (100usize, 100usize, 10usize, 15usize);
        let mm = meta(w, h, "2026-01-12T00:00:00Z");
        let mut sm = meta(w, h, "2026-01-24T00:00:00Z");
        sm.origin_x = mm.origin_x + sc as f64 * mm.dx;
        sm.origin_y = mm.origin_y - sr as f64 * mm.dy.abs();
        let ov = validate_gslc_grid_pair(&mm, &sm).unwrap();
        assert_eq!((ov.width, ov.height), (w - sc, h - sr));
        assert_eq!((ov.master_col_offset, ov.master_row_offset), (sc, sr));
        let (mut s1, mut s2) = (
            vec![Complex32::default(); w * h],
            vec![Complex32::default(); w * h],
        );
        for r in 0..h {
            for c in 0..w {
                let (me, mn) = (c as f64 * 20.0, r as f64 * 20.0);
                let (se, sn) = ((c + sc) as f64 * 20.0, (r + sr) as f64 * 20.0);
                s1[r * w + c] = c32(0.002 * me - 0.0015 * mn);
                s2[r * w + c] = c32(0.002 * se - 0.0015 * sn - (0.003 * se + 0.0025 * sn));
            }
        }
        let (m, s) = (stage(&tmp, "m", &mm, &s1), stage(&tmp, "s", &sm, &s2));
        let mut req = req_for(&m, &s, tmp.join("out"));
        (req.coherence_window, req.export_mintpy_compat) = ([3, 3], false);
        let res = run_nisar_gslc_pair(&req, None).unwrap();
        let q = &res.qc_report;
        assert!(q.output_shape == [ov.height, ov.width] && q.mean_coherence > 0.99);
        let p_unw = res.output_dir.join("unwrapped_phase_utm.tif");
        let unw = read_f32(&p_unw, ov.width * ov.height);
        let [rr, rc] = q.unwrap_qc.reference_pixel;
        let phi = |r: usize, c: usize| {
            0.003 * ((c + sc) as f64 * 20.0) + 0.0025 * ((r + sr) as f64 * 20.0)
        };
        let (rtrue, mut max_err) = (phi(rr, rc), 0.0f64);
        for r in 0..ov.height {
            for c in 0..ov.width {
                max_err = max_err.max((unw[r * ov.width + c] as f64 - (phi(r, c) - rtrue)).abs());
            }
        }
        assert!(max_err < 1e-3, "max_err={max_err}");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn sbas_multi_pair_orchestration_and_resume_skip() {
        let tmp = tmp_dir("sbas");
        let (w, h) = (48usize, 48usize);
        let dates = [
            "2026-01-12T01:00:00Z",
            "2026-01-24T01:00:00Z",
            "2026-02-05T01:00:00Z",
        ];
        let mut epochs = Vec::new();
        for (i, d) in dates.iter().enumerate() {
            let mut data = Vec::with_capacity(w * h);
            for r in 0..h {
                for c in 0..w {
                    data.push(c32(-0.03 * i as f64 * (r + c) as f64));
                }
            }
            epochs.push(stage(&tmp, &format!("ep_{i}"), &meta(w, h, d), &data));
        }
        let out = tmp.join("sbas");
        let j = serde_json::json!({
            "epochs": epochs, "output_dir": out, "max_temporal_baseline_days": 36.0, "k_nearest": 2,
            "coherence_window": [3, 3], "overwrite": false, "resume_skip_valid": true
        });
        let mut req: NisarGslcSbasRequest = serde_json::from_value(j).unwrap();
        req.goldstein.enabled = false;
        req.unwrap.coherence_threshold = 0.25;
        req.unwrap.min_component_pixels = 16;
        let r1 = run_nisar_gslc_sbas(&req, None).unwrap();
        assert_eq!((r1.epoch_count, r1.pair_count), (3, 3));
        assert_eq!((r1.completed_pairs, r1.resumed_pairs), (3, 0));
        assert!(out.join(NISAR_GSLC_SBAS_QC_FILENAME).is_file());
        // With overwrite=false and resume_skip_valid=true, all 3 pairs resume cleanly.
        let r2 = run_nisar_gslc_sbas(&req, None).unwrap();
        assert_eq!(
            (r2.pair_count, r2.completed_pairs, r2.resumed_pairs),
            (3, 0, 3)
        );
        assert!(r2.pairs.iter().all(|p| p.resumed));
        // With overwrite=true, resume cache MUST be bypassed (recompute all 3 pairs).
        req.overwrite = true;
        let r3 = run_nisar_gslc_sbas(&req, None).unwrap();
        assert_eq!(
            (r3.pair_count, r3.completed_pairs, r3.resumed_pairs),
            (3, 3, 0)
        );
        assert!(r3.pairs.iter().all(|p| !p.resumed));
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn sbas_shifted_epochs_enforce_global_congruent_mintpy_grid() {
        let tmp = tmp_dir("sbas_global_grid");
        let (w, h) = (64usize, 64usize);
        let dates = [
            "2026-01-12T01:00:00Z",
            "2026-01-24T01:00:00Z",
            "2026-02-05T01:00:00Z",
        ];
        // Epoch 0: (500000, 3400000); Epoch 1: identical; Epoch 2: shifted (+4 cols, +6 rows).
        let shifts = [(0usize, 0usize), (0, 0), (4, 6)];
        let mut epochs = Vec::new();
        for (i, (d, (sc, sr))) in dates.iter().zip(shifts).enumerate() {
            let mut m = meta(w, h, d);
            m.origin_x += sc as f64 * m.dx;
            m.origin_y -= sr as f64 * (-m.dy);
            let mut data = Vec::with_capacity(w * h);
            for r in 0..h {
                for c in 0..w {
                    let (gx, gy) = (c + sc, r + sr);
                    data.push(c32(-0.02 * i as f64 * (gx + gy) as f64));
                }
            }
            epochs.push(stage(&tmp, &format!("ep_{i}"), &m, &data));
        }
        let out = tmp.join("sbas");
        let j = serde_json::json!({
            "epochs": epochs, "output_dir": out, "max_temporal_baseline_days": 36.0, "k_nearest": 2,
            "multilook_x": 2, "multilook_y": 2, "coherence_window": [3, 3], "overwrite": true
        });
        let mut req: NisarGslcSbasRequest = serde_json::from_value(j).unwrap();
        req.goldstein.enabled = false;
        req.unwrap.coherence_threshold = 0.25;
        req.unwrap.min_component_pixels = 16;
        let plan = preflight_nisar_gslc_sbas(&req).unwrap();
        assert_eq!(
            (plan.global_overlap.width, plan.global_overlap.height),
            (60, 58)
        );
        assert_eq!(plan.global_overlap.origin_x, 500_080.0);
        assert_eq!(plan.global_overlap.origin_y, 3_399_880.0);
        let rep = run_nisar_gslc_sbas(&req, None).unwrap();
        assert_eq!(rep.pair_count, 3);
        let mp_root = out.join("mintpy_ready");
        // Verify ALL pairs in mintpy_ready/ share identical width, length, X_FIRST, Y_FIRST, WAVELENGTH.
        for p in &rep.pairs {
            let meta_path = mp_root
                .join(&p.pair_stem)
                .join(format!("{}_nisar_mintpy_meta.json", p.pair_stem));
            let v: serde_json::Value =
                serde_json::from_str(&fs::read_to_string(&meta_path).unwrap()).unwrap();
            assert_eq!(v["width"], 30);
            assert_eq!(v["length"], 29);
            assert_eq!(v["x_first"], 500_080.0);
            assert_eq!(v["y_first"], 3_399_880.0);
            assert_eq!(v["wavelength_m"], NISAR_L_BAND_DEFAULT_WAVELENGTH_M);
            assert!(mp_root
                .join(&p.pair_stem)
                .join(format!("{}_dem_clip.tif", p.pair_stem))
                .is_file());
        }
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn utm_wgs84_round_trip_north_south_and_antimeridian_under_1mm() {
        let cases = [
            // Northern hemisphere (Zone 45N, Himalaya)
            (32_645u32, 540_000.0_f64, 3_120_000.0_f64),
            // Southern hemisphere (Zone 19S, Atacama)
            (32_719u32, 480_000.0_f64, 7_450_000.0_f64),
            // Zone 1N across antimeridian (west of -180 deg, wraps into +179.x E)
            (32_601u32, 150_000.0_f64, 2_000_000.0_f64),
        ];
        for (epsg, e0, n0) in cases {
            let (lat, lon) = utm_to_wgs84(epsg, e0, n0).unwrap();
            assert!((-180.0..=180.0).contains(&lon), "lon={lon} not wrapped");
            if epsg == 32_601 {
                assert!(
                    lon > 175.0,
                    "expected antimeridian wrap to > 175E, got {lon}"
                );
            }
            let (e1, n1) = wgs84_to_utm(epsg, lat, lon).unwrap();
            let err_m = (e1 - e0).hypot(n1 - n0);
            assert!(
                err_m < 1e-3,
                "EPSG:{epsg} round-trip error {err_m:.6} m exceeds 1 mm"
            );
        }
    }

    #[test]
    fn rejects_south_up_dy_and_extreme_origin_shift_without_panic() {
        let mut m = meta(64, 64, "2026-01-12T00:00:00Z");
        let mut s = meta(64, 64, "2026-01-24T00:00:00Z");
        // South-up (dy > 0) rejected in both public APIs.
        m.dy = 20.0;
        s.dy = 20.0;
        assert_eq!(
            validate_gslc_grid_pair(&m, &s).unwrap_err().code,
            NisarGslcErrorCode::SpacingMismatch
        );
        assert_eq!(
            compute_overlap_window(&m, &s).unwrap_err().code,
            NisarGslcErrorCode::SpacingMismatch
        );
        // Extreme origin shift (1e20) fails closed as LowOverlap without ULP/i64 panic.
        m.dy = -20.0;
        s.dy = -20.0;
        s.origin_x = 1e20;
        assert_eq!(
            validate_gslc_grid_pair(&m, &s).unwrap_err().code,
            NisarGslcErrorCode::LowOverlap
        );
        assert_eq!(
            compute_overlap_window(&m, &s).unwrap_err().code,
            NisarGslcErrorCode::LowOverlap
        );
    }

    #[test]
    fn rejects_oversized_bin_preread_invalid_calendar_and_wavelength_mismatch() {
        let tmp = tmp_dir("guards");
        let mm = meta(16, 16, "2026-01-12T00:00:00Z");
        let mut sm = meta(16, 16, "2026-01-24T00:00:00Z");
        // Secondary wavelength mismatch rejected with PassOrFreqMismatch.
        sm.wavelength_m = 0.055_465_76;
        assert_eq!(
            validate_gslc_grid_pair(&mm, &sm).unwrap_err().code,
            NisarGslcErrorCode::PassOrFreqMismatch
        );
        // Invalid calendar date (Feb 31) rejected cleanly.
        assert!(parse_iso8601_utc("2026-02-31T00:00:00Z").is_err());
        assert!(parse_iso8601_utc("2026-01-12T25:00:00Z").is_err());
        // Valid timezone offset + fractional seconds parsed accurately.
        let (d8, ts, ep_s, sod) = parse_iso8601_utc("2026-01-12T02:30:15.5+02:00").unwrap();
        assert_eq!((d8.as_str(), ts.as_str()), ("20260112", "20260112T003015"));
        assert!((sod - 1815.5).abs() < 1e-9);
        assert_eq!(ep_s, parse_iso8601_utc("2026-01-12T00:30:15Z").unwrap().2);
        // Oversized complex_bin rejected pre-read by metadata size check.
        let m_json = tmp.join("m.json");
        let m_bin = tmp.join("m.bin");
        fs::write(&m_json, serde_json::to_vec(&mm).unwrap()).unwrap();
        fs::write(&m_bin, vec![0u8; 16 * 16 * 8 + 1024]).unwrap();
        let err = GslcExtractedLayer::load_from_files(&m_json, &m_bin)
            .unwrap_err()
            .to_string();
        assert!(err.contains("does not match expected"));
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn antimeridian_and_central_meridian_wgs84_bbox_and_resampling() {
        // (a) Antimeridian-straddling EPSG:32601 2D frame (Aleutians): continuous unwrapped bbox
        // with narrow ~1.2 deg span and high valid coverage after resampling (not inverted/blank).
        let bbox =
            compute_utm_wgs84_bbox(32_601, 260_000.0, 340_000.0, 5_840_000.0, 5_760_000.0).unwrap();
        assert!(bbox[2] > bbox[0], "west={} east={}", bbox[0], bbox[2]);
        assert!(
            bbox[2] - bbox[0] < 5.0,
            "expected narrow antimeridian span, got {}",
            bbox[2] - bbox[0]
        );
        assert!(bbox[0] > 179.0 && bbox[2] > 180.0);
        let (w, h) = (40usize, 40usize);
        let n = w * h;
        let los = vec![12.5f32; n];
        let unw = vec![0.33f32; n];
        let wph = vec![0.33f32; n];
        let coh = vec![0.92f32; n];
        let geo = resample_utm_to_geocoded(
            32_601,
            260_000.0,
            5_840_000.0,
            [2000.0, 2000.0],
            h,
            w,
            bbox,
            &los,
            &unw,
            &wph,
            &coh,
            1.0,
            None,
        )
        .unwrap();
        let valid = geo
            .los_displacement_mm
            .iter()
            .filter(|v| v.is_finite())
            .count();
        let cov = valid as f64 / n as f64;
        assert!(
            cov > 0.70,
            "antimeridian resampling coverage too low: {cov:.3} ({valid}/{n})"
        );

        // (b) Central-meridian-straddling EPSG:32632 240 km frame includes (500_000, y_top) arch.
        let cm_bbox =
            compute_utm_wgs84_bbox(32_632, 380_000.0, 620_000.0, 5_000_000.0, 4_800_000.0).unwrap();
        let arch_lat = utm_to_wgs84(32_632, 500_000.0, 5_000_000.0).unwrap().0;
        let corner_lat = utm_to_wgs84(32_632, 380_000.0, 5_000_000.0).unwrap().0;
        assert!(arch_lat > corner_lat + 0.005);
        assert!((cm_bbox[3] - arch_lat).abs() < 1e-12);
    }

    #[test]
    fn rejects_non_ascii_timestamp_and_asymmetric_invalid_wavelength() {
        // Non-ASCII UTF-8 spanning byte index 18..20 must fail closed without panicking.
        assert!(parse_iso8601_utc("2026-01-12T01:02:0\u{00e9}").is_err());

        // Asymmetric invalid non-zero wavelength_m rejected even when counterpart is 0.0.
        for bad in [-0.238, f64::NAN, f64::INFINITY, 2.5] {
            let mut m = meta(16, 16, "2026-01-12T00:00:00Z");
            let mut s = meta(16, 16, "2026-01-24T00:00:00Z");
            m.wavelength_m = bad;
            s.wavelength_m = 0.0;
            assert_eq!(
                validate_gslc_grid_pair(&m, &s).unwrap_err().code,
                NisarGslcErrorCode::PassOrFreqMismatch
            );
            m.wavelength_m = 0.0;
            s.wavelength_m = bad;
            assert_eq!(
                validate_gslc_grid_pair(&m, &s).unwrap_err().code,
                NisarGslcErrorCode::PassOrFreqMismatch
            );
        }
    }

    fn make_two_epoch_sbas(tag: &str) -> (PathBuf, Vec<NisarGslcEpochInput>, NisarGslcSbasRequest) {
        let tmp = tmp_dir(tag);
        let (w, h) = (32usize, 32usize);
        let dates = ["2026-01-12T01:00:00Z", "2026-01-24T01:00:00Z"];
        let mut epochs = Vec::new();
        for (i, d) in dates.iter().enumerate() {
            let mut data = Vec::with_capacity(w * h);
            for r in 0..h {
                for c in 0..w {
                    data.push(c32(-0.03 * i as f64 * (r + c) as f64));
                }
            }
            epochs.push(stage(&tmp, &format!("ep_{i}"), &meta(w, h, d), &data));
        }
        let out = tmp.join("sbas");
        let j = serde_json::json!({
            "epochs": epochs, "output_dir": out, "max_temporal_baseline_days": 36.0, "k_nearest": 2,
            "coherence_window": [3, 3], "export_mintpy_compat": true, "overwrite": false, "resume_skip_valid": true
        });
        let mut req: NisarGslcSbasRequest = serde_json::from_value(j).unwrap();
        req.goldstein.enabled = false;
        req.unwrap.coherence_threshold = 0.25;
        req.unwrap.min_component_pixels = 16;
        (tmp, epochs, req)
    }

    #[test]
    fn sbas_resume_invalidates_when_complex_bin_content_changes_same_size() {
        let (tmp, epochs, req) = make_two_epoch_sbas("sbas_bin_sha");
        let r1 = run_nisar_gslc_sbas(&req, None).unwrap();
        assert_eq!((r1.completed_pairs, r1.resumed_pairs), (1, 0));
        let r2 = run_nisar_gslc_sbas(&req, None).unwrap();
        assert_eq!((r2.completed_pairs, r2.resumed_pairs), (0, 1));

        // Replace secondary complex_f32.bin with same byte length and unchanged meta.json.
        let (w, h) = (32usize, 32usize);
        let mut alt = Vec::with_capacity(w * h * 8);
        for r in 0..h {
            for c in 0..w {
                let v = c32(-0.06 * (r + c) as f64 + 0.5);
                alt.extend_from_slice(&v.re.to_le_bytes());
                alt.extend_from_slice(&v.im.to_le_bytes());
            }
        }
        fs::write(&epochs[1].complex_bin, &alt).unwrap();
        let r3 = run_nisar_gslc_sbas(&req, None).unwrap();
        assert_eq!((r3.completed_pairs, r3.resumed_pairs), (1, 0));
        assert!(!r3.pairs[0].resumed);
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn sbas_resume_recomputes_when_recorded_artifact_is_tampered_or_truncated() {
        let (tmp, _epochs, req) = make_two_epoch_sbas("sbas_art_sha");
        let r1 = run_nisar_gslc_sbas(&req, None).unwrap();
        assert_eq!((r1.completed_pairs, r1.resumed_pairs), (1, 0));
        let stem = &r1.pairs[0].pair_stem;
        let unw_path = req.output_dir.join(stem).join("unwrapped_phase_utm.tif");
        let orig_bytes = fs::read(&unw_path).unwrap();

        // (a) Same-length byte tamper invalidates SHA-256 check and triggers recompute.
        let mut tampered = orig_bytes.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 0xFF;
        fs::write(&unw_path, &tampered).unwrap();
        let r2 = run_nisar_gslc_sbas(&req, None).unwrap();
        assert_eq!((r2.completed_pairs, r2.resumed_pairs), (1, 0));
        assert_eq!(fs::read(&unw_path).unwrap(), orig_bytes);

        // (b) Truncated artifact invalidates byte-length check and triggers recompute.
        let coh_path = req.output_dir.join(stem).join("coherence_utm.tif");
        let orig_coh = fs::read(&coh_path).unwrap();
        fs::write(&coh_path, &orig_coh[..16]).unwrap();
        let r3 = run_nisar_gslc_sbas(&req, None).unwrap();
        assert_eq!((r3.completed_pairs, r3.resumed_pairs), (1, 0));
        assert_eq!(fs::read(&coh_path).unwrap(), orig_coh);
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn sbas_resume_recomputes_when_mintpy_ready_file_is_deleted() {
        let (tmp, _epochs, req) = make_two_epoch_sbas("sbas_mp_del");
        let r1 = run_nisar_gslc_sbas(&req, None).unwrap();
        assert_eq!((r1.completed_pairs, r1.resumed_pairs), (1, 0));
        let stem = &r1.pairs[0].pair_stem;
        let mp_pair = req.output_dir.join("mintpy_ready").join(stem);

        for suf in ["corr_clip.tif", "conncomp_clip.tif"] {
            let target = mp_pair.join(format!("{stem}_{suf}"));
            assert!(target.is_file());
            fs::remove_file(&target).unwrap();
            let rr = run_nisar_gslc_sbas(&req, None).unwrap();
            assert_eq!((rr.completed_pairs, rr.resumed_pairs), (1, 0));
            assert!(target.is_file() && fs::metadata(&target).unwrap().len() > 0);
        }

        // Verify P0-2 & P1-1 authoritative metadata fields in `.rsc` and `*_nisar_mintpy_meta.json`.
        let rsc_text =
            fs::read_to_string(mp_pair.join(format!("{stem}_unw_phase_clip.tif.rsc"))).unwrap();
        assert!(rsc_text.contains("ORBIT_DIRECTION"));
        assert!(rsc_text.contains("CENTER_LINE_UTC"));
        let meta_val: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(mp_pair.join(format!("{stem}_nisar_mintpy_meta.json"))).unwrap(),
        )
        .unwrap();
        assert_eq!(
            meta_val["lv_angle_convention"],
            "hyp3_enu_elevation_radians"
        );
        assert!(meta_val["pass_direction"].is_string());
        assert!(meta_val["center_line_utc"].is_f64());

        // Verify P2-2 in-loop cancellation aborts cleanly inside Goldstein & resample loops.
        let cancel = AtomicBool::new(true);
        let gold_err = apply_goldstein_filter_cancellable(
            32,
            32,
            &vec![Complex32::new(1.0, 0.0); 32 * 32],
            &vec![0.9f32; 32 * 32],
            &vec![true; 32 * 32],
            &GoldsteinConfig::default(),
            Some(&cancel),
        )
        .err()
        .expect("goldstein must cancel");
        assert!(gold_err.to_string().contains("NISAR_GSLC_CANCELLED"));

        let res_err = resample_utm_to_geocoded(
            32_645,
            500_000.0,
            3_400_000.0,
            [20.0, 20.0],
            4,
            4,
            [87.0, 30.0, 87.1, 30.1],
            &[0.0; 16],
            &[0.0; 16],
            &[0.0; 16],
            &[0.9; 16],
            1.0,
            Some(&cancel),
        )
        .err()
        .expect("resample must cancel");
        assert!(res_err.to_string().contains("NISAR_GSLC_CANCELLED"));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn sbas_resume_fingerprint_ignores_transient_scratch_paths() {
        let tmp = tmp_dir("sbas_resume_scratch");
        let (w, h) = (64usize, 64usize);
        let dates = [
            "2026-01-12T01:00:00Z",
            "2026-01-24T01:00:00Z",
            "2026-02-05T01:00:00Z",
        ];
        let stage_with_scratch = |scratch_tag: &str| -> Vec<NisarGslcEpochInput> {
            fs::create_dir_all(tmp.join(scratch_tag)).unwrap();
            let mut out = Vec::new();
            for (i, d) in dates.iter().enumerate() {
                let mut data = Vec::with_capacity(w * h);
                for r in 0..h {
                    for c in 0..w {
                        data.push(c32(-0.03 * i as f64 * (r + c) as f64));
                    }
                }
                let ep = stage(
                    &tmp,
                    &format!("{scratch_tag}/epoch_{i:03}"),
                    &meta(w, h, d),
                    &data,
                );
                // Inject transient extractor paths pointing at this specific scratch dir.
                let mut mv: serde_json::Value =
                    serde_json::from_str(&fs::read_to_string(&ep.meta_json).unwrap()).unwrap();
                mv["complex_bin_path"] = serde_json::json!(ep.complex_bin.to_string_lossy());
                mv["meta_json_path"] = serde_json::json!(ep.meta_json.to_string_lossy());
                fs::write(&ep.meta_json, serde_json::to_string_pretty(&mv).unwrap()).unwrap();
                out.push(ep);
            }
            out
        };

        let epochs_run1 = stage_with_scratch("scratch_run_1");
        let epochs_run2 = stage_with_scratch("scratch_run_2");

        // Verify canonical_epoch_meta_sha256 is identical across distinct scratch dirs
        // even though raw meta.json bytes differ due to complex_bin_path / meta_json_path.
        let raw1 = fs::read_to_string(&epochs_run1[0].meta_json).unwrap();
        let raw2 = fs::read_to_string(&epochs_run2[0].meta_json).unwrap();
        assert_ne!(raw1, raw2);
        assert_eq!(
            canonical_epoch_meta_sha256(&raw1).unwrap(),
            canonical_epoch_meta_sha256(&raw2).unwrap()
        );

        // Run 1 populates SBAS outputs from scratch_run_1.
        let out = tmp.join("sbas");
        let mut req1: NisarGslcSbasRequest = serde_json::from_value(serde_json::json!({
            "epochs": epochs_run1,
            "output_dir": out,
            "max_temporal_baseline_days": 36.0,
            "k_nearest": 2,
            "coherence_window": [3, 3],
            "overwrite": false,
            "resume_skip_valid": true
        }))
        .unwrap();
        req1.goldstein.enabled = false;
        req1.unwrap.coherence_threshold = 0.25;
        req1.unwrap.min_component_pixels = 16;
        let r1 = run_nisar_gslc_sbas(&req1, None).unwrap();
        assert_eq!((r1.completed_pairs, r1.resumed_pairs), (3, 0));

        // Run 2 points at scratch_run_2 (different transient paths, same scientific inputs).
        // All 3 pairs MUST resume cleanly without recomputation.
        let mut req2 = req1.clone();
        req2.epochs = epochs_run2;
        let r2 = run_nisar_gslc_sbas(&req2, None).unwrap();
        assert_eq!((r2.completed_pairs, r2.resumed_pairs), (0, 3));
        assert!(r2.pairs.iter().all(|p| p.resumed));

        // Changing a scientific metadata field MUST still invalidate the fingerprint.
        let mut mv_changed: serde_json::Value = serde_json::from_str(&raw2).unwrap();
        mv_changed["wavelength_m"] = serde_json::json!(0.0937);
        assert_ne!(
            canonical_epoch_meta_sha256(&raw1).unwrap(),
            canonical_epoch_meta_sha256(&mv_changed.to_string()).unwrap()
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn streaming_mode_end_to_end_matches_mintpy_contract_and_v2_qc_schema() {
        let tmp = tmp_dir("stream_e2e");
        let (w, h) = (128usize, 128usize);
        let mut s1 = Vec::with_capacity(w * h);
        let mut s2 = Vec::with_capacity(w * h);
        let mut phi_t = Vec::with_capacity(w * h);
        for r in 0..h {
            for c in 0..w {
                let p0 = 0.25 * (r as f64) - 0.17 * (c as f64);
                let pt = 0.09 * (r as f64) + 0.07 * (c as f64);
                phi_t.push(pt);
                s1.push(c32(p0));
                s2.push(c32(p0 - pt));
            }
        }
        let m = stage(&tmp, "m", &meta(w, h, "2026-01-12T01:23:45Z"), &s1);
        let s = stage(&tmp, "s", &meta(w, h, "2026-01-24T01:23:45Z"), &s2);
        let mut req = req_for(&m, &s, tmp.join("out_stream"));
        req.goldstein.enabled = true;
        req.goldstein.patch_size = 32;
        req.goldstein.overlap = 16;
        req.streaming_mode = true;
        let mut tc = TiledUnwrapConfig::for_small_grid_test(64, 16);
        tc.unwrap = req.unwrap;
        req.tiled_unwrap = Some(tc);

        let res = run_nisar_gslc_pair(&req, None).unwrap();
        let qc = &res.qc_report;
        assert_eq!(qc.schema_version, NISAR_GSLC_STREAM_SCHEMA_VERSION);
        assert!(qc.streaming_mode);
        assert_eq!(qc.tile_grid, Some([2, 2]));
        assert_eq!(qc.tile_size, Some(64));
        assert_eq!(qc.tile_overlap, Some(16));
        assert_eq!(qc.unwrapper_backend.as_deref(), Some("rust_mcf_tile"));
        assert_eq!(qc.seam_closure_residuals, 0);
        assert!(qc.seam_closure_loops_checked >= 1);
        assert!(qc.seam_max_phase_jump_rad < 1e-3);
        assert!(qc.unwrap_qc.re_wrapped_rmse_rad < 1e-6);

        // Verify backward-compatible MintPy contract (WAVELENGTH = 0.2384035, PLATFORM = NISAR).
        let mp_dir = res.mintpy_pair_dir.as_ref().unwrap();
        let stem = qc.mintpy_pair_stem.as_ref().unwrap();
        let rsc_text =
            fs::read_to_string(mp_dir.join(format!("{stem}_unw_phase_clip.tif.rsc"))).unwrap();
        assert!(rsc_text.contains("WAVELENGTH            0.2384035"));
        assert!(rsc_text.contains("PLATFORM              NISAR"));
        assert!(res
            .output_dir
            .join("los_displacement_map_3857.png")
            .is_file());
        assert!(res.output_dir.join("wrapped_phase_map_3857.png").is_file());
        assert!(res.output_dir.join("coherence_map_3857.png").is_file());
        assert!(!res.output_dir.join(TILE_CHECKPOINT_DIR_NAME).exists());

        // Verify phase recovery RMSE < 0.05 rad.
        let mut r_unw =
            ProjectedGeoTiffReader::open(&res.output_dir.join("unwrapped_phase_utm.tif")).unwrap();
        let unw = r_unw.read_f32_window(0, h, 0, w).unwrap();
        let valid: Vec<usize> = (0..w * h).filter(|&i| unw[i].is_finite()).collect();
        assert_eq!(valid.len(), w * h);
        let off =
            valid.iter().map(|&i| unw[i] as f64 - phi_t[i]).sum::<f64>() / (valid.len() as f64);
        let rmse = (valid
            .iter()
            .map(|&i| (unw[i] as f64 - (phi_t[i] + off)).powi(2))
            .sum::<f64>()
            / (valid.len() as f64))
            .sqrt();
        assert!(rmse < 0.05, "streaming pair RMSE={rmse:.5}");

        // Verify v1 JSON without v2 fields still deserializes cleanly via #[serde(default)].
        let mut v1_val = serde_json::to_value(qc).unwrap();
        let obj = v1_val.as_object_mut().unwrap();
        for k in [
            "streaming_mode",
            "tile_grid",
            "tile_size",
            "tile_overlap",
            "unwrapper_backend",
            "seam_closure_loops_checked",
            "seam_closure_residuals",
            "seam_max_phase_jump_rad",
            "tiles_resumed",
            "peak_rss_mb",
        ] {
            obj.remove(k);
        }
        let parsed_v1: NisarGslcQcReport = serde_json::from_value(v1_val).unwrap();
        assert!(!parsed_v1.streaming_mode);
        assert_eq!(parsed_v1.tile_grid, None);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn streaming_checkpoint_invalidates_on_modified_input_data_and_overwrite_true() {
        use crate::nisar_gslc_stream::InMemoryComplexReader;
        use crate::tiled_unwrap::{RustMcfTileBackend, TileBounds, TileUnwrapOutput};
        use std::sync::atomic::AtomicUsize;

        let tmp = tmp_dir("stream_ckpt_inval");
        let (w, h) = (128usize, 128usize);
        let mm = meta(w, h, "2026-01-12T01:23:45Z");
        let sm = meta(w, h, "2026-01-24T01:23:45Z");

        let make_pair = |slope: f64| -> (Vec<Complex32>, Vec<Complex32>) {
            let mut s1 = Vec::with_capacity(w * h);
            let mut s2 = Vec::with_capacity(w * h);
            for r in 0..h {
                for c in 0..w {
                    let p0 = 0.25 * (r as f64) - 0.17 * (c as f64);
                    let pt = slope * (r as f64) + 0.05 * (c as f64);
                    s1.push(c32(p0));
                    s2.push(c32(p0 - pt));
                }
            }
            (s1, s2)
        };

        struct CancelAfterOneBackend {
            done: AtomicUsize,
            cancel: AtomicBool,
        }
        impl TiledUnwrapperBackend for CancelAfterOneBackend {
            fn backend_id(&self) -> &'static str {
                "rust_mcf_tile"
            }
            fn unwrap_tile(
                &self,
                tile: &TileBounds,
                wrapped_phase: &[f32],
                coherence: &[f32],
                wavelength_m: f64,
                cfg: &UnwrapConfig,
            ) -> Res<TileUnwrapOutput> {
                let res = RustMcfTileBackend.unwrap_tile(
                    tile,
                    wrapped_phase,
                    coherence,
                    wavelength_m,
                    cfg,
                )?;
                if self.done.fetch_add(1, Ordering::SeqCst) + 1 >= 1 {
                    self.cancel.store(true, Ordering::SeqCst);
                }
                Ok(res)
            }
        }

        let (m1, s1) = make_pair(0.08);
        let (m2, s2) = make_pair(-0.08); // Same grid + timestamps, opposite ramp!
        let out_dir = tmp.join("out_inval");
        let mut tiled = TiledUnwrapConfig::for_small_grid_test(64, 16);
        tiled.ram_budget_mb = 512; // 1 worker
        tiled.unwrap.min_component_pixels = 32;
        tiled.resume_skip_valid = true;

        // 1. Seed a partial checkpoint under `out_dir/.tile_checkpoints` from Run 1 (`slope = +0.08`).
        let cancel_b = CancelAfterOneBackend {
            done: AtomicUsize::new(0),
            cancel: AtomicBool::new(false),
        };
        let params_r1 = NisarGslcStreamingParams {
            output_dir: out_dir.clone(),
            protected_inputs: vec![],
            multilook_x: 1,
            multilook_y: 1,
            coherence_window: [5, 5],
            goldstein: GoldsteinConfig {
                enabled: false,
                ..Default::default()
            },
            tiled_unwrap: tiled.clone(),
            export_mintpy_compat: false,
            overwrite: false,
            target_window: None,
            tiff_options: StreamingTiffOptions::default(),
            overlap_ratio_override: None,
        };
        let mut r_m1 = InMemoryComplexReader::new(mm.clone(), &m1).unwrap();
        let mut r_s1 = InMemoryComplexReader::new(sm.clone(), &s1).unwrap();
        let err = run_nisar_gslc_pair_streaming_with_readers(
            &mut r_m1,
            &mut r_s1,
            &params_r1,
            &cancel_b,
            None,
            Some(&cancel_b.cancel),
        )
        .unwrap_err();
        assert!(err.to_string().contains("NISAR_GSLC_CANCELLED"));
        assert!(out_dir.join(TILE_CHECKPOINT_DIR_NAME).is_dir());

        // 2. Run 2 uses MODIFIED complex data (`slope = -0.08`) with identical metadata & `overwrite=false`:
        //    Stage-1 raster SHA-256 differs, so ZERO stale checkpoints may be reused!
        let mut r_m2 = InMemoryComplexReader::new(mm.clone(), &m2).unwrap();
        let mut r_s2 = InMemoryComplexReader::new(sm.clone(), &s2).unwrap();
        let res_mod = run_nisar_gslc_pair_streaming_with_readers(
            &mut r_m2,
            &mut r_s2,
            &params_r1,
            &RustMcfTileBackend,
            None,
            None,
        )
        .unwrap();
        assert_eq!(
            res_mod.qc_report.tiles_resumed, 0,
            "modified complex data must invalidate stale checkpoints"
        );
        assert!(res_mod.qc_report.unwrap_qc.re_wrapped_rmse_rad < 1e-6);

        // 3. Re-seed a partial checkpoint from Run 1 (`slope = +0.08`), then run IDENTICAL inputs
        //    with `overwrite: true`: stale checkpoints MUST be purged and `tiles_resumed == 0`!
        let out_ov = tmp.join("out_overwrite");
        let cancel_b2 = CancelAfterOneBackend {
            done: AtomicUsize::new(0),
            cancel: AtomicBool::new(false),
        };
        let mut params_ov = params_r1.clone();
        params_ov.output_dir = out_ov.clone();
        let mut r_m1a = InMemoryComplexReader::new(mm.clone(), &m1).unwrap();
        let mut r_s1a = InMemoryComplexReader::new(sm.clone(), &s1).unwrap();
        let _ = run_nisar_gslc_pair_streaming_with_readers(
            &mut r_m1a,
            &mut r_s1a,
            &params_ov,
            &cancel_b2,
            None,
            Some(&cancel_b2.cancel),
        )
        .unwrap_err();
        assert!(out_ov.join(TILE_CHECKPOINT_DIR_NAME).is_dir());

        params_ov.overwrite = true;
        let mut r_m1b = InMemoryComplexReader::new(mm, &m1).unwrap();
        let mut r_s1b = InMemoryComplexReader::new(sm, &s1).unwrap();
        let res_ov = run_nisar_gslc_pair_streaming_with_readers(
            &mut r_m1b,
            &mut r_s1b,
            &params_ov,
            &RustMcfTileBackend,
            None,
            None,
        )
        .unwrap();
        assert_eq!(
            res_ov.qc_report.tiles_resumed, 0,
            "overwrite=true must purge stale checkpoints and skip resume"
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn sbas_resume_invalidates_when_streaming_mode_or_tiled_config_changes() {
        let d = tmp_dir("sbas_stream_fp");
        let (w, h) = (64usize, 64usize);
        let dates = ["2026-01-12T06:15:00Z", "2026-01-24T06:15:00Z"];
        let mut epochs = Vec::new();
        for (i, t) in dates.iter().enumerate() {
            let mut data = Vec::with_capacity(w * h);
            for r in 0..h {
                for c in 0..w {
                    let ph = (i as f32) * (0.04 * (c as f32) + 0.03 * (r as f32));
                    data.push(Complex32::new(ph.cos(), -ph.sin()));
                }
            }
            epochs.push(stage(&d, &format!("ep{i}"), &meta(w, h, t), &data));
        }
        let out = d.join("sbas_out");
        let base_req = NisarGslcSbasRequest {
            epochs,
            output_dir: out.clone(),
            max_temporal_baseline_days: 30.0,
            k_nearest: 2,
            multilook_x: 1,
            multilook_y: 1,
            coherence_window: [5, 5],
            goldstein: GoldsteinConfig {
                enabled: false,
                ..Default::default()
            },
            unwrap: UnwrapConfig {
                min_component_pixels: 32,
                ..Default::default()
            },
            export_mintpy_compat: true,
            resume_skip_valid: true,
            overwrite: false,
            streaming_mode: false,
            tiled_unwrap: None,
        };

        // 1. Initial monolithic run computes pair.
        let r1 = run_nisar_gslc_sbas(&base_req, None).unwrap();
        assert_eq!((r1.completed_pairs, r1.resumed_pairs), (1, 0));

        // 2. Identical monolithic run resumes cleanly.
        let r2 = run_nisar_gslc_sbas(&base_req, None).unwrap();
        assert_eq!((r2.completed_pairs, r2.resumed_pairs), (0, 1));

        // 3. Switching to streaming_mode + tiled_unwrap MUST invalidate stale monolithic cache.
        let mut tiled_a = TiledUnwrapConfig::for_small_grid_test(32, 8);
        tiled_a.unwrap.min_component_pixels = 32;
        let mut req_tiled_a = base_req.clone();
        req_tiled_a.streaming_mode = true;
        req_tiled_a.tiled_unwrap = Some(tiled_a.clone());
        let r3 = run_nisar_gslc_sbas(&req_tiled_a, None).unwrap();
        assert_eq!(
            (r3.completed_pairs, r3.resumed_pairs),
            (1, 0),
            "switching from monolithic to streaming/tiled must invalidate SBAS cache"
        );
        let pair_qc: NisarGslcQcReport = serde_json::from_str(
            &fs::read_to_string(Path::new(&r3.pairs[0].pair_dir).join(NISAR_GSLC_QC_FILENAME))
                .unwrap(),
        )
        .unwrap();
        assert!(pair_qc.streaming_mode);
        assert_eq!(pair_qc.tile_size, Some(32));

        // 4. Identical tiled config resumes cleanly.
        let r4 = run_nisar_gslc_sbas(&req_tiled_a, None).unwrap();
        assert_eq!((r4.completed_pairs, r4.resumed_pairs), (0, 1));

        // 5. Changing tile_size invalidates cached tiled pair.
        let mut tiled_b = tiled_a.clone();
        tiled_b.tile_size = 48;
        let mut req_tiled_b = req_tiled_a.clone();
        req_tiled_b.tiled_unwrap = Some(tiled_b.clone());
        let r5 = run_nisar_gslc_sbas(&req_tiled_b, None).unwrap();
        assert_eq!(
            (r5.completed_pairs, r5.resumed_pairs),
            (1, 0),
            "changing tile_size must invalidate SBAS cache"
        );

        // 6. Changing a seam threshold invalidates cached tiled pair.
        let mut tiled_c = tiled_b;
        tiled_c.seam_coherence_min = 0.55;
        let mut req_tiled_c = req_tiled_b;
        req_tiled_c.tiled_unwrap = Some(tiled_c);
        let r6 = run_nisar_gslc_sbas(&req_tiled_c, None).unwrap();
        assert_eq!(
            (r6.completed_pairs, r6.resumed_pairs),
            (1, 0),
            "changing seam_coherence_min must invalidate SBAS cache"
        );

        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn sbas_preflight_allows_over_64m_pixels_in_streaming_mode_and_rejects_in_monolithic() {
        let d = tmp_dir("sbas_over_64m");
        let (w, h) = (10_000usize, 10_000usize); // 100M pixels > 64M monolithic cap
        let exp_bytes = (w as u64) * (h as u64) * 8;
        let dates = ["2026-01-12T06:15:00Z", "2026-01-24T06:15:00Z"];
        let mut epochs = Vec::new();
        for (i, t) in dates.iter().enumerate() {
            let mp = d.join(format!("ep{i}.json"));
            let bp = d.join(format!("ep{i}.bin"));
            fs::write(&mp, serde_json::to_vec(&meta(w, h, t)).unwrap()).unwrap();
            let f = fs::File::create(&bp).unwrap();
            f.set_len(exp_bytes).unwrap();
            epochs.push(NisarGslcEpochInput {
                meta_json: mp,
                complex_bin: bp,
            });
        }

        let mut req = NisarGslcSbasRequest {
            epochs,
            output_dir: d.join("out"),
            max_temporal_baseline_days: 30.0,
            k_nearest: 2,
            multilook_x: 2,
            multilook_y: 2,
            coherence_window: [5, 5],
            goldstein: GoldsteinConfig::default(),
            unwrap: UnwrapConfig::default(),
            export_mintpy_compat: true,
            resume_skip_valid: true,
            overwrite: false,
            streaming_mode: false,
            tiled_unwrap: None,
        };

        // Monolithic mode MUST still reject >64M pixels.
        let mono_err = preflight_nisar_gslc_sbas(&req).unwrap_err().to_string();
        assert!(
            mono_err.contains("exceeds 64000000"),
            "expected 64M pixel cap error in monolithic mode, got: {mono_err}"
        );

        // Streaming mode MUST accept >64M pixels.
        req.streaming_mode = true;
        let plan_stream = preflight_nisar_gslc_sbas(&req).unwrap();
        assert!(plan_stream.ok);
        assert_eq!(plan_stream.global_overlap.width, w);
        assert_eq!(plan_stream.global_overlap.height, h);
        assert_eq!(plan_stream.pair_count, 1);

        // Explicit tiled_unwrap selection (even with streaming_mode=false) MUST also accept >64M pixels.
        req.streaming_mode = false;
        req.tiled_unwrap = Some(TiledUnwrapConfig::default());
        let plan_tiled = preflight_nisar_gslc_sbas(&req).unwrap();
        assert!(plan_tiled.ok);
        assert_eq!(plan_tiled.pair_count, 1);

        let _ = fs::remove_dir_all(&d);
    }
}
