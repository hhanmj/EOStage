//! Pure-Rust NISAR L2 GSLC same-grid lightweight interferometry engine.
//!
//! Operates on pre-geocoded, identical-grid UTM complex SLC subsets staged from
//! NISAR L2 GSLC HDF5 products (zero native HDF5 linkage). Enforces fail-closed
//! grid consistency, forms multilooked interferograms and boxcar coherence, reuses
//! Goldstein filtering, MCF/QGFF unwrapping, WebMercator previews, and UTM GeoTIFF
//! writers, and exports MintPy HyP3-compatible UTM pair directories.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use num_complex::Complex32;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::atomic_io::{compute_file_artifact, write_synced_file, StagingDir};
use crate::error::BurstL2Error;
use crate::geocode::{write_mercator_overlay_pngs, GeocodedProduct};
use crate::goldstein::{apply_goldstein_filter, GoldsteinConfig};
use crate::tiff_out::{
    is_valid_utm_epsg, write_projected_float32_geotiff, write_projected_u8_geotiff,
};
use crate::types::{ArtifactEntry, StageProgress};
use crate::unwrap::{unwrap_phase_2d, UnwrapConfig, UnwrapMethod, UnwrapQcReport};

/// Nominal NISAR L-band radar wavelength in meters (`f0 = 1.2575 GHz`).
pub const NISAR_L_BAND_DEFAULT_WAVELENGTH_M: f64 = 0.238_403_5;
pub const NISAR_GSLC_MIN_OVERLAP_RATIO: f64 = 0.20;
pub const NISAR_GSLC_SPACING_TOL: f64 = 1e-6;
pub const NISAR_GSLC_ORIGIN_REL_TOL: f64 = 1e-3;
pub const NISAR_GSLC_SCHEMA_VERSION: u32 = 1;
pub const NISAR_GSLC_QC_FILENAME: &str = "gslc_ifg_qc.json";
pub const NISAR_GSLC_PAIR_DONE_FILENAME: &str = "pair_done.json";
pub const NISAR_GSLC_SBAS_QC_FILENAME: &str = "nisar_sbas_qc.json";
pub const MAX_GSLC_PIXELS: usize = 64_000_000;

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
        let raw = fs::read_to_string(p).map_err(ioe("read GSLC meta"))?;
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
        let exp = n
            .checked_mul(8)
            .ok_or_else(|| BurstL2Error::ArithmeticOverflow("bytes".into()))?;
        let raw = fs::read(complex_bin).map_err(ioe("read GSLC bin"))?;
        if n == 0 || raw.len() != exp {
            return Err(inv("invalid GSLC bin size"));
        }
        let mut complex_data = Vec::with_capacity(n);
        for c in raw.chunks_exact(8) {
            let re = f32::from_le_bytes([c[0], c[1], c[2], c[3]]);
            let im = f32::from_le_bytes([c[4], c[5], c[6], c[7]]);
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

/// Computes the exact integer-pixel aligned overlap window between two UTM GSLC grids.
pub fn compute_overlap_window(
    m: &GslcGridMeta,
    s: &GslcGridMeta,
) -> Result<GslcOverlapWindow, GslcValidationError> {
    let low = |msg| {
        Err(GslcValidationError::new(
            NisarGslcErrorCode::LowOverlap,
            msg,
        ))
    };
    if m.width == 0 || m.height == 0 || s.width == 0 || s.height == 0 {
        return low("zero dim");
    }
    let (dx, dy) = (m.dx, m.dy.abs());
    let sx = ((s.origin_x - m.origin_x) / dx).round() as i64;
    let sy = ((m.origin_y - s.origin_y) / dy).round() as i64;
    let (mc0, mr0) = (0_i64.max(sx), 0_i64.max(sy));
    let mc1 = (m.width as i64).min(sx.saturating_add(s.width as i64));
    let mr1 = (m.height as i64).min(sy.saturating_add(s.height as i64));
    if mc1 <= mc0 || mr1 <= mr0 {
        return low("grids do not overlap");
    }
    let (w, h) = ((mc1 - mc0) as usize, (mr1 - mr0) as usize);
    let a = (w * h) as f64;
    let ratio = (a / (m.width * m.height) as f64).min(a / (s.width * s.height) as f64);
    if ratio < NISAR_GSLC_MIN_OVERLAP_RATIO {
        return low("overlap below 20% minimum");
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
    use NisarGslcErrorCode as E;
    let fail = |c, msg| Err(GslcValidationError::new(c, msg));
    if !is_valid_utm_epsg(m.epsg) || m.epsg != s.epsg {
        return fail(E::CrsMismatch, "UTM EPSG mismatch");
    }
    let pm = norm_tag(&m.polarization, 2);
    if pm.is_none() || pm != norm_tag(&s.polarization, 2) {
        return fail(E::PolUnsupported, "only matching co-pol HH/VV supported");
    }
    let tf = m.track.zip(s.track).is_none_or(|(a, b)| a == b)
        && m.frame.zip(s.frame).is_none_or(|(a, b)| a == b);
    let (pa, fa) = (norm_tag(&m.pass_direction, 0), norm_tag(&m.frequency, 1));
    let pf = pa.is_some()
        && pa == norm_tag(&s.pass_direction, 0)
        && fa.is_some()
        && fa == norm_tag(&s.frequency, 1);
    if !pf || !tf {
        return fail(E::PassOrFreqMismatch, "pass/frequency/track/frame mismatch");
    }
    let d_fin = [m.dx, m.dy, s.dx, s.dy].iter().all(|v| v.is_finite());
    let d_ok = d_fin
        && m.dx > 0.0
        && m.dy.abs() > 0.0
        && (m.dx - s.dx).abs() < NISAR_GSLC_SPACING_TOL
        && (m.dy - s.dy).abs() < NISAR_GSLC_SPACING_TOL;
    if !d_ok {
        return fail(E::SpacingMismatch, "grid spacing mismatch");
    }
    let o_fin = [m.origin_x, m.origin_y, s.origin_x, s.origin_y]
        .iter()
        .all(|v| v.is_finite());
    if !o_fin {
        return fail(E::OriginMisaligned, "non-finite origin");
    }
    let (rx, ry) = (
        (s.origin_x - m.origin_x) / m.dx,
        (s.origin_y - m.origin_y) / m.dy.abs(),
    );
    let tol = NISAR_GSLC_ORIGIN_REL_TOL;
    if (rx - rx.round()).abs() >= tol || (ry - ry.round()).abs() >= tol {
        return fail(E::OriginMisaligned, "sub-pixel origin misalignment");
    }
    compute_overlap_window(m, s)
}

/// Strictly read-only preflight validation for a NISAR L2 GSLC pair. Writes zero bytes.
pub fn preflight_nisar_gslc_pair(req: &NisarGslcIfgRequest) -> Res<NisarGslcPreflightReport> {
    if req.multilook_x == 0 || req.multilook_y == 0 || req.coherence_window.contains(&0) {
        return Err(inv("multilook/coherence_window >= 1"));
    }
    req.goldstein.validate()?;
    req.unwrap.validate()?;
    let m = GslcGridMeta::load_from_json(&req.master_meta_json)?;
    let s = GslcGridMeta::load_from_json(&req.secondary_meta_json)?;
    checked_pixels(m.width, m.height, "master")?;
    checked_pixels(s.width, s.height, "secondary")?;
    let ov = validate_gslc_grid_pair(&m, &s)?;
    let (ow, oh) = (ov.width / req.multilook_x, ov.height / req.multilook_y);
    let lam = if m.wavelength_m == 0.0 {
        NISAR_L_BAND_DEFAULT_WAVELENGTH_M
    } else {
        m.wavelength_m
    };
    if ow == 0 || oh == 0 || !lam.is_finite() || lam <= 0.0 || lam > 2.0 {
        return Err(inv("invalid overlap/wavelength"));
    }
    let t1 = parse_iso8601_utc(&m.acq_time_utc)?.2;
    let dt = (parse_iso8601_utc(&s.acq_time_utc)?.2 - t1) as f64 / 86_400.0;
    let x1 = ov.origin_x + ow as f64 * ov.dx * req.multilook_x as f64;
    let y1 = ov.origin_y - oh as f64 * ov.dy_abs * req.multilook_y as f64;
    let (inf, ninf) = (f64::INFINITY, f64::NEG_INFINITY);
    let mut b = [inf, inf, ninf, ninf];
    for e in [ov.origin_x, x1] {
        for n in [ov.origin_y, y1] {
            let (lat, lon) = utm_to_wgs84(ov.epsg, e, n)?;
            b = [b[0].min(lon), b[1].min(lat), b[2].max(lon), b[3].max(lat)];
        }
    }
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

/// Runs the single-pair NISAR L2 GSLC interferometry pipeline with fail-closed validation.
pub fn run_nisar_gslc_pair(
    req: &NisarGslcIfgRequest,
    progress: Option<&dyn Fn(StageProgress)>,
) -> Res<NisarGslcPairResult> {
    let t0 = Instant::now();
    emit(progress, "validate_grid", 0.05);
    if req.output_dir.as_os_str().is_empty() {
        return Err(inv("empty output_dir"));
    }
    if let Ok(md) = fs::symlink_metadata(&req.output_dir) {
        if md.file_type().is_symlink() || !md.file_type().is_dir() {
            return Err(inv("invalid output_dir"));
        } else if !req.overwrite {
            let path = req.output_dir.display().to_string();
            return Err(BurstL2Error::OutputAlreadyExists { path });
        }
    }
    let pre = preflight_nisar_gslc_pair(req)?;
    let (o, load) = (pre.overlap, GslcExtractedLayer::load_from_files);
    let master = load(&req.master_meta_json, &req.master_complex_bin)?;
    let sec = load(&req.secondary_meta_json, &req.secondary_complex_bin)?;
    emit(progress, "interferogram", 0.35);
    let ifg = compute_ifg(&master, &sec, o, req)?;
    let (w, h) = (ifg.w, ifg.h);
    let mask: Vec<bool> = ifg.wph.iter().map(|v| v.is_finite()).collect();
    let (filt, alpha) = if req.goldstein.enabled {
        let g = apply_goldstein_filter(w, h, &ifg.ml_c, &ifg.coh, &mask, &req.goldstein)?;
        (Some(g.filtered_phase), g.mean_alpha)
    } else {
        (None, 0.0)
    };
    let phase = filt.as_deref().unwrap_or(&ifg.wph);
    emit(progress, "unwrap", 0.70);
    let (unw, uname, wopt) = unwrap_phase_2d(w, h, phase, &ifg.coh, pre.wavelength_m, &req.unwrap)?;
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
    };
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
    let mut names = Vec::with_capacity(16);
    for (n, d) in f32s {
        wr_f32(&sdir.join(n), [w, h], d, o, sc)?;
        names.push(n.into());
    }
    let cc_u8: Vec<u8> = unw.conn_comp.iter().map(|&v| v.min(255) as u8).collect();
    wr_u8(&sdir.join("conncomp_utm.tif"), [w, h], &cc_u8, o, sc)?;
    let [west, south, east, north] = pre.wgs84_bbox;
    let gp = GeocodedProduct {
        width: w,
        height: h,
        west_deg: west,
        south_deg: south,
        east_deg: east,
        north_deg: north,
        resolution_deg: ((east - west) / w as f64).max(1e-6),
        los_displacement_mm: unw.los_displacement_mm,
        unwrapped_phase: unw.unwrapped_phase.clone(),
        wrapped_phase: phase.to_vec(),
        coherence: ifg.coh.clone(),
        conn_comp: None,
        dem_hae_m: None,
        lv_theta_rad: None,
        lv_phi_rad: None,
        valid_pixel_ratio: ifg.valid_ratio,
        dem_fallback_ratio: 0.0,
    };
    write_mercator_overlay_pngs(sdir, &gp, unw.los_p98_abs_mm.max(1.0))?;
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

/// Writes a MintPy `prep_hyp3`-compatible UTM pair directory (`*_clip.tif` + `<stem>.txt`)
/// with real NISAR L-band wavelength (`~0.2384035 m`) and projected UTM GeoKeys.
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
        Some([e, n, u]) if (e * e + n * n + u * u).sqrt() > 1e-6 => {
            let l = (e * e + n * n + u * u).sqrt();
            ((u / l).clamp(-1.0, 1.0).asin() as f32, n.atan2(e) as f32)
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
    let mut out = Vec::with_capacity(6);
    for (suf, d) in [
        ("unw_phase", unw),
        ("corr", coh),
        ("lv_theta", &lt[..]),
        ("lv_phi", &lp[..]),
    ] {
        let nm = format!("{stem}_{suf}_clip.tif");
        wr_f32(&dir.join(&nm), [w, h], d, o, sc)?;
        out.push(nm);
    }
    let cc_n = format!("{stem}_conncomp_clip.tif");
    wr_u8(&dir.join(&cc_n), [w, h], cc, o, sc)?;
    out.push(cc_n);
    let utc_s = parse_iso8601_utc(&m.acq_time_utc)?.3;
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
Range looks: {ml_x}\nAzimuth looks: {ml_y}\nUnwrapping type: {unw_label}\n",
        gn(m),
        gn(s),
    );
    write_synced_file(&dir.join(&txt_n), txt.as_bytes())?;
    out.push(txt_n);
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
    Ok(build_sbas_plan(req)?.1)
}

/// Runs multi-pair NISAR L2 GSLC SBAS interferometry with deterministic resume-skip support.
pub fn run_nisar_gslc_sbas(
    req: &NisarGslcSbasRequest,
    progress: Option<&dyn Fn(StageProgress)>,
) -> Res<NisarGslcSbasReport> {
    let t0 = Instant::now();
    let (epochs, plan) = build_sbas_plan(req)?;
    fs::create_dir_all(&req.output_dir).map_err(ioe("create SBAS dir"))?;
    let mp_root = req.output_dir.join("mintpy_ready");
    if req.export_mintpy_compat {
        fs::create_dir_all(&mp_root).map_err(ioe("create mintpy_ready"))?;
    }
    let (mx, my, cw, mp_on) = (
        req.multilook_x,
        req.multilook_y,
        req.coherence_window,
        req.export_mintpy_compat,
    );
    let cfg = format!(
        "{mx}x{my}|{cw:?}|{:?}|{:?}|{mp_on}",
        req.goldstein, req.unwrap
    );
    let h8 = Sha256::digest(cfg.as_bytes());
    let fp: String = h8[..8].iter().map(|b| format!("{b:02x}")).collect();
    let (mut sums, mut done_n, mut res_n, mut warns) = (Vec::new(), 0usize, 0usize, Vec::new());
    let np = plan.pairs.len().max(1);
    for (i, p) in plan.pairs.iter().enumerate() {
        let pdir = req.output_dir.join(&p.pair_stem);
        let done_p = pdir.join(NISAR_GSLC_PAIR_DONE_FILENAME);
        let marker = format!("{}|{fp}", p.pair_stem);
        let ok_m =
            req.resume_skip_valid && fs::read_to_string(&done_p).ok().as_deref() == Some(&marker);
        let cached = ok_m
            .then(|| fs::read_to_string(pdir.join(NISAR_GSLC_QC_FILENAME)).ok())
            .flatten()
            .and_then(|v| serde_json::from_str::<NisarGslcQcReport>(&v).ok());
        let (qc, was_res) = if let Some(qc) = cached {
            res_n += 1;
            (qc, true)
        } else {
            let (me, se) = (&epochs[p.master_index].0, &epochs[p.secondary_index].0);
            let preq = NisarGslcIfgRequest {
                master_meta_json: me.meta_json.clone(),
                master_complex_bin: me.complex_bin.clone(),
                secondary_meta_json: se.meta_json.clone(),
                secondary_complex_bin: se.complex_bin.clone(),
                output_dir: pdir.clone(),
                multilook_x: mx,
                multilook_y: my,
                coherence_window: cw,
                goldstein: req.goldstein,
                unwrap: req.unwrap,
                export_mintpy_compat: mp_on,
                overwrite: req.overwrite || req.resume_skip_valid,
            };
            let res = run_nisar_gslc_pair(&preq, None)?;
            if let Some(ref mp) = res.mintpy_pair_dir {
                let dst = mp_root.join(&p.pair_stem);
                let _ = fs::remove_dir_all(&dst);
                fs::create_dir_all(&dst).map_err(ioe("create mp dst"))?;
                for e in fs::read_dir(mp).map_err(ioe("read mp"))?.flatten() {
                    if e.path().is_file() {
                        fs::copy(e.path(), dst.join(e.file_name())).map_err(ioe("copy mp"))?;
                    }
                }
            }
            write_synced_file(&done_p, marker.as_bytes())?;
            done_n += 1;
            warns.extend(res.qc_report.warnings.clone());
            (res.qc_report, false)
        };
        let st = if was_res {
            "sbas_resume_skip"
        } else {
            "sbas_pair_done"
        };
        emit(progress, st, (i + 1) as f64 / np as f64);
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
    write_synced_file(&req.output_dir.join(NISAR_GSLC_SBAS_QC_FILENAME), &jb)?;
    Ok(report)
}

type SortedEpoch = (NisarGslcEpochInput, GslcGridMeta, i64, String);
fn build_sbas_plan(req: &NisarGslcSbasRequest) -> Res<(Vec<SortedEpoch>, NisarGslcSbasPlan)> {
    let dt_max = req.max_temporal_baseline_days;
    let ok = req.epochs.len() >= 2 && req.multilook_x > 0 && req.multilook_y > 0;
    let ok = ok && !req.coherence_window.contains(&0) && dt_max.is_finite() && dt_max > 0.0;
    if !ok || req.k_nearest == 0 {
        return Err(inv("invalid SBAS parameters"));
    }
    req.goldstein.validate()?;
    req.unwrap.validate()?;
    let mut loaded = Vec::with_capacity(req.epochs.len());
    for ep in &req.epochs {
        let m = GslcGridMeta::load_from_json(&ep.meta_json)?;
        let (date, _, secs, _) = parse_iso8601_utc(&m.acq_time_utc)?;
        loaded.push((ep.clone(), m, secs, date));
    }
    loaded.sort_by_key(|e| e.2);
    for ep in loaded.iter().skip(1) {
        validate_gslc_grid_pair(&loaded[0].1, &ep.1)?;
    }
    let mut pairs = Vec::new();
    for i in 0..loaded.len() {
        let mut conn = 0usize;
        for j in (i + 1)..loaded.len() {
            let dt = (loaded[j].2 - loaded[i].2) as f64 / 86_400.0;
            if conn < req.k_nearest && dt > 0.0 && dt <= dt_max {
                validate_gslc_grid_pair(&loaded[i].1, &loaded[j].1)?;
                pairs.push(NisarGslcSbasPairPlan {
                    pair_stem: mintpy_stem(&loaded[i].1, &loaded[j].1, dt)?,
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
) -> Res<IfgProd> {
    let (mx, my, cw) = (req.multilook_x, req.multilook_y, req.coherence_window);
    let (ow, oh) = (ov.width / mx, ov.height / my);
    let tot = checked_pixels(ow, oh, "GSLC multilook")?;
    let (st, mut valid) = (ow + 1, 0usize);
    let mut ml_c = vec![Complex32::default(); tot];
    let (mut wph, mut amp_db) = (vec![f32::NAN; tot], vec![f32::NAN; tot]);
    let mut sat = vec![[0.0f64; 4]; (oh + 1) * st];
    for mr in 0..oh {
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
                let (k, idx) = (1.0 / n as f64, mr * ow + mc);
                let v = acc.map(|a| a * k);
                if v[0] * v[0] + v[1] * v[1] > 0.0 && v[0].is_finite() && v[1].is_finite() {
                    ml_c[idx] = Complex32::new(v[0] as f32, v[1] as f32);
                    wph[idx] = v[1].atan2(v[0]) as f32;
                    amp_db[idx] = (10.0 * (0.5 * (v[2] + v[3])).log10()) as f32;
                    row = [0, 1, 2, 3].map(|j| row[j] + v[j]);
                    valid += 1;
                }
            }
            let up = sat[mr * st + mc + 1];
            sat[(mr + 1) * st + mc + 1] = [0, 1, 2, 3].map(|j| up[j] + row[j]);
        }
    }
    let (hx, hy) = (cw[0] / 2, cw[1] / 2);
    let (mut coh, mut csum, mut cn) = (vec![f32::NAN; tot], 0.0f64, 0usize);
    for r in 0..oh {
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

/// Inverse Transverse Mercator from WGS84 UTM (`32601..=32660` / `32701..=32760`) to `(lat, lon)` deg.
fn utm_to_wgs84(epsg: u32, e_m: f64, n_m: f64) -> Res<(f64, f64)> {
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
    Ok((lat.to_degrees(), lon.to_degrees()))
}

/// Returns `(YYYYMMDD, YYYYMMDDTHHMMSS, epoch_seconds, utc_seconds_of_day)`.
fn parse_iso8601_utc(raw: &str) -> Res<(String, String, i64, f64)> {
    let s = raw
        .trim()
        .trim_end_matches('Z')
        .split('.')
        .next()
        .unwrap_or("");
    let err = || inv(format!("invalid ISO-8601 '{raw}'"));
    let (mut nums, mut k) = ([0i64; 6], 0usize);
    for p in s.split(['-', 'T', ' ', ':']).filter(|p| !p.is_empty()) {
        if k < 6 {
            nums[k] = p.parse().map_err(|_| err())?;
        }
        k += 1;
    }
    if k < 3 || !(1..=12).contains(&nums[1]) || !(1..=31).contains(&nums[2]) {
        return Err(err());
    }
    let [yr, mo, dy, h, m, sec] = nums;
    let y = yr - i64::from(mo <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let (yoe, m_adj) = (
        (y - era * 400) as u64,
        if mo > 2 { mo - 3 } else { mo + 9 } as u64,
    );
    let doy = (153 * m_adj + 2) / 5 + (dy - 1) as u64;
    let days = era * 146_097 + ((yoe * 365 + yoe / 4 - yoe / 100 + doy) as i64) - 719_468;
    let (day_s, d8) = (h * 3600 + m * 60 + sec, format!("{yr:04}{mo:02}{dy:02}"));
    Ok((
        d8.clone(),
        format!("{d8}T{h:02}{m:02}{sec:02}"),
        days * 86_400 + day_s,
        day_s as f64,
    ))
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
        for c in b[b.len() - n * 4..].chunks_exact(4) {
            out.push(f32::from_le_bytes([c[0], c[1], c[2], c[3]]));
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
        assert!(res.mintpy_pair_dir.as_ref().unwrap().is_dir());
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
            "coherence_window": [3, 3], "overwrite": true
        });
        let mut req: NisarGslcSbasRequest = serde_json::from_value(j).unwrap();
        req.goldstein.enabled = false;
        req.unwrap.coherence_threshold = 0.25;
        req.unwrap.min_component_pixels = 16;
        let r1 = run_nisar_gslc_sbas(&req, None).unwrap();
        assert_eq!((r1.epoch_count, r1.pair_count), (3, 3));
        assert_eq!((r1.completed_pairs, r1.resumed_pairs), (3, 0));
        assert!(out.join(NISAR_GSLC_SBAS_QC_FILENAME).is_file());
        let r2 = run_nisar_gslc_sbas(&req, None).unwrap();
        assert_eq!(
            (r2.pair_count, r2.completed_pairs, r2.resumed_pairs),
            (3, 0, 3)
        );
        assert!(r2.pairs.iter().all(|p| p.resumed));
        let _ = fs::remove_dir_all(&tmp);
    }
}
