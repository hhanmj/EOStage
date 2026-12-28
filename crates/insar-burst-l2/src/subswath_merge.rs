//! Pure-Rust cross-subswath (`IW1 + IW2 + IW3`) seamless full-frame stitching
//! in the WGS84/LOS domain using wrapped-phase-congruent anchor-outward median
//! integer-cycle alignment, cropped-window memory management, unit-complex
//! wrapped-phase blending, and MintPy `prep_hyp3`-compatible export.

use std::collections::{BTreeMap, BTreeSet};
use std::f64::consts::PI;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::atomic_io;
use crate::dem::{DemSubgrid, GeoTiffDem};
use crate::error::BurstL2Error;
use crate::esd::{detect_burst_overlap, EsdQcReport};
use crate::geocode::{
    format_hyp3_compat_stem, write_geocoded_geotiffs, write_mercator_overlay_pngs,
    write_mintpy_hyp3_compat_pair, GeocodeConfig, GeocodedProduct, MintpyPairMetadata, TargetGrid,
    DEFAULT_MULTI_SUBSWATH_GEOCODE_RESOLUTION_DEG,
};
use crate::geometry::compute_baselines;
use crate::goldstein::GoldsteinConfig;
use crate::preview::{
    write_coherence_preview_with_legend, write_los_displacement_preview_with_legend,
    write_unwrapped_phase_preview_with_legend, write_wrapped_phase_preview_with_legend,
};
use crate::stitch::{BurstPairPaths, MultiBurstIfgRequest};
use crate::tiff_out::write_wgs84_float32_geotiff;
use crate::types::{
    BurstIfgQcReport, BurstIfgResult, GeometryMode, PreflightPlan, SincWindow, StageProgress,
};
use crate::unwrap::{phase_to_los_mm, UnwrapConfig, UnwrapQcReport};
use crate::xml_meta::BurstPhysicsMeta;

const TWO_PI: f64 = 2.0 * PI;
const GRID_TOL: f64 = 1e-10;
/// Maximum allowed start-time spread across IW1/IW2/IW3 of the same Sentinel-1 pass.
pub(crate) const MAX_SUBSWATH_TIME_SPREAD_S: f64 = 120.0;

fn default_true() -> bool {
    true
}

fn default_feather_half_width() -> usize {
    6
}

fn default_min_overlap_coherence() -> f64 {
    0.45
}

fn default_min_overlap_pixels() -> usize {
    100
}

fn default_residual_warn_rad() -> f64 {
    0.35
}

fn default_multilook_range() -> usize {
    10
}

fn default_multilook_azimuth() -> usize {
    2
}

fn default_multi_subswath_geocode() -> GeocodeConfig {
    GeocodeConfig {
        enabled: true,
        resolution_deg: DEFAULT_MULTI_SUBSWATH_GEOCODE_RESOLUTION_DEG,
        export_mintpy_geometry: true,
        target_grid: None,
    }
}

/// Blending strategy across cross-subswath overlap seams.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SeamBlendMode {
    /// Deterministic hard cut along the overlap midline (`d_A == d_B`).
    MidlineHardCut,
    /// Raised-cosine feathering centered on the overlap midline.
    CosineFeather {
        #[serde(default = "default_feather_half_width")]
        half_width_px: usize,
    },
}

impl Default for SeamBlendMode {
    fn default() -> Self {
        Self::CosineFeather {
            half_width_px: default_feather_half_width(),
        }
    }
}

/// Parameters controlling cross-subswath integer-cycle alignment and seam blending.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubswathMergeConfig {
    #[serde(default = "default_min_overlap_coherence")]
    pub min_overlap_coherence: f64,
    #[serde(default = "default_min_overlap_pixels")]
    pub min_overlap_pixels: usize,
    #[serde(default)]
    pub blend_mode: SeamBlendMode,
    /// When `false` (default, physically strict), applies pure integer `2*pi*k` shifts only
    /// after restoring wrapped-phase congruence via each subswath's `reference_wrapped_phase_rad`.
    #[serde(default)]
    pub allow_subcycle_bias: bool,
    #[serde(default = "default_residual_warn_rad")]
    pub residual_warn_rad: f64,
}

impl Default for SubswathMergeConfig {
    fn default() -> Self {
        Self {
            min_overlap_coherence: default_min_overlap_coherence(),
            min_overlap_pixels: default_min_overlap_pixels(),
            blend_mode: SeamBlendMode::default(),
            allow_subcycle_bias: false,
            residual_warn_rad: default_residual_warn_rad(),
        }
    }
}

impl SubswathMergeConfig {
    pub fn validate(&self) -> Result<(), BurstL2Error> {
        if !self.min_overlap_coherence.is_finite()
            || !(0.0..=1.0).contains(&self.min_overlap_coherence)
        {
            return Err(BurstL2Error::InvalidRequest(format!(
                "min_overlap_coherence must be finite in [0, 1], got {}",
                self.min_overlap_coherence
            )));
        }
        if !self.residual_warn_rad.is_finite() || self.residual_warn_rad <= 0.0 {
            return Err(BurstL2Error::InvalidRequest(format!(
                "residual_warn_rad must be finite and > 0, got {}",
                self.residual_warn_rad
            )));
        }
        if let SeamBlendMode::CosineFeather { half_width_px } = self.blend_mode {
            if half_width_px > 128 {
                return Err(BurstL2Error::InvalidRequest(format!(
                    "CosineFeather half_width_px must be <= 128, got {half_width_px}"
                )));
            }
        }
        Ok(())
    }
}

/// Quantitative quality report for one aligned subswath seam relative to the anchor.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubswathSeamQc {
    pub anchor_subswath: String,
    pub target_subswath: String,
    pub overlap_pixels_total: usize,
    pub overlap_pixels_high_coh: usize,
    pub median_diff_rad: f64,
    pub applied_integer_cycles: i64,
    pub applied_shift_rad: f64,
    pub post_align_residual_rad: f64,
    pub post_align_mad_rad: f64,
    pub used_subcycle_bias: bool,
    pub aligned_ok: bool,
    #[serde(default)]
    pub warnings: Vec<String>,
}

/// Aggregate quality report for cross-subswath full-frame stitching.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubswathMergeQcReport {
    pub anchor_subswath: String,
    pub subswaths: Vec<String>,
    #[serde(default)]
    pub total_burst_count: usize,
    #[serde(default)]
    pub esd_eligible: bool,
    #[serde(default = "default_true")]
    pub esd_enabled: bool,
    #[serde(default)]
    pub esd_metadata_present: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub esd_qc: Option<EsdQcReport>,
    pub blend_mode: SeamBlendMode,
    pub allow_subcycle_bias: bool,
    pub seams: Vec<SubswathSeamQc>,
    pub merged_valid_pixel_ratio: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_merge_rewrapped_rmse_rad: Option<f64>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

/// Burst pair group belonging to one Sentinel-1 IW subswath (`IW1`, `IW2`, or `IW3`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubswathBurstPairInput {
    pub subswath: String,
    pub pairs: Vec<BurstPairPaths>,
}

/// Borrowed geocoded subswath cropped to its local bounding-box window on a shared
/// full-frame `TargetGrid`, carrying `reference_wrapped_phase_rad` so strict integer-cycle
/// alignment preserves exact wrapped-phase congruence across independently unwrapped subswaths.
#[derive(Debug, Clone)]
pub struct GeocodedSubswathInput<'a> {
    pub subswath: &'a str,
    pub grid: TargetGrid,
    pub row_offset: usize,
    pub col_offset: usize,
    pub local_height: usize,
    pub local_width: usize,
    pub unwrapped_phase: &'a [f32],
    pub wrapped_phase: &'a [f32],
    pub coherence: &'a [f32],
    pub conn_comp: Option<&'a [u8]>,
    pub dem_hae_m: Option<&'a [f32]>,
    pub lv_theta_rad: Option<&'a [f32]>,
    pub lv_phi_rad: Option<&'a [f32]>,
    pub reference_wrapped_phase_rad: f64,
    pub inside_pixel_count: u64,
    pub dem_fallback_count: u64,
}

/// Request specification for full-frame multi-subswath (`IW1+IW2+IW3`) TOPS D-InSAR.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MultiSubswathIfgRequest {
    pub subswaths: Vec<SubswathBurstPairInput>,
    #[serde(default)]
    pub master_eof: Option<PathBuf>,
    #[serde(default)]
    pub secondary_eof: Option<PathBuf>,
    #[serde(default)]
    pub dem_path: Option<PathBuf>,
    pub output_dir: PathBuf,
    #[serde(default = "default_multilook_range")]
    pub multilook_range: usize,
    #[serde(default = "default_multilook_azimuth")]
    pub multilook_azimuth: usize,
    #[serde(default)]
    pub coherence_window_range: Option<usize>,
    #[serde(default)]
    pub coherence_window_azimuth: Option<usize>,
    #[serde(default)]
    pub geometry_mode: GeometryMode,
    #[serde(default)]
    pub sinc_window: SincWindow,
    #[serde(default)]
    pub allow_zero_temporal_baseline: bool,
    #[serde(default)]
    pub overwrite: bool,
    #[serde(default = "default_true")]
    pub include_preview_legend: bool,
    #[serde(default)]
    pub goldstein: GoldsteinConfig,
    #[serde(default)]
    pub unwrap: UnwrapConfig,
    #[serde(default = "default_multi_subswath_geocode")]
    pub geocode: GeocodeConfig,
    #[serde(default)]
    pub esd: crate::esd::EsdConfig,
    #[serde(default)]
    pub merge: SubswathMergeConfig,
    #[serde(default)]
    pub export_mintpy_compat: bool,
    #[serde(default)]
    pub mintpy_pair_dir: Option<PathBuf>,
}

fn subswath_rank(name: &str) -> Result<u8, BurstL2Error> {
    match name {
        "IW1" => Ok(0),
        "IW2" => Ok(1),
        "IW3" => Ok(2),
        other => Err(BurstL2Error::InvalidRequest(format!(
            "unsupported subswath '{other}'; expected IW1, IW2, or IW3"
        ))),
    }
}

fn median_sorted(sorted: &[f64]) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let mid = sorted.len() / 2;
    if sorted.len() % 2 == 1 {
        sorted[mid]
    } else {
        0.5 * (sorted[mid - 1] + sorted[mid])
    }
}

#[inline]
fn crop_index(inp: &GeocodedSubswathInput<'_>, gr: usize, gc: usize) -> Option<usize> {
    if gr < inp.row_offset || gc < inp.col_offset {
        return None;
    }
    let lr = gr - inp.row_offset;
    let lc = gc - inp.col_offset;
    if lr >= inp.local_height || lc >= inp.local_width {
        return None;
    }
    Some(lr * inp.local_width + lc)
}

#[inline]
fn is_primary_cc(cc: Option<&[u8]>, idx: usize) -> bool {
    match cc {
        Some(arr) => arr[idx] == 1,
        None => true,
    }
}

#[inline]
fn is_valid_crop_pixel(inp: &GeocodedSubswathInput<'_>, idx: usize) -> bool {
    inp.wrapped_phase[idx].is_finite()
        || inp.unwrapped_phase[idx].is_finite()
        || inp.coherence[idx].is_finite()
}

fn validate_cropped_input(
    inp: &GeocodedSubswathInput<'_>,
    expected_grid: &TargetGrid,
) -> Result<(), BurstL2Error> {
    inp.grid.validate()?;
    if inp.grid.width != expected_grid.width || inp.grid.height != expected_grid.height {
        return Err(BurstL2Error::InvalidRequest(format!(
            "subswath grid dimension mismatch: '{}' is {}x{}, expected {}x{}",
            inp.subswath,
            inp.grid.width,
            inp.grid.height,
            expected_grid.width,
            expected_grid.height
        )));
    }
    if (inp.grid.west_deg - expected_grid.west_deg).abs() > GRID_TOL
        || (inp.grid.north_deg - expected_grid.north_deg).abs() > GRID_TOL
        || (inp.grid.resolution_deg - expected_grid.resolution_deg).abs() > GRID_TOL
    {
        return Err(BurstL2Error::InvalidRequest(format!(
            "subswath geo-transform mismatch on '{}'",
            inp.subswath
        )));
    }
    if !inp.reference_wrapped_phase_rad.is_finite() {
        return Err(BurstL2Error::InvalidRequest(format!(
            "non-finite reference_wrapped_phase_rad on '{}'",
            inp.subswath
        )));
    }
    if inp.local_width == 0 || inp.local_height == 0 {
        return Err(BurstL2Error::InvalidRequest(format!(
            "subswath '{}' crop window has zero extent ({}x{})",
            inp.subswath, inp.local_height, inp.local_width
        )));
    }
    let row_end = inp
        .row_offset
        .checked_add(inp.local_height)
        .ok_or_else(|| BurstL2Error::ArithmeticOverflow("subswath crop row_end".to_string()))?;
    let col_end = inp
        .col_offset
        .checked_add(inp.local_width)
        .ok_or_else(|| BurstL2Error::ArithmeticOverflow("subswath crop col_end".to_string()))?;
    if row_end > expected_grid.height || col_end > expected_grid.width {
        return Err(BurstL2Error::InvalidRequest(format!(
            "subswath '{}' crop window ({}..{}, {}..{}) exceeds grid {}x{}",
            inp.subswath,
            inp.row_offset,
            row_end,
            inp.col_offset,
            col_end,
            expected_grid.height,
            expected_grid.width
        )));
    }
    let local_total = inp
        .local_width
        .checked_mul(inp.local_height)
        .ok_or_else(|| BurstL2Error::ArithmeticOverflow("subswath crop pixel count".to_string()))?;
    if inp.unwrapped_phase.len() != local_total
        || inp.wrapped_phase.len() != local_total
        || inp.coherence.len() != local_total
    {
        return Err(BurstL2Error::InvalidRequest(format!(
            "subswath '{}' primary raster buffer length does not match {}x{} ({local_total})",
            inp.subswath, inp.local_height, inp.local_width
        )));
    }
    if let Some(cc) = inp.conn_comp {
        if cc.len() != local_total {
            return Err(BurstL2Error::InvalidRequest(format!(
                "subswath '{}' conn_comp length ({}) does not match {local_total}",
                inp.subswath,
                cc.len()
            )));
        }
    }
    if let Some(dem) = inp.dem_hae_m {
        if dem.len() != local_total {
            return Err(BurstL2Error::InvalidRequest(format!(
                "subswath '{}' dem_hae_m length ({}) does not match {local_total}",
                inp.subswath,
                dem.len()
            )));
        }
    }
    if let Some(th) = inp.lv_theta_rad {
        if th.len() != local_total {
            return Err(BurstL2Error::InvalidRequest(format!(
                "subswath '{}' lv_theta_rad length ({}) does not match {local_total}",
                inp.subswath,
                th.len()
            )));
        }
    }
    if let Some(ph) = inp.lv_phi_rad {
        if ph.len() != local_total {
            return Err(BurstL2Error::InvalidRequest(format!(
                "subswath '{}' lv_phi_rad length ({}) does not match {local_total}",
                inp.subswath,
                ph.len()
            )));
        }
    }
    Ok(())
}

/// Computes horizontal distance from each valid pixel inside a cropped subswath buffer
/// to the nearest invalid pixel on its row. Exterior full-grid borders (`col == 0` /
/// `col == grid.width - 1`) are treated as open boundaries so only interior seam edges
/// receive small distances.
fn compute_horizontal_interior_distance_cropped(inp: &GeocodedSubswathInput<'_>) -> Vec<u32> {
    let lw = inp.local_width;
    let lh = inp.local_height;
    if lw == 0 || lh == 0 {
        return Vec::new();
    }
    let open = (inp.grid.width.max(inp.grid.height) as u32).saturating_add(16);
    let touches_left_border = inp.col_offset == 0;
    let touches_right_border = inp.col_offset + lw == inp.grid.width;
    let mut dist = vec![0u32; lw * lh];
    dist.par_chunks_mut(lw).enumerate().for_each(|(lr, drow)| {
        let base = lr * lw;
        let mut cur = if touches_left_border { open } else { 0 };
        for (lc, cell) in drow.iter_mut().enumerate().take(lw) {
            if is_valid_crop_pixel(inp, base + lc) {
                cur = cur.saturating_add(1).min(open);
                *cell = cur;
            } else {
                cur = 0;
                *cell = 0;
            }
        }
        cur = if touches_right_border { open } else { 0 };
        for (lc, cell) in drow.iter_mut().enumerate().take(lw).rev() {
            if is_valid_crop_pixel(inp, base + lc) {
                cur = cur.saturating_add(1).min(open);
                *cell = (*cell).min(cur);
            } else {
                cur = 0;
                *cell = 0;
            }
        }
    });
    dist
}

#[inline]
fn blend_scalar(a: f32, b: f32, wa: f64, wb: f64) -> f32 {
    match (a.is_finite(), b.is_finite()) {
        (true, true) => ((wa * a as f64) + (wb * b as f64)) as f32,
        (true, false) => a,
        (false, true) => b,
        (false, false) => f32::NAN,
    }
}

#[inline]
fn blend_wrapped_phase(a: f32, b: f32, wa: f64, wb: f64) -> f32 {
    match (a.is_finite(), b.is_finite()) {
        (true, true) => {
            let (sa, ca) = (a as f64).sin_cos();
            let (sb, cb) = (b as f64).sin_cos();
            let re = wa * ca + wb * cb;
            let im = wa * sa + wb * sb;
            if (re * re + im * im) < 1e-12 {
                if wa >= wb {
                    a
                } else {
                    b
                }
            } else {
                im.atan2(re) as f32
            }
        }
        (true, false) => a,
        (false, true) => b,
        (false, false) => f32::NAN,
    }
}

#[inline]
fn midline_hard_cut(da: u32, db: u32, coh_a: f32, coh_b: f32) -> (f64, f64) {
    if da > db {
        (1.0, 0.0)
    } else if db > da {
        (0.0, 1.0)
    } else if coh_a.is_finite() && (!coh_b.is_finite() || coh_a >= coh_b) {
        (1.0, 0.0)
    } else {
        (0.0, 1.0)
    }
}

#[inline]
fn seam_pair_weights(
    da: u32,
    db: u32,
    coh_a: f32,
    coh_b: f32,
    primary_a: bool,
    primary_b: bool,
    blend_mode: SeamBlendMode,
) -> (f64, f64) {
    if primary_a && !primary_b {
        return (1.0, 0.0);
    }
    if primary_b && !primary_a {
        return (0.0, 1.0);
    }
    match blend_mode {
        SeamBlendMode::MidlineHardCut => midline_hard_cut(da, db, coh_a, coh_b),
        SeamBlendMode::CosineFeather { half_width_px } => {
            if half_width_px == 0 {
                midline_hard_cut(da, db, coh_a, coh_b)
            } else {
                let diff = (db as f64) - (da as f64);
                let t = (diff / (2.0 * half_width_px as f64) + 0.5).clamp(0.0, 1.0);
                let wb = 0.5 - 0.5 * (PI * t).cos();
                (1.0 - wb, wb)
            }
        }
    }
}

/// Aligns and merges 2 or 3 full-grid `GeocodedProduct` subswaths (`IW1`, `IW2`, `IW3`).
/// For memory-efficient cropped multi-subswath merging with wrapped-phase congruence,
/// call `merge_geocoded_subswath_inputs`.
pub fn merge_geocoded_subswaths(
    subswaths: &[(&str, &GeocodedProduct)],
    wavelength_m: f64,
    cfg: &SubswathMergeConfig,
) -> Result<(GeocodedProduct, SubswathMergeQcReport), BurstL2Error> {
    let mut inputs = Vec::with_capacity(subswaths.len());
    for &(name, prod) in subswaths {
        let grid = TargetGrid {
            west_deg: prod.west_deg,
            north_deg: prod.north_deg,
            width: prod.width,
            height: prod.height,
            resolution_deg: prod.resolution_deg,
        };
        let inside_px = prod.width.checked_mul(prod.height).unwrap_or(0) as u64;
        let fallback_px = ((inside_px as f64) * prod.dem_fallback_ratio).round() as u64;
        inputs.push(GeocodedSubswathInput {
            subswath: name,
            grid,
            row_offset: 0,
            col_offset: 0,
            local_height: prod.height,
            local_width: prod.width,
            unwrapped_phase: &prod.unwrapped_phase,
            wrapped_phase: &prod.wrapped_phase,
            coherence: &prod.coherence,
            conn_comp: prod.conn_comp.as_deref(),
            dem_hae_m: prod.dem_hae_m.as_deref(),
            lv_theta_rad: prod.lv_theta_rad.as_deref(),
            lv_phi_rad: prod.lv_phi_rad.as_deref(),
            reference_wrapped_phase_rad: 0.0,
            inside_pixel_count: inside_px,
            dem_fallback_count: fallback_px,
        });
    }
    merge_geocoded_subswath_inputs(&inputs, wavelength_m, cfg)
}

/// Aligns and merges 2 or 3 cropped `GeocodedSubswathInput` buffers projected onto an
/// identical WGS84 `TargetGrid`. Restores wrapped-phase congruence via each subswath's
/// `reference_wrapped_phase_rad`, applies strict anchor-outward integer-cycle alignment
/// (`IW2` when all 3 are present), refuses to feather or unify `conn_comp == 1` across
/// low-overlap (`hi_count < min_overlap_pixels`) seams, re-references the final mosaic ONCE
/// to the anchor's reference wrapped phase, and recomputes `los_displacement_mm`.
pub fn merge_geocoded_subswath_inputs(
    subswaths: &[GeocodedSubswathInput<'_>],
    wavelength_m: f64,
    cfg: &SubswathMergeConfig,
) -> Result<(GeocodedProduct, SubswathMergeQcReport), BurstL2Error> {
    cfg.validate()?;
    if !wavelength_m.is_finite() || wavelength_m <= 0.0 {
        return Err(BurstL2Error::InvalidRequest(format!(
            "wavelength_m must be finite and > 0, got {wavelength_m}"
        )));
    }
    if !(2..=3).contains(&subswaths.len()) {
        return Err(BurstL2Error::InvalidRequest(format!(
            "merge_geocoded_subswath_inputs requires 2 or 3 subswaths, got {}",
            subswaths.len()
        )));
    }

    // Validate distinct names and sort canonically (IW1 < IW2 < IW3) for determinism.
    let mut ordered: Vec<(u8, &GeocodedSubswathInput<'_>)> = Vec::with_capacity(subswaths.len());
    let mut seen = BTreeSet::new();
    for inp in subswaths {
        let rank = subswath_rank(inp.subswath)?;
        if !seen.insert(rank) {
            return Err(BurstL2Error::InvalidRequest(format!(
                "duplicate subswath '{}' in merge_geocoded_subswath_inputs",
                inp.subswath
            )));
        }
        ordered.push((rank, inp));
    }
    ordered.sort_by_key(|(rank, _)| *rank);

    let grid = ordered[0].1.grid;
    grid.validate()?;
    let w = grid.width;
    let h = grid.height;
    let total = w
        .checked_mul(h)
        .ok_or_else(|| BurstL2Error::ArithmeticOverflow("merged grid pixel count".to_string()))?;
    for &(_, inp) in &ordered {
        validate_cropped_input(inp, &grid)?;
    }

    // Select anchor: IW2 when IW1+IW2+IW3 are all present, else max high-coh primary pixels.
    let anchor_idx = if ordered.len() == 3 {
        1usize // canonical order is [IW1, IW2, IW3]
    } else {
        let mut best_i = 0usize;
        let mut best_count = 0usize;
        for (i, &(_, inp)) in ordered.iter().enumerate() {
            let local_total = inp.local_width * inp.local_height;
            let count = (0..local_total)
                .filter(|&p| {
                    inp.unwrapped_phase[p].is_finite()
                        && inp.coherence[p].is_finite()
                        && (inp.coherence[p] as f64) >= cfg.min_overlap_coherence
                        && is_primary_cc(inp.conn_comp, p)
                })
                .count();
            if count > best_count {
                best_count = count;
                best_i = i;
            }
        }
        best_i
    };

    let anchor_inp = ordered[anchor_idx].1;
    let anchor_name = anchor_inp.subswath;
    let anchor_ref_wrap = anchor_inp.reference_wrapped_phase_rad;

    // Anchor-outward wrapped-phase-congruent integer-cycle alignment.
    // `congruent_shift[i]` maps subswath i's zero-referenced phase into the anchor's
    // reference frame: `u_aligned = (u_raw + ref_wrap_i - 2*pi*dk) - anchor_ref_wrap`.
    let mut shifts_rad = vec![0.0f64; ordered.len()];
    let mut aligned_ok = vec![false; ordered.len()];
    aligned_ok[anchor_idx] = true;
    let mut seams = Vec::with_capacity(ordered.len() - 1);
    let mut all_warnings = Vec::new();

    for (i, &(_, target_inp)) in ordered.iter().enumerate() {
        if i == anchor_idx {
            continue;
        }
        let target_ref_wrap = target_inp.reference_wrapped_phase_rad;
        let r0 = anchor_inp.row_offset.max(target_inp.row_offset);
        let r1 = (anchor_inp.row_offset + anchor_inp.local_height)
            .min(target_inp.row_offset + target_inp.local_height);
        let c0 = anchor_inp.col_offset.max(target_inp.col_offset);
        let c1 = (anchor_inp.col_offset + anchor_inp.local_width)
            .min(target_inp.col_offset + target_inp.local_width);

        let mut overlap_total = 0usize;
        let mut diffs: Vec<f64> = Vec::new();
        for gr in r0..r1 {
            let a_row = (gr - anchor_inp.row_offset) * anchor_inp.local_width;
            let b_row = (gr - target_inp.row_offset) * target_inp.local_width;
            for gc in c0..c1 {
                let pa = a_row + (gc - anchor_inp.col_offset);
                let pb = b_row + (gc - target_inp.col_offset);
                let ua = anchor_inp.unwrapped_phase[pa];
                let ub = target_inp.unwrapped_phase[pb];
                if !(ua.is_finite() && ub.is_finite()) {
                    continue;
                }
                overlap_total += 1;
                let ca = anchor_inp.coherence[pa];
                let cb = target_inp.coherence[pb];
                if ca.is_finite()
                    && cb.is_finite()
                    && (ca as f64) >= cfg.min_overlap_coherence
                    && (cb as f64) >= cfg.min_overlap_coherence
                    && is_primary_cc(anchor_inp.conn_comp, pa)
                    && is_primary_cc(target_inp.conn_comp, pb)
                {
                    let ua_cong = (ua as f64) + anchor_ref_wrap;
                    let ub_cong = (ub as f64) + target_ref_wrap;
                    diffs.push(ub_cong - ua_cong);
                }
            }
        }

        let hi_count = diffs.len();
        let mut seam_warnings = Vec::new();
        if hi_count == 0 {
            seam_warnings.push("SUBSWATH_LOW_OVERLAP_COHERENCE".to_string());
            if !all_warnings
                .iter()
                .any(|w| w == "SUBSWATH_LOW_OVERLAP_COHERENCE")
            {
                all_warnings.push("SUBSWATH_LOW_OVERLAP_COHERENCE".to_string());
            }
            seams.push(SubswathSeamQc {
                anchor_subswath: anchor_name.to_string(),
                target_subswath: target_inp.subswath.to_string(),
                overlap_pixels_total: overlap_total,
                overlap_pixels_high_coh: 0,
                median_diff_rad: 0.0,
                applied_integer_cycles: 0,
                applied_shift_rad: 0.0,
                post_align_residual_rad: 0.0,
                post_align_mad_rad: 0.0,
                used_subcycle_bias: false,
                aligned_ok: false,
                warnings: seam_warnings,
            });
            continue;
        }

        diffs.sort_by(|a, b| a.total_cmp(b));
        let med = median_sorted(&diffs);
        let delta_k = (med / TWO_PI).round() as i64;
        let residual = med - (delta_k as f64) * TWO_PI;
        let applied_shift = if cfg.allow_subcycle_bias {
            med
        } else {
            (delta_k as f64) * TWO_PI
        };
        let mut abs_devs: Vec<f64> = diffs.iter().map(|d| (d - med).abs()).collect();
        abs_devs.sort_by(|a, b| a.total_cmp(b));
        let mad = median_sorted(&abs_devs);

        let low_overlap = hi_count < cfg.min_overlap_pixels;
        if low_overlap {
            seam_warnings.push("SUBSWATH_LOW_OVERLAP_COHERENCE".to_string());
            if !all_warnings
                .iter()
                .any(|w| w == "SUBSWATH_LOW_OVERLAP_COHERENCE")
            {
                all_warnings.push("SUBSWATH_LOW_OVERLAP_COHERENCE".to_string());
            }
        }
        if residual.abs() > cfg.residual_warn_rad {
            seam_warnings.push("SUBSWATH_SEAM_RESIDUAL_HIGH".to_string());
            if !all_warnings
                .iter()
                .any(|w| w == "SUBSWATH_SEAM_RESIDUAL_HIGH")
            {
                all_warnings.push("SUBSWATH_SEAM_RESIDUAL_HIGH".to_string());
            }
        }

        // [Carbon M-1] On low-overlap seams (< min_overlap_pixels), do NOT mark aligned_ok,
        // keep target primary component separate (>= 2), and disable linear feathering across
        // the seam so untrusted integer-cycle offsets cannot corrupt neighboring pixels.
        if low_overlap {
            shifts_rad[i] = 0.0;
            aligned_ok[i] = false;
        } else {
            shifts_rad[i] = applied_shift;
            aligned_ok[i] = true;
        }
        seams.push(SubswathSeamQc {
            anchor_subswath: anchor_name.to_string(),
            target_subswath: target_inp.subswath.to_string(),
            overlap_pixels_total: overlap_total,
            overlap_pixels_high_coh: hi_count,
            median_diff_rad: med,
            applied_integer_cycles: if low_overlap { 0 } else { delta_k },
            applied_shift_rad: if low_overlap { 0.0 } else { applied_shift },
            post_align_residual_rad: if cfg.allow_subcycle_bias && !low_overlap {
                0.0
            } else {
                residual
            },
            post_align_mad_rad: mad,
            used_subcycle_bias: cfg.allow_subcycle_bias && !low_overlap,
            aligned_ok: !low_overlap,
            warnings: seam_warnings,
        });
    }

    // Precompute deterministic secondary connected-component remapping into 2..=255.
    let mut secondary_cc_map: BTreeMap<(usize, u8), u8> = BTreeMap::new();
    let mut next_cc_label: u8 = 2;
    let has_cc = ordered.iter().any(|(_, p)| p.conn_comp.is_some());
    let has_dem = ordered.iter().any(|(_, p)| p.dem_hae_m.is_some());
    let has_theta = ordered.iter().any(|(_, p)| p.lv_theta_rad.is_some());
    let has_phi = ordered.iter().any(|(_, p)| p.lv_phi_rad.is_some());
    if has_cc {
        for (i, &(_, inp)) in ordered.iter().enumerate() {
            if let Some(cc) = inp.conn_comp {
                for &lbl in cc {
                    if lbl == 0 {
                        continue;
                    }
                    if lbl == 1 && aligned_ok[i] {
                        continue;
                    }
                    if let std::collections::btree_map::Entry::Vacant(e) =
                        secondary_cc_map.entry((i, lbl))
                    {
                        e.insert(next_cc_label);
                        next_cc_label = next_cc_label.saturating_add(1);
                    }
                }
            }
        }
    }

    // Compute horizontal interior-edge distance fields per cropped subswath.
    let dists: Vec<Vec<u32>> = ordered
        .iter()
        .map(|(_, inp)| compute_horizontal_interior_distance_cropped(inp))
        .collect();
    let n_sw = ordered.len();

    struct MergedRow {
        los: Vec<f32>,
        unw: Vec<f32>,
        wrap: Vec<f32>,
        coh: Vec<f32>,
        cc: Vec<u8>,
        dem_h: Vec<f32>,
        lv_theta: Vec<f32>,
        lv_phi: Vec<f32>,
        valid: u64,
    }

    // Transform helper: restores wrapped-phase congruence, applies strict integer-cycle shift,
    // and re-references ONCE to the anchor's reference wrapped phase ONLY for primary-component
    // pixels (`conn_comp == 1`). Secondary components (`conn_comp >= 2`) keep their own local
    // reference frame untouched.
    let align_unw = |sw_idx: usize, raw_u: f32, raw_cc: Option<u8>| -> f32 {
        if !raw_u.is_finite() {
            return f32::NAN;
        }
        let is_primary = raw_cc.is_none_or(|c| c == 1);
        let ref_w = ordered[sw_idx].1.reference_wrapped_phase_rad;
        if aligned_ok[sw_idx] && is_primary {
            (((raw_u as f64) + ref_w - shifts_rad[sw_idx]) - anchor_ref_wrap) as f32
        } else {
            // Unaligned low-overlap subswath or secondary component stays in its own frame.
            raw_u
        }
    };

    let rows: Vec<MergedRow> = (0..h)
        .into_par_iter()
        .map(|gr| {
            let mut los = vec![f32::NAN; w];
            let mut unw = vec![f32::NAN; w];
            let mut wrap = vec![f32::NAN; w];
            let mut coh = vec![f32::NAN; w];
            let mut cc = if has_cc { vec![0u8; w] } else { Vec::new() };
            let mut dem_h = if has_dem {
                vec![f32::NAN; w]
            } else {
                Vec::new()
            };
            let mut lv_theta = if has_theta {
                vec![f32::NAN; w]
            } else {
                Vec::new()
            };
            let mut lv_phi = if has_phi {
                vec![f32::NAN; w]
            } else {
                Vec::new()
            };
            let mut valid_row = 0u64;

            for gc in 0..w {
                let mut valid_entries = [(0usize, 0usize); 3];
                let mut nv = 0usize;
                for (i, &(_, inp)) in ordered.iter().enumerate().take(n_sw) {
                    if let Some(lp) = crop_index(inp, gr, gc) {
                        if is_valid_crop_pixel(inp, lp) {
                            valid_entries[nv] = (i, lp);
                            nv += 1;
                        }
                    }
                }
                if nv == 0 {
                    continue;
                }
                valid_row += 1;

                if nv == 1 {
                    let (i, lp) = valid_entries[0];
                    let inp = ordered[i].1;
                    let raw_cc = inp.conn_comp.map(|arr| arr[lp]);
                    let u_val = align_unw(i, inp.unwrapped_phase[lp], raw_cc);
                    unw[gc] = u_val;
                    los[gc] = if u_val.is_finite() {
                        phase_to_los_mm(u_val as f64, wavelength_m) as f32
                    } else {
                        f32::NAN
                    };
                    wrap[gc] = inp.wrapped_phase[lp];
                    coh[gc] = inp.coherence[lp];
                    if has_dem {
                        if let Some(arr) = inp.dem_hae_m {
                            dem_h[gc] = arr[lp];
                        }
                    }
                    if has_theta {
                        if let Some(arr) = inp.lv_theta_rad {
                            lv_theta[gc] = arr[lp];
                        }
                    }
                    if has_phi {
                        if let Some(arr) = inp.lv_phi_rad {
                            lv_phi[gc] = arr[lp];
                        }
                    }
                    if has_cc {
                        if let Some(arr) = inp.conn_comp {
                            let raw_lbl = arr[lp];
                            cc[gc] = if raw_lbl == 0 {
                                0
                            } else if raw_lbl == 1 && aligned_ok[i] {
                                1
                            } else {
                                secondary_cc_map.get(&(i, raw_lbl)).copied().unwrap_or(2)
                            };
                        }
                    }
                    continue;
                }

                // 2 or 3 overlapping valid subswaths: pick top 2 by interior distance (tie: coherence).
                let (mut ia, mut la) = valid_entries[0];
                let (mut ib, mut lb) = valid_entries[1];
                if nv == 3 {
                    let mut best = valid_entries;
                    best.sort_by(|&(xi, xp), &(yi, yp)| {
                        dists[yi][yp].cmp(&dists[xi][xp]).then_with(|| {
                            ordered[yi].1.coherence[yp].total_cmp(&ordered[xi].1.coherence[xp])
                        })
                    });
                    ia = best[0].0;
                    la = best[0].1;
                    ib = best[1].0;
                    lb = best[1].1;
                    if ia > ib {
                        std::mem::swap(&mut ia, &mut ib);
                        std::mem::swap(&mut la, &mut lb);
                    }
                }

                let pa = ordered[ia].1;
                let pb = ordered[ib].1;
                let prim_a = aligned_ok[ia] && is_primary_cc(pa.conn_comp, la);
                let prim_b = aligned_ok[ib] && is_primary_cc(pb.conn_comp, lb);

                // Forbid linear feathering of unwrapped phase whenever either side is unaligned
                // OR either pixel belongs to a secondary connected component (conn_comp != 1).
                let effective_blend = if aligned_ok[ia] && aligned_ok[ib] && prim_a && prim_b {
                    cfg.blend_mode
                } else {
                    SeamBlendMode::MidlineHardCut
                };
                let (wa, wb) = seam_pair_weights(
                    dists[ia][la],
                    dists[ib][lb],
                    pa.coherence[la],
                    pb.coherence[lb],
                    prim_a,
                    prim_b,
                    effective_blend,
                );

                let ua = align_unw(ia, pa.unwrapped_phase[la], pa.conn_comp.map(|arr| arr[la]));
                let ub = align_unw(ib, pb.unwrapped_phase[lb], pb.conn_comp.map(|arr| arr[lb]));
                let u_merged = blend_scalar(ua, ub, wa, wb);
                unw[gc] = u_merged;
                los[gc] = if u_merged.is_finite() {
                    phase_to_los_mm(u_merged as f64, wavelength_m) as f32
                } else {
                    f32::NAN
                };
                wrap[gc] = blend_wrapped_phase(pa.wrapped_phase[la], pb.wrapped_phase[lb], wa, wb);
                coh[gc] = blend_scalar(pa.coherence[la], pb.coherence[lb], wa, wb);
                if has_dem {
                    let da = pa.dem_hae_m.map(|a| a[la]).unwrap_or(f32::NAN);
                    let db = pb.dem_hae_m.map(|a| a[lb]).unwrap_or(f32::NAN);
                    dem_h[gc] = blend_scalar(da, db, wa, wb);
                }
                if has_theta {
                    let ta = pa.lv_theta_rad.map(|a| a[la]).unwrap_or(f32::NAN);
                    let tb = pb.lv_theta_rad.map(|a| a[lb]).unwrap_or(f32::NAN);
                    lv_theta[gc] = blend_scalar(ta, tb, wa, wb);
                }
                if has_phi {
                    let fa = pa.lv_phi_rad.map(|a| a[la]).unwrap_or(f32::NAN);
                    let fb = pb.lv_phi_rad.map(|a| a[lb]).unwrap_or(f32::NAN);
                    lv_phi[gc] = blend_wrapped_phase(fa, fb, wa, wb);
                }
                if has_cc {
                    if prim_a || prim_b {
                        cc[gc] = 1;
                    } else {
                        let (dom_i, dom_p, dom_lp) =
                            if wa >= wb { (ia, pa, la) } else { (ib, pb, lb) };
                        let raw_lbl = dom_p.conn_comp.map(|a| a[dom_lp]).unwrap_or(0);
                        cc[gc] = if raw_lbl == 0 {
                            0
                        } else {
                            secondary_cc_map
                                .get(&(dom_i, raw_lbl))
                                .copied()
                                .unwrap_or(2)
                        };
                    }
                }
            }

            MergedRow {
                los,
                unw,
                wrap,
                coh,
                cc,
                dem_h,
                lv_theta,
                lv_phi,
                valid: valid_row,
            }
        })
        .collect();

    let mut los_displacement_mm = Vec::with_capacity(total);
    let mut unwrapped_phase = Vec::with_capacity(total);
    let mut wrapped_phase = Vec::with_capacity(total);
    let mut coherence = Vec::with_capacity(total);
    let mut conn_comp = has_cc.then(|| Vec::with_capacity(total));
    let mut dem_hae_m = has_dem.then(|| Vec::with_capacity(total));
    let mut lv_theta_rad = has_theta.then(|| Vec::with_capacity(total));
    let mut lv_phi_rad = has_phi.then(|| Vec::with_capacity(total));
    let mut valid_total = 0u64;

    for row in rows {
        los_displacement_mm.extend(row.los);
        unwrapped_phase.extend(row.unw);
        wrapped_phase.extend(row.wrap);
        coherence.extend(row.coh);
        if let Some(ref mut v) = conn_comp {
            v.extend(row.cc);
        }
        if let Some(ref mut v) = dem_hae_m {
            v.extend(row.dem_h);
        }
        if let Some(ref mut v) = lv_theta_rad {
            v.extend(row.lv_theta);
        }
        if let Some(ref mut v) = lv_phi_rad {
            v.extend(row.lv_phi);
        }
        valid_total += row.valid;
    }

    let valid_pixel_ratio = if total > 0 {
        valid_total as f64 / total as f64
    } else {
        0.0
    };
    let total_inside: u64 = ordered.iter().map(|(_, p)| p.inside_pixel_count).sum();
    let total_fallback: u64 = ordered.iter().map(|(_, p)| p.dem_fallback_count).sum();
    let dem_fallback_ratio = if total_inside > 0 {
        total_fallback as f64 / total_inside as f64
    } else {
        0.0
    };

    let merged = GeocodedProduct {
        width: w,
        height: h,
        west_deg: grid.west_deg,
        south_deg: grid.south_deg(),
        east_deg: grid.east_deg(),
        north_deg: grid.north_deg,
        resolution_deg: grid.resolution_deg,
        los_displacement_mm,
        unwrapped_phase,
        wrapped_phase,
        coherence,
        conn_comp,
        dem_hae_m,
        lv_theta_rad,
        lv_phi_rad,
        valid_pixel_ratio,
        dem_fallback_ratio,
    };

    let qc = SubswathMergeQcReport {
        anchor_subswath: anchor_name.to_string(),
        subswaths: ordered
            .iter()
            .map(|(_, p)| p.subswath.to_string())
            .collect(),
        total_burst_count: 0, // Populated by run_multi_subswath_dinsar
        esd_eligible: false,  // Populated by run_multi_subswath_pair_on_grid
        esd_enabled: true,    // Populated by run_multi_subswath_pair_on_grid
        esd_metadata_present: false,
        esd_qc: None, // Populated by run_multi_subswath_pair_on_grid
        blend_mode: cfg.blend_mode,
        allow_subcycle_bias: cfg.allow_subcycle_bias,
        seams,
        merged_valid_pixel_ratio: valid_pixel_ratio,
        post_merge_rewrapped_rmse_rad: None,
        warnings: all_warnings,
    };

    Ok((merged, qc))
}

fn canonicalize_request_subswaths(
    req: &MultiSubswathIfgRequest,
) -> Result<Vec<(u8, String, Vec<BurstPairPaths>)>, BurstL2Error> {
    if !(2..=3).contains(&req.subswaths.len()) {
        return Err(BurstL2Error::InvalidRequest(format!(
            "multi-subswath request requires 2 or 3 subswaths (IW1/IW2/IW3), got {}",
            req.subswaths.len()
        )));
    }
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(req.subswaths.len());
    for sw in &req.subswaths {
        let name = sw.subswath.trim().to_ascii_uppercase();
        let rank = subswath_rank(&name)?;
        if !seen.insert(rank) {
            return Err(BurstL2Error::InvalidRequest(format!(
                "duplicate subswath '{name}' in multi-subswath request"
            )));
        }
        if sw.pairs.is_empty() {
            return Err(BurstL2Error::InvalidRequest(format!(
                "subswath '{name}' must contain at least 1 burst pair"
            )));
        }
        out.push((rank, name, sw.pairs.clone()));
    }
    out.sort_by_key(|(rank, _, _)| *rank);
    Ok(out)
}

fn make_subswath_multi_burst_req(
    req: &MultiSubswathIfgRequest,
    pairs: Vec<BurstPairPaths>,
    geocode: GeocodeConfig,
) -> MultiBurstIfgRequest {
    MultiBurstIfgRequest {
        pairs,
        master_eof: req.master_eof.clone(),
        secondary_eof: req.secondary_eof.clone(),
        dem_path: req.dem_path.clone(),
        output_dir: req.output_dir.clone(),
        rslc_output_dir: None,
        multilook_range: req.multilook_range,
        multilook_azimuth: req.multilook_azimuth,
        coherence_window_range: req.coherence_window_range,
        coherence_window_azimuth: req.coherence_window_azimuth,
        geometry_mode: req.geometry_mode,
        sinc_window: req.sinc_window,
        allow_zero_temporal_baseline: req.allow_zero_temporal_baseline,
        overwrite: req.overwrite,
        write_rslc: false,
        include_preview_legend: req.include_preview_legend,
        goldstein: req.goldstein,
        unwrap: req.unwrap,
        geocode,
        run_unwrap: true,
        esd: req.esd,
    }
}

/// Validates a multi-subswath (`IW1+IW2+IW3`) request strictly read-only with zero disk writes.
pub fn preflight_multi_subswath_pair(
    req: &MultiSubswathIfgRequest,
) -> Result<PreflightPlan, BurstL2Error> {
    req.goldstein.validate()?;
    req.unwrap.validate()?;
    req.geocode.validate()?;
    req.esd.validate()?;
    req.merge.validate()?;
    if req.export_mintpy_compat && req.mintpy_pair_dir.is_none() {
        return Err(BurstL2Error::InvalidRequest(
            "export_mintpy_compat requires mintpy_pair_dir".to_string(),
        ));
    }

    let ordered_sw = canonicalize_request_subswaths(req)?;
    let mut union_bboxes = Vec::new();
    let mut ref_plan: Option<PreflightPlan> = None;
    let mut merged_warnings = Vec::new();
    let mut ref_meta: Option<(String, String, String, String, String, i64, i64)> = None;

    for (_rank, sw_name, pairs) in &ordered_sw {
        let mut sw_m_bboxes = Vec::with_capacity(pairs.len());
        let mut sw_metas: Vec<(BurstPhysicsMeta, BurstPhysicsMeta)> =
            Vec::with_capacity(pairs.len());
        let mut seen_m_tiffs = BTreeSet::new();
        let mut seen_s_tiffs = BTreeSet::new();

        for pair in pairs {
            let mut single = crate::types::BurstIfgRequest::new(
                pair.master_tiff.clone(),
                pair.master_xml.clone(),
                pair.secondary_tiff.clone(),
                pair.secondary_xml.clone(),
                req.output_dir.clone(),
            );
            single.master_eof = req.master_eof.clone();
            single.secondary_eof = req.secondary_eof.clone();
            single.dem_path = req.dem_path.clone();
            single.master_burst_selector = pair.master_burst_selector.clone();
            single.secondary_burst_selector = pair.secondary_burst_selector.clone();
            single.multilook_range = req.multilook_range;
            single.multilook_azimuth = req.multilook_azimuth;
            single.coherence_window_range = req.coherence_window_range;
            single.coherence_window_azimuth = req.coherence_window_azimuth;
            single.geometry_mode = req.geometry_mode;
            single.sinc_window = req.sinc_window;
            single.allow_zero_temporal_baseline = req.allow_zero_temporal_baseline;
            single.overwrite = req.overwrite;
            single.goldstein = req.goldstein;
            single.unwrap = req.unwrap;
            single.geocode = GeocodeConfig {
                enabled: false,
                ..req.geocode
            };
            let v = atomic_io::validate_inputs(&single)?;
            if v.master_meta.subswath.as_str() != sw_name {
                return Err(BurstL2Error::InvalidRequest(format!(
                    "burst XML subswath '{}' does not match declared subswath '{sw_name}'",
                    v.master_meta.subswath.as_str()
                )));
            }
            if pairs.len() >= 2 {
                let cm = fs::canonicalize(&pair.master_tiff)
                    .map_err(|e| BurstL2Error::io("canonicalize master burst TIFF", e))?;
                let cs = fs::canonicalize(&pair.secondary_tiff)
                    .map_err(|e| BurstL2Error::io("canonicalize secondary burst TIFF", e))?;
                if !seen_m_tiffs.insert(cm.clone()) {
                    return Err(BurstL2Error::InvalidRequest(format!(
                        "duplicate master burst TIFF in subswath '{sw_name}': {}",
                        cm.display()
                    )));
                }
                if !seen_s_tiffs.insert(cs.clone()) {
                    return Err(BurstL2Error::InvalidRequest(format!(
                        "duplicate secondary burst TIFF in subswath '{sw_name}': {}",
                        cs.display()
                    )));
                }
            }

            let m_date = v.master_meta.acquisition_date_compact();
            let s_date = v.secondary_meta.acquisition_date_compact();
            let m_us = v.master_meta.burst_start_time.epoch_micros();
            let s_us = v.secondary_meta.burst_start_time.epoch_micros();
            if let Some((ref plat, ref pol, ref pass, ref rmd, ref rsd, rm_us, rs_us)) = ref_meta {
                if v.master_meta.platform.as_str() != plat {
                    return Err(BurstL2Error::IncompatiblePair {
                        field: "subswath_platform".to_string(),
                        master: plat.clone(),
                        secondary: v.master_meta.platform.as_str().to_string(),
                    });
                }
                if v.master_meta.polarization.as_str() != pol {
                    return Err(BurstL2Error::IncompatiblePair {
                        field: "subswath_polarization".to_string(),
                        master: pol.clone(),
                        secondary: v.master_meta.polarization.as_str().to_string(),
                    });
                }
                if v.master_meta.pass_direction.as_str() != pass {
                    return Err(BurstL2Error::IncompatiblePair {
                        field: "subswath_pass_direction".to_string(),
                        master: pass.clone(),
                        secondary: v.master_meta.pass_direction.as_str().to_string(),
                    });
                }
                if m_date != *rmd {
                    return Err(BurstL2Error::InvalidRequest(format!(
                        "subswath '{sw_name}' master date ({m_date}) does not match reference ({rmd})"
                    )));
                }
                if s_date != *rsd {
                    return Err(BurstL2Error::InvalidRequest(format!(
                        "subswath '{sw_name}' secondary date ({s_date}) does not match reference ({rsd})"
                    )));
                }
                let dm_s = ((m_us - rm_us).abs() as f64) * 1e-6;
                let ds_s = ((s_us - rs_us).abs() as f64) * 1e-6;
                if dm_s > MAX_SUBSWATH_TIME_SPREAD_S || ds_s > MAX_SUBSWATH_TIME_SPREAD_S {
                    return Err(BurstL2Error::InvalidRequest(format!(
                        "subswath '{sw_name}' acquisition timestamps deviate from reference pass (dm={dm_s:.1}s, ds={ds_s:.1}s > {MAX_SUBSWATH_TIME_SPREAD_S:.0}s)"
                    )));
                }
            } else {
                ref_meta = Some((
                    v.master_meta.platform.as_str().to_string(),
                    v.master_meta.polarization.as_str().to_string(),
                    v.master_meta.pass_direction.as_str().to_string(),
                    m_date,
                    s_date,
                    m_us,
                    s_us,
                ));
            }
            let (bb, _) = v.master_meta.geogrid.burst_bounds(
                v.master_meta.lines_per_burst,
                v.master_meta.samples_per_burst,
            );
            sw_m_bboxes.push(bb);
            for w in &v.plan.warnings {
                if !merged_warnings.contains(w) {
                    merged_warnings.push(w.clone());
                }
            }
            if ref_plan.is_none() {
                ref_plan = Some(v.plan);
            }
            sw_metas.push((v.master_meta, v.secondary_meta));
        }

        // Validate intra-subswath consecutive burst overlap for multi-burst subswaths.
        if sw_metas.len() >= 2 {
            sw_metas.sort_by_key(|(m, _)| m.burst_start_time);
            for w in sw_metas.windows(2) {
                let _ = detect_burst_overlap(&w[0].0, &w[1].0)?;
                let _ = detect_burst_overlap(&w[0].1, &w[1].1)?;
            }
        }
        union_bboxes.extend(sw_m_bboxes);
    }

    let tg = TargetGrid::from_union_bboxes(&union_bboxes, req.geocode.resolution_deg)?;
    let mut plan = ref_plan.ok_or_else(|| {
        BurstL2Error::InvalidRequest("multi-subswath request contains no valid bursts".to_string())
    })?;
    plan.output_width = tg.width;
    plan.output_height = tg.height;
    plan.warnings = merged_warnings;
    Ok(plan)
}

pub(crate) struct MultiSubswathPairOutputs {
    pub merged_geo: GeocodedProduct,
    pub merge_qc: SubswathMergeQcReport,
    pub rep_meta: BurstPhysicsMeta,
    pub rep_sec_meta: BurstPhysicsMeta,
    pub rep_orbit: crate::orbit::OrbitInterpolator,
    pub rep_sec_orbit: crate::orbit::OrbitInterpolator,
    pub baselines: crate::geometry::BaselineSummary,
    pub wavelength_m: f64,
    pub dem_source: String,
    pub dem_used_total: u64,
    pub dem_checked_total: u64,
    pub rg_off_wsum: f64,
    pub az_off_wsum: f64,
    pub off_wtotal: u64,
    pub lut_res_max: f64,
    pub gold_alpha_wsum: f64,
    pub valid_radar_total: usize,
    pub total_residues: u64,
    pub rep_esd_qc: Option<EsdQcReport>,
    pub rep_unwrap_method: crate::unwrap::UnwrapMethod,
    pub rep_unwrapper_name: String,
    pub rep_ref_latlon: [f64; 2],
    pub rep_ref_wrapped_rad: f64,
    pub rep_coh_win: [usize; 2],
    pub mean_coherence: f64,
    pub median_coherence: f64,
    pub p90_coherence: f64,
    pub pre_geocode_weighted_rmse: f64,
    pub all_warnings: Vec<String>,
    pub subswaths_elapsed_ms: u64,
    pub merge_elapsed_ms: u64,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_multi_subswath_pair_on_grid(
    req: &MultiSubswathIfgRequest,
    ordered_sw: Vec<(u8, String, Vec<BurstPairPaths>)>,
    union_grid: TargetGrid,
    shared_dem: Option<&GeoTiffDem>,
    shared_subgrid: Option<&DemSubgrid>,
    cancel: Option<&AtomicBool>,
    progress: Option<&dyn Fn(StageProgress)>,
) -> Result<MultiSubswathPairOutputs, BurstL2Error> {
    let check_cancel = || -> Result<(), BurstL2Error> {
        if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            return Err(BurstL2Error::Cancelled);
        }
        Ok(())
    };
    let emit = |stage: &str, fraction: f64, message: &str| {
        if let Some(cb) = progress {
            cb(StageProgress {
                stage: stage.to_string(),
                fraction: fraction.clamp(0.0, 1.0),
                message: message.to_string(),
            });
        }
    };

    let n_sw = ordered_sw.len();
    let mut solved_crops: Vec<(String, crate::geocode::CroppedGeocodedProduct, f64)> =
        Vec::with_capacity(n_sw);
    let mut all_warnings: Vec<String> = Vec::new();
    let mut rep_meta: Option<BurstPhysicsMeta> = None;
    let mut rep_sec_meta: Option<BurstPhysicsMeta> = None;
    let mut rep_orbit = None;
    let mut rep_sec_orbit = None;
    let mut dem_source = if shared_dem.is_some() {
        "external_geotiff".to_string()
    } else {
        "none".to_string()
    };

    let mut rg_off_wsum = 0.0f64;
    let mut az_off_wsum = 0.0f64;
    let mut off_wtotal = 0u64;
    let mut dem_used_total = 0u64;
    let mut dem_checked_total = 0u64;
    let mut lut_res_max = 0.0f64;
    let mut gold_alpha_wsum = 0.0f64;
    let mut valid_radar_total = 0usize;
    let mut total_residues = 0u64;
    let mut rewrap_sq_wsum = 0.0f64;
    let mut rewrap_wtotal = 0f64;
    let mut total_bursts = 0usize;
    let mut esd_eligible = false;
    let mut rep_esd_qc: Option<EsdQcReport> = None;
    let mut rep_unwrap_method = req.unwrap.method;
    let mut rep_unwrapper_name = "mcf".to_string();
    let mut rep_ref_latlon = [0.0f64, 0.0f64];
    let mut rep_ref_wrapped_rad = 0.0f64;
    let mut rep_coh_win = [
        req.coherence_window_range.unwrap_or(req.multilook_range),
        req.coherence_window_azimuth
            .unwrap_or(req.multilook_azimuth),
    ];
    let mut unwrap_qc_by_sw: BTreeMap<String, UnwrapQcReport> = BTreeMap::new();

    let t_sw = Instant::now();
    for (idx, (_rank, sw_name, pairs)) in ordered_sw.into_iter().enumerate() {
        check_cancel()?;
        total_bursts += pairs.len();
        if pairs.len() >= 2 {
            esd_eligible = true;
        }
        let base_frac = 0.08 + 0.68 * (idx as f64 / n_sw as f64);
        let span_frac = 0.68 / n_sw as f64;
        emit(
            "subswath",
            base_frac,
            &format!("Processing subswath {sw_name} ({}/{n_sw})", idx + 1),
        );
        let geo_cfg = GeocodeConfig {
            enabled: true,
            resolution_deg: union_grid.resolution_deg,
            export_mintpy_geometry: true,
            target_grid: Some(union_grid),
        };
        let mb_req = make_subswath_multi_burst_req(req, pairs, geo_cfg);
        let forward_cb = |p: StageProgress| {
            emit(
                &format!("{sw_name}:{}", p.stage),
                base_frac + p.fraction * span_frac,
                &format!("[{sw_name}] {}", p.message),
            );
        };
        let solved = crate::stitch::compute_subswath_geocoded(
            &mb_req,
            shared_dem,
            shared_subgrid,
            Some(&forward_cb),
        )?;
        dem_source = solved.dem_source;
        rep_coh_win = solved.coherence_window;
        rg_off_wsum += solved.mean_range_offset_px * (solved.offset_count as f64);
        az_off_wsum += solved.mean_azimuth_offset_px * (solved.offset_count as f64);
        off_wtotal += solved.offset_count;
        dem_used_total += solved.dem_used_pixels;
        dem_checked_total += solved.dem_checked_pixels;
        lut_res_max = lut_res_max.max(solved.coreg_lut_max_residual_px);
        gold_alpha_wsum += solved.goldstein_mean_alpha * (solved.valid_radar_pixels as f64);
        valid_radar_total += solved.valid_radar_pixels;
        for w in solved.warnings {
            if !all_warnings.contains(&w) {
                all_warnings.push(w);
            }
        }
        // Carbon Major-2: never let an unapplied IW2 overwrite an applied IW1/IW3 ESD report.
        if let Some(eqc) = solved.esd_qc {
            let should_take = match rep_esd_qc.as_ref() {
                None => true,
                Some(prev) => {
                    if eqc.esd_applied && !prev.esd_applied {
                        true
                    } else if prev.esd_applied && !eqc.esd_applied {
                        false
                    } else {
                        sw_name == "IW2"
                    }
                }
            };
            if should_take {
                rep_esd_qc = Some(eqc);
            }
        }
        if let Some(uqc) = solved.unwrap_qc {
            total_residues += uqc.residue_count;
            let unw_px = (solved.valid_radar_pixels as f64) * uqc.unwrapped_valid_ratio.max(0.0);
            rewrap_sq_wsum += uqc.re_wrapped_rmse_rad * uqc.re_wrapped_rmse_rad * unw_px;
            rewrap_wtotal += unw_px;
            unwrap_qc_by_sw.insert(sw_name.clone(), uqc);
        }
        if sw_name == "IW2" || rep_meta.is_none() {
            rep_meta = Some(solved.master_meta);
            rep_sec_meta = Some(solved.secondary_meta);
            rep_orbit = Some(solved.master_orbit);
            rep_sec_orbit = Some(solved.secondary_orbit);
        }
        solved_crops.push((sw_name, solved.cropped, solved.reference_wrapped_phase_rad));
    }
    let subswaths_elapsed_ms = t_sw.elapsed().as_millis() as u64;
    check_cancel()?;

    let rep_m = rep_meta
        .ok_or_else(|| BurstL2Error::InvalidRequest("missing representative master meta".into()))?;
    let rep_s = rep_sec_meta.ok_or_else(|| {
        BurstL2Error::InvalidRequest("missing representative secondary meta".into())
    })?;
    let rep_m_orb = rep_orbit.ok_or_else(|| {
        BurstL2Error::InvalidRequest("missing representative master orbit".into())
    })?;
    let rep_s_orb = rep_sec_orbit.ok_or_else(|| {
        BurstL2Error::InvalidRequest("missing representative secondary orbit".into())
    })?;
    let wavelength_m = rep_m.wavelength_m();
    let baselines = compute_baselines(&rep_m, &rep_m_orb, &rep_s, &rep_s_orb)?;

    emit(
        "merge_subswaths",
        0.78,
        "Aligning and blending cross-subswath seams (anchor-outward, wrapped-phase congruent)",
    );
    let t_merge = Instant::now();
    let inputs: Vec<GeocodedSubswathInput<'_>> = solved_crops
        .iter()
        .map(|(name, crop, ref_w)| GeocodedSubswathInput {
            subswath: name.as_str(),
            grid: crop.grid,
            row_offset: crop.row_offset,
            col_offset: crop.col_offset,
            local_height: crop.local_height,
            local_width: crop.local_width,
            unwrapped_phase: &crop.unwrapped_phase,
            wrapped_phase: &crop.wrapped_phase,
            coherence: &crop.coherence,
            conn_comp: crop.conn_comp.as_deref(),
            dem_hae_m: crop.dem_hae_m.as_deref(),
            lv_theta_rad: crop.lv_theta_rad.as_deref(),
            lv_phi_rad: crop.lv_phi_rad.as_deref(),
            reference_wrapped_phase_rad: *ref_w,
            inside_pixel_count: crop.inside_pixel_count,
            dem_fallback_count: crop.dem_fallback_count,
        })
        .collect();
    let (mut merged_geo, mut merge_qc) =
        merge_geocoded_subswath_inputs(&inputs, wavelength_m, &req.merge)?;
    drop(inputs);
    drop(solved_crops);

    if let Some(ref mut dh) = merged_geo.dem_hae_m {
        let _ = crate::geocode::fill_dem_hae_holes_from_dem(
            dh,
            &merged_geo.unwrapped_phase,
            &merged_geo.coherence,
            union_grid,
            shared_dem,
            shared_subgrid,
        );
    }

    merge_qc.total_burst_count = total_bursts;
    merge_qc.esd_eligible = esd_eligible;
    merge_qc.esd_enabled = req.esd.enabled;
    merge_qc.esd_metadata_present = true;
    if let Some(ref mut eqc) = rep_esd_qc {
        eqc.burst_count = total_bursts;
    }
    merge_qc.esd_qc = rep_esd_qc.clone();
    if let Some(anchor_uqc) = unwrap_qc_by_sw.get(&merge_qc.anchor_subswath) {
        rep_unwrap_method = anchor_uqc.unwrap_method;
        rep_unwrapper_name = anchor_uqc.unwrapper.clone();
        rep_ref_latlon = anchor_uqc.reference_latlon;
        rep_ref_wrapped_rad = anchor_uqc.reference_wrapped_phase_rad;
    }
    for w in &merge_qc.warnings {
        if !all_warnings.contains(w) {
            all_warnings.push(w.clone());
        }
    }
    let merge_elapsed_ms = t_merge.elapsed().as_millis() as u64;

    let mut coh_valid: Vec<f32> = merged_geo
        .coherence
        .iter()
        .copied()
        .filter(|v| v.is_finite())
        .collect();
    coh_valid.sort_by(|a, b| a.total_cmp(b));
    let mean_coherence = if coh_valid.is_empty() {
        0.0
    } else {
        coh_valid.iter().map(|&v| v as f64).sum::<f64>() / (coh_valid.len() as f64)
    };
    let median_coherence = percentile(&coh_valid, 0.50);
    let p90_coherence = percentile(&coh_valid, 0.90);

    let pre_geocode_weighted_rmse = if rewrap_wtotal > 0.0 {
        (rewrap_sq_wsum / rewrap_wtotal).sqrt()
    } else {
        0.0
    };
    let total_px = merged_geo.width * merged_geo.height;
    let mut post_sq_sum = 0.0f64;
    let mut post_n = 0u64;
    for idx in 0..total_px {
        let is_prim = merged_geo
            .conn_comp
            .as_deref()
            .is_none_or(|cc| cc[idx] == 1);
        if !is_prim {
            continue;
        }
        let u = merged_geo.unwrapped_phase[idx];
        let w = merged_geo.wrapped_phase[idx];
        if u.is_finite() && w.is_finite() {
            let mut d = (((u as f64) + rep_ref_wrapped_rad) - (w as f64)).rem_euclid(TWO_PI);
            if d > PI {
                d -= TWO_PI;
            }
            post_sq_sum += d * d;
            post_n += 1;
        }
    }
    let post_merge_primary_rmse = if post_n > 0 {
        (post_sq_sum / (post_n as f64)).sqrt()
    } else {
        0.0
    };
    merge_qc.post_merge_rewrapped_rmse_rad = Some(post_merge_primary_rmse);

    Ok(MultiSubswathPairOutputs {
        merged_geo,
        merge_qc,
        rep_meta: rep_m,
        rep_sec_meta: rep_s,
        rep_orbit: rep_m_orb,
        rep_sec_orbit: rep_s_orb,
        baselines,
        wavelength_m,
        dem_source,
        dem_used_total,
        dem_checked_total,
        rg_off_wsum,
        az_off_wsum,
        off_wtotal,
        lut_res_max,
        gold_alpha_wsum,
        valid_radar_total,
        total_residues,
        rep_esd_qc,
        rep_unwrap_method,
        rep_unwrapper_name,
        rep_ref_latlon,
        rep_ref_wrapped_rad,
        rep_coh_win,
        mean_coherence,
        median_coherence,
        p90_coherence,
        pre_geocode_weighted_rmse,
        all_warnings,
        subswaths_elapsed_ms,
        merge_elapsed_ms,
    })
}

/// Runs pure-Rust multi-subswath (`IW1+IW2+IW3`) TOPS D-InSAR sequentially per subswath
/// (keeping only each subswath's cropped WGS84 window in memory to keep peak RSS <= 4 GiB),
/// restores wrapped-phase congruence before anchor-outward integer-cycle alignment,
/// re-references ONCE to the anchor reference wrapped phase, and atomically commits
/// GeoTIFFs, MapLibre overlays, previews, honest QC manifest, and optional MintPy outputs.
pub fn run_multi_subswath_dinsar(
    req: &MultiSubswathIfgRequest,
    progress: Option<&dyn Fn(StageProgress)>,
) -> Result<BurstIfgResult, BurstL2Error> {
    let t_total = Instant::now();
    let mut stage_ms: BTreeMap<String, u64> = BTreeMap::new();
    let emit = |stage: &str, fraction: f64, message: &str| {
        if let Some(cb) = progress {
            cb(StageProgress {
                stage: stage.to_string(),
                fraction,
                message: message.to_string(),
            });
        }
    };

    emit(
        "preflight",
        0.0,
        "Validating multi-subswath pairs, union TargetGrid, orbits, and DEM",
    );
    let t0 = Instant::now();
    let _plan = preflight_multi_subswath_pair(req)?;
    let ordered_sw = canonicalize_request_subswaths(req)?;

    let mut union_bboxes = Vec::new();
    for (_rank, _sw_name, pairs) in &ordered_sw {
        for pair in pairs {
            let m = crate::xml_meta::parse_burst_xml_file(
                &pair.master_xml,
                Some(&pair.master_tiff),
                pair.master_burst_selector.as_ref(),
            )?;
            let (bb, _) = m
                .geogrid
                .burst_bounds(m.lines_per_burst, m.samples_per_burst);
            union_bboxes.push(bb);
        }
    }
    let union_grid = TargetGrid::from_union_bboxes(&union_bboxes, req.geocode.resolution_deg)?;
    let shared_dem: Option<GeoTiffDem> = match req.dem_path {
        Some(ref p) => Some(GeoTiffDem::open(p)?),
        None => None,
    };
    let union_bbox_wsen = [
        union_grid.west_deg,
        union_grid.south_deg(),
        union_grid.east_deg(),
        union_grid.north_deg,
    ];
    let shared_subgrid: Option<DemSubgrid> = match shared_dem {
        Some(ref d) => d.extract_subgrid(union_bbox_wsen, 0.05)?,
        None => None,
    };
    stage_ms.insert("preflight".to_string(), t0.elapsed().as_millis() as u64);

    let pair_out = run_multi_subswath_pair_on_grid(
        req,
        ordered_sw,
        union_grid,
        shared_dem.as_ref(),
        shared_subgrid.as_ref(),
        None,
        progress,
    )?;
    stage_ms.insert("subswaths".to_string(), pair_out.subswaths_elapsed_ms);
    stage_ms.insert("merge_subswaths".to_string(), pair_out.merge_elapsed_ms);
    let merged_geo = pair_out.merged_geo;
    let merge_qc = pair_out.merge_qc;
    let rep_m = pair_out.rep_meta;
    let rep_s = pair_out.rep_sec_meta;
    let rep_m_orb = pair_out.rep_orbit;
    let _rep_s_orb = pair_out.rep_sec_orbit;
    let baselines = pair_out.baselines;
    let wavelength_m = pair_out.wavelength_m;
    let dem_source = pair_out.dem_source;
    let dem_used_total = pair_out.dem_used_total;
    let dem_checked_total = pair_out.dem_checked_total;
    let rg_off_wsum = pair_out.rg_off_wsum;
    let az_off_wsum = pair_out.az_off_wsum;
    let off_wtotal = pair_out.off_wtotal;
    let lut_res_max = pair_out.lut_res_max;
    let gold_alpha_wsum = pair_out.gold_alpha_wsum;
    let valid_radar_total = pair_out.valid_radar_total;
    let total_residues = pair_out.total_residues;
    let rep_esd_qc = pair_out.rep_esd_qc;
    let rep_unwrap_method = pair_out.rep_unwrap_method;
    let rep_unwrapper_name = pair_out.rep_unwrapper_name;
    let rep_ref_latlon = pair_out.rep_ref_latlon;
    let rep_ref_wrapped_rad = pair_out.rep_ref_wrapped_rad;
    let rep_coh_win = pair_out.rep_coh_win;
    let mean_coherence = pair_out.mean_coherence;
    let median_coherence = pair_out.median_coherence;
    let p90_coherence = pair_out.p90_coherence;
    let re_wrapped_rmse_rad = pair_out.pre_geocode_weighted_rmse;
    let all_warnings = pair_out.all_warnings;

    // Derive anchor's actual [row, col] reference pixel on the merged WGS84 grid.
    let ref_row = (((merged_geo.north_deg - rep_ref_latlon[0]) / merged_geo.resolution_deg)
        .floor()
        .clamp(0.0, merged_geo.height.saturating_sub(1) as f64)) as usize;
    let ref_col = (((rep_ref_latlon[1] - merged_geo.west_deg) / merged_geo.resolution_deg)
        .floor()
        .clamp(0.0, merged_geo.width.saturating_sub(1) as f64)) as usize;

    let mut los_valid: Vec<f32> = merged_geo
        .los_displacement_mm
        .iter()
        .copied()
        .filter(|v| v.is_finite())
        .collect();
    let los_robust_clip_abs_mm = crate::unwrap::estimate_los_robust_clip_abs_mm(&los_valid);
    let (los_min_mm, los_max_mm, los_mean_mm, los_p98_abs_mm) = if los_valid.is_empty() {
        (0.0, 0.0, 0.0, 0.0)
    } else {
        let mut lo = f64::INFINITY;
        let mut hi = f64::NEG_INFINITY;
        let mut sum = 0.0f64;
        for &v in &los_valid {
            let vf = v as f64;
            lo = lo.min(vf);
            hi = hi.max(vf);
            sum += vf;
        }
        los_valid.sort_by(|a, b| a.abs().total_cmp(&b.abs()));
        let p98 = percentile_abs(&los_valid, 0.98);
        (lo, hi, sum / (los_valid.len() as f64), p98)
    };
    let total_px = merged_geo.width * merged_geo.height;
    let unw_valid_count = merged_geo
        .unwrapped_phase
        .iter()
        .filter(|v| v.is_finite())
        .count();
    let unwrapped_valid_ratio = if total_px > 0 {
        unw_valid_count as f64 / (total_px as f64)
    } else {
        0.0
    };
    let cc_main_count = merged_geo
        .conn_comp
        .as_deref()
        .map(|cc| cc.iter().filter(|&&v| v == 1).count())
        .unwrap_or(0);
    let cc_max = merged_geo
        .conn_comp
        .as_deref()
        .map(|cc| cc.iter().copied().max().unwrap_or(0) as usize)
        .unwrap_or(1);
    let main_component_ratio = if unw_valid_count > 0 {
        cc_main_count as f64 / (unw_valid_count as f64)
    } else {
        0.0
    };
    let residue_density = if valid_radar_total > 0 {
        total_residues as f64 / (valid_radar_total as f64)
    } else {
        0.0
    };

    // Stage outputs atomically.
    emit(
        "write_outputs",
        0.88,
        "Staging merged full-frame GeoTIFFs, overlays, previews, and QC manifest",
    );
    let t_write = Instant::now();
    let staging = atomic_io::StagingDir::create_sibling(&req.output_dir, "multisw")?;
    let sdir = staging.path();

    let wrapped_name = "wrapped_phase.tif";
    let coh_name = "coherence.tif";
    let amp_name = "amplitude_db.tif";
    let unw_tif_name = "unwrapped_phase.tif";
    let los_tif_name = "los_displacement_mm.tif";
    let conncomp_tif_name = "conncomp.tif";
    let phase_png_name = "wrapped_phase_preview.png";
    let coh_png_name = "coherence_preview.png";
    let unw_png_name = "unwrapped_phase_preview.png";
    let los_png_name = "los_displacement_preview.png";
    let los_wgs84_name = "los_displacement_wgs84.tif";
    let unw_wgs84_name = "unwrapped_phase_wgs84.tif";
    let wrap_wgs84_name = "wrapped_phase_wgs84.tif";
    let coh_wgs84_name = "coherence_wgs84.tif";
    let los_3857_name = "los_displacement_map_3857.png";
    let phase_3857_name = "wrapped_phase_map_3857.png";
    let coh_3857_name = "coherence_map_3857.png";
    let qc_name = "burst_ifg_qc.json";

    write_geocoded_geotiffs(sdir, &merged_geo)?;
    write_mercator_overlay_pngs(sdir, &merged_geo, los_robust_clip_abs_mm)?;

    write_wgs84_float32_geotiff(
        &sdir.join(wrapped_name),
        merged_geo.width,
        merged_geo.height,
        &merged_geo.wrapped_phase,
        merged_geo.west_deg,
        merged_geo.north_deg,
        merged_geo.resolution_deg,
        merged_geo.resolution_deg,
    )?;
    write_wgs84_float32_geotiff(
        &sdir.join(coh_name),
        merged_geo.width,
        merged_geo.height,
        &merged_geo.coherence,
        merged_geo.west_deg,
        merged_geo.north_deg,
        merged_geo.resolution_deg,
        merged_geo.resolution_deg,
    )?;
    write_wgs84_float32_geotiff(
        &sdir.join(unw_tif_name),
        merged_geo.width,
        merged_geo.height,
        &merged_geo.unwrapped_phase,
        merged_geo.west_deg,
        merged_geo.north_deg,
        merged_geo.resolution_deg,
        merged_geo.resolution_deg,
    )?;
    write_wgs84_float32_geotiff(
        &sdir.join(los_tif_name),
        merged_geo.width,
        merged_geo.height,
        &merged_geo.los_displacement_mm,
        merged_geo.west_deg,
        merged_geo.north_deg,
        merged_geo.resolution_deg,
        merged_geo.resolution_deg,
    )?;
    let empty_amp = vec![f32::NAN; total_px];
    write_wgs84_float32_geotiff(
        &sdir.join(amp_name),
        merged_geo.width,
        merged_geo.height,
        &empty_amp,
        merged_geo.west_deg,
        merged_geo.north_deg,
        merged_geo.resolution_deg,
        merged_geo.resolution_deg,
    )?;
    let cc_f32: Vec<f32> = merged_geo
        .conn_comp
        .as_deref()
        .map(|cc| {
            cc.iter()
                .map(|&v| if v == 0 { f32::NAN } else { v as f32 })
                .collect()
        })
        .unwrap_or_else(|| vec![f32::NAN; total_px]);
    write_wgs84_float32_geotiff(
        &sdir.join(conncomp_tif_name),
        merged_geo.width,
        merged_geo.height,
        &cc_f32,
        merged_geo.west_deg,
        merged_geo.north_deg,
        merged_geo.resolution_deg,
        merged_geo.resolution_deg,
    )?;

    let clip_rad = (los_robust_clip_abs_mm * (4.0 * PI) / (1000.0 * wavelength_m)).max(1.0);
    write_wrapped_phase_preview_with_legend(
        &sdir.join(phase_png_name),
        merged_geo.width,
        merged_geo.height,
        &merged_geo.wrapped_phase,
        wavelength_m,
        req.include_preview_legend,
    )?;
    write_coherence_preview_with_legend(
        &sdir.join(coh_png_name),
        merged_geo.width,
        merged_geo.height,
        &merged_geo.coherence,
        req.include_preview_legend,
    )?;
    write_unwrapped_phase_preview_with_legend(
        &sdir.join(unw_png_name),
        merged_geo.width,
        merged_geo.height,
        &merged_geo.unwrapped_phase,
        clip_rad,
        req.include_preview_legend,
    )?;
    write_los_displacement_preview_with_legend(
        &sdir.join(los_png_name),
        merged_geo.width,
        merged_geo.height,
        &merged_geo.los_displacement_mm,
        los_robust_clip_abs_mm,
        req.include_preview_legend,
    )?;

    if req.export_mintpy_compat {
        if let Some(ref mp_dir) = req.mintpy_pair_dir {
            let mp_staging = atomic_io::StagingDir::create_sibling(mp_dir, "mintpy_sw")?;
            let sw_label = merge_qc.subswaths.join("_");
            let stem = format_hyp3_compat_stem(
                &rep_m,
                &rep_s,
                baselines.temporal_baseline_days,
                &format!(
                    "{}_{}_{sw_label}",
                    rep_m.acquisition_date_compact(),
                    rep_s.acquisition_date_compact()
                ),
            )?;
            write_mintpy_hyp3_compat_pair(
                mp_staging.path(),
                &stem,
                &merged_geo,
                &MintpyPairMetadata {
                    master_meta: &rep_m,
                    master_orbit: &rep_m_orb,
                    secondary_meta: &rep_s,
                    perp_baseline_m: baselines.perp_baseline_m,
                    multilook_range: req.multilook_range,
                    multilook_azimuth: req.multilook_azimuth,
                    unwrap_method_label: rep_unwrap_method.as_str(),
                },
            )?;
            mp_staging.commit_to(mp_dir, req.overwrite)?;
        }
    }

    stage_ms.insert(
        "write_outputs".to_string(),
        t_write.elapsed().as_millis() as u64,
    );

    let artifact_names = [
        wrapped_name,
        coh_name,
        amp_name,
        unw_tif_name,
        los_tif_name,
        conncomp_tif_name,
        phase_png_name,
        coh_png_name,
        unw_png_name,
        los_png_name,
        los_wgs84_name,
        unw_wgs84_name,
        wrap_wgs84_name,
        coh_wgs84_name,
        los_3857_name,
        phase_3857_name,
        coh_3857_name,
    ];
    let mut artifacts = Vec::with_capacity(artifact_names.len());
    for rel in artifact_names {
        artifacts.push(atomic_io::compute_file_artifact(&sdir.join(rel), rel)?);
    }

    let sw_joined = merge_qc.subswaths.join("+");
    let total_bursts = merge_qc.total_burst_count;
    let qc_report = BurstIfgQcReport {
        schema_version: 3,
        master_burst_id: format!("{} ({sw_joined}, {total_bursts} bursts)", rep_m.burst_id),
        secondary_burst_id: format!("{} ({sw_joined}, {total_bursts} bursts)", rep_s.burst_id),
        platform: rep_m.platform.as_str().to_string(),
        subswath: merge_qc.subswaths.join("_"),
        polarization: rep_m.polarization.as_str().to_string(),
        pass_direction: rep_m.pass_direction.as_str().to_string(),
        master_date: rep_m.acquisition_date_compact(),
        secondary_date: rep_s.acquisition_date_compact(),
        radar_wavelength_m: wavelength_m,
        multilook: [req.multilook_range, req.multilook_azimuth],
        coherence_window: rep_coh_win,
        output_shape: [merged_geo.height, merged_geo.width],
        footprint_wgs84_bbox: [
            merged_geo.west_deg,
            merged_geo.south_deg,
            merged_geo.east_deg,
            merged_geo.north_deg,
        ],
        temporal_baseline_days: baselines.temporal_baseline_days,
        perp_baseline_m: baselines.perp_baseline_m,
        parallel_baseline_m: baselines.parallel_baseline_m,
        master_orbit_source: rep_m.orbit_source.clone(),
        secondary_orbit_source: rep_s.orbit_source.clone(),
        dem_source,
        dem_coverage_ratio: if dem_checked_total > 0 {
            dem_used_total as f64 / dem_checked_total as f64
        } else {
            0.0
        },
        mean_range_offset_px: if off_wtotal > 0 {
            rg_off_wsum / off_wtotal as f64
        } else {
            0.0
        },
        mean_azimuth_offset_px: if off_wtotal > 0 {
            az_off_wsum / off_wtotal as f64
        } else {
            0.0
        },
        coreg_lut_max_residual_px: lut_res_max,
        warnings: all_warnings,
        valid_pixel_ratio: merged_geo.valid_pixel_ratio,
        mean_coherence,
        median_coherence,
        p90_coherence,
        goldstein_enabled: req.goldstein.enabled,
        goldstein_mean_alpha: if valid_radar_total > 0 {
            gold_alpha_wsum / valid_radar_total as f64
        } else {
            0.0
        },
        unwrap_qc: Some(UnwrapQcReport {
            unwrapper: rep_unwrapper_name,
            unwrap_method: rep_unwrap_method,
            unwrapped_valid_ratio,
            residue_count: total_residues,
            residue_density,
            connected_components: cc_max,
            main_component_ratio,
            re_wrapped_rmse_rad,
            reference_pixel: [ref_row, ref_col],
            reference_latlon: rep_ref_latlon,
            reference_wrapped_phase_rad: rep_ref_wrapped_rad,
            los_min_mm,
            los_max_mm,
            los_mean_mm,
            los_p98_abs_mm,
            los_robust_clip_abs_mm,
        }),
        geocode_qc: Some(merged_geo.qc_report()),
        esd_qc: rep_esd_qc,
        subswath_merge_qc: Some(merge_qc),
        elapsed_ms_by_stage: stage_ms,
        total_elapsed_ms: t_total.elapsed().as_millis() as u64,
        artifacts,
    };

    let qc_bytes = serde_json::to_vec_pretty(&qc_report)
        .map_err(|e| BurstL2Error::InvalidRequest(e.to_string()))?;
    atomic_io::write_synced_file(&sdir.join(qc_name), &qc_bytes)?;
    staging.commit_to(&req.output_dir, req.overwrite)?;
    emit("done", 1.0, "Multi-subswath full-frame D-InSAR complete");

    Ok(BurstIfgResult {
        output_dir: req.output_dir.clone(),
        qc_report,
        wrapped_phase_tif: req.output_dir.join(wrapped_name),
        coherence_tif: req.output_dir.join(coh_name),
        amplitude_db_tif: req.output_dir.join(amp_name),
        wrapped_phase_preview_png: req.output_dir.join(phase_png_name),
        coherence_preview_png: req.output_dir.join(coh_png_name),
        filtered_phase_preview_png: None,
        unwrapped_phase_preview_png: Some(req.output_dir.join(unw_png_name)),
        los_displacement_preview_png: Some(req.output_dir.join(los_png_name)),
        los_displacement_map_3857_png: Some(req.output_dir.join(los_3857_name)),
        wrapped_phase_map_3857_png: Some(req.output_dir.join(phase_3857_name)),
        coherence_map_3857_png: Some(req.output_dir.join(coh_3857_name)),
        los_displacement_wgs84_tif: Some(req.output_dir.join(los_wgs84_name)),
        unwrapped_phase_wgs84_tif: Some(req.output_dir.join(unw_wgs84_name)),
        wrapped_phase_wgs84_tif: Some(req.output_dir.join(wrap_wgs84_name)),
        coherence_wgs84_tif: Some(req.output_dir.join(coh_wgs84_name)),
        qc_json_path: req.output_dir.join(qc_name),
        rslc_tif: None,
        rslc_meta_json: None,
    })
}

fn percentile(sorted: &[f32], q: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * q.clamp(0.0, 1.0)).round() as usize;
    sorted[idx.min(sorted.len() - 1)] as f64
}

fn percentile_abs(sorted_by_abs: &[f32], q: f64) -> f64 {
    if sorted_by_abs.is_empty() {
        return 0.0;
    }
    let idx = ((sorted_by_abs.len() - 1) as f64 * q.clamp(0.0, 1.0)).round() as usize;
    sorted_by_abs[idx.min(sorted_by_abs.len() - 1)].abs() as f64
}
