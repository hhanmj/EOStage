//! Pure-Rust cross-subswath (`IW1 + IW2 + IW3`) seamless full-frame stitching
//! in the WGS84/LOS domain using anchor-outward median integer-cycle alignment,
//! unit-complex wrapped-phase blending, and MintPy `prep_hyp3`-compatible export.

use std::collections::{BTreeMap, BTreeSet};
use std::f64::consts::PI;
use std::path::PathBuf;
use std::time::Instant;

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::atomic_io;
use crate::dem::{DemSubgrid, GeoTiffDem};
use crate::error::BurstL2Error;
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
    /// When `false` (default, physically strict), applies pure integer `2*pi*k` shifts only.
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
    pub blend_mode: SeamBlendMode,
    pub allow_subcycle_bias: bool,
    pub seams: Vec<SubswathSeamQc>,
    pub merged_valid_pixel_ratio: f64,
    #[serde(default)]
    pub warnings: Vec<String>,
}

/// Burst pair group belonging to one Sentinel-1 IW subswath (`IW1`, `IW2`, or `IW3`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubswathBurstPairInput {
    pub subswath: String,
    pub pairs: Vec<BurstPairPaths>,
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

fn is_primary_cc(cc: Option<&[u8]>, idx: usize) -> bool {
    match cc {
        Some(arr) => arr[idx] == 1,
        None => true,
    }
}

fn is_valid_phase_pixel(prod: &GeocodedProduct, idx: usize) -> bool {
    prod.wrapped_phase[idx].is_finite()
        || prod.unwrapped_phase[idx].is_finite()
        || prod.coherence[idx].is_finite()
}

/// Computes horizontal distance from each valid pixel to the nearest interior invalid
/// pixel on its row. Grid borders (`col == 0` / `col == w - 1`) are treated as open
/// exterior boundaries so only overlap seam edges receive small distances.
fn compute_horizontal_interior_distance(prod: &GeocodedProduct) -> Vec<u32> {
    let w = prod.width;
    let h = prod.height;
    let open = (w.max(h) as u32).saturating_add(16);
    let mut dist = vec![0u32; w * h];
    dist.par_chunks_mut(w).enumerate().for_each(|(r, drow)| {
        let base = r * w;
        let mut cur = open;
        for (c, cell) in drow.iter_mut().enumerate().take(w) {
            if is_valid_phase_pixel(prod, base + c) {
                cur = cur.saturating_add(1).min(open);
                *cell = cur;
            } else {
                cur = 0;
                *cell = 0;
            }
        }
        cur = open;
        for (c, cell) in drow.iter_mut().enumerate().take(w).rev() {
            if is_valid_phase_pixel(prod, base + c) {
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

fn validate_same_grid(
    anchor: &GeocodedProduct,
    other: &GeocodedProduct,
    anchor_name: &str,
    other_name: &str,
) -> Result<(), BurstL2Error> {
    if anchor.width != other.width || anchor.height != other.height {
        return Err(BurstL2Error::InvalidRequest(format!(
            "subswath grid dimension mismatch: {anchor_name} is {}x{}, {other_name} is {}x{}",
            anchor.width, anchor.height, other.width, other.height
        )));
    }
    if (anchor.west_deg - other.west_deg).abs() > GRID_TOL
        || (anchor.north_deg - other.north_deg).abs() > GRID_TOL
        || (anchor.resolution_deg - other.resolution_deg).abs() > GRID_TOL
    {
        return Err(BurstL2Error::InvalidRequest(format!(
            "subswath geo-transform mismatch between {anchor_name} and {other_name}"
        )));
    }
    let expected = anchor
        .width
        .checked_mul(anchor.height)
        .ok_or_else(|| BurstL2Error::ArithmeticOverflow("merged grid pixel count".to_string()))?;
    if anchor.unwrapped_phase.len() != expected
        || anchor.wrapped_phase.len() != expected
        || anchor.coherence.len() != expected
        || other.unwrapped_phase.len() != expected
        || other.wrapped_phase.len() != expected
        || other.coherence.len() != expected
    {
        return Err(BurstL2Error::InvalidRequest(
            "GeocodedProduct layer buffer length mismatch".to_string(),
        ));
    }
    Ok(())
}

/// Blends two continuous scalar samples (`a`, `b`) using normalized weights `(wa, wb)`.
#[inline]
fn blend_scalar(a: f32, b: f32, wa: f64, wb: f64) -> f32 {
    match (a.is_finite(), b.is_finite()) {
        (true, true) => ((wa * a as f64) + (wb * b as f64)) as f32,
        (true, false) => a,
        (false, true) => b,
        (false, false) => f32::NAN,
    }
}

/// Blends two cyclic wrapped phases (`[-pi, pi]`) via unit complex vector averaging
/// so `-pi/+pi` wrap boundaries never introduce spurious 0-rad jumps.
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
        SeamBlendMode::MidlineHardCut => {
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
        SeamBlendMode::CosineFeather { half_width_px } => {
            if half_width_px == 0 {
                if da > db {
                    (1.0, 0.0)
                } else if db > da {
                    (0.0, 1.0)
                } else if coh_a.is_finite() && (!coh_b.is_finite() || coh_a >= coh_b) {
                    (1.0, 0.0)
                } else {
                    (0.0, 1.0)
                }
            } else {
                let diff = (db as f64) - (da as f64);
                let t = (diff / (2.0 * half_width_px as f64) + 0.5).clamp(0.0, 1.0);
                let wb = 0.5 - 0.5 * (PI * t).cos();
                (1.0 - wb, wb)
            }
        }
    }
}

/// Aligns and merges 2 or 3 geocoded subswaths (`IW1`, `IW2`, `IW3`) projected onto an
/// identical WGS84 `TargetGrid`. Uses anchor-outward topology (`IW2` when all 3 are present,
/// otherwise the subswath with the most valid high-coherence primary-component pixels).
pub fn merge_geocoded_subswaths(
    subswaths: &[(&str, &GeocodedProduct)],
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
            "merge_geocoded_subswaths requires 2 or 3 subswaths, got {}",
            subswaths.len()
        )));
    }

    // Validate distinct names and sort canonically (IW1 < IW2 < IW3) for determinism.
    let mut ordered: Vec<(u8, &str, &GeocodedProduct)> = Vec::with_capacity(subswaths.len());
    let mut seen = BTreeSet::new();
    for &(name, prod) in subswaths {
        let rank = subswath_rank(name)?;
        if !seen.insert(rank) {
            return Err(BurstL2Error::InvalidRequest(format!(
                "duplicate subswath '{name}' in merge_geocoded_subswaths"
            )));
        }
        ordered.push((rank, name, prod));
    }
    ordered.sort_by_key(|(rank, _, _)| *rank);

    let first_prod = ordered[0].2;
    let w = first_prod.width;
    let h = first_prod.height;
    let total = w
        .checked_mul(h)
        .ok_or_else(|| BurstL2Error::ArithmeticOverflow("merged grid pixel count".to_string()))?;
    for i in 1..ordered.len() {
        validate_same_grid(first_prod, ordered[i].2, ordered[0].1, ordered[i].1)?;
    }

    // Select anchor: IW2 when IW1+IW2+IW3 are all present, else max high-coh primary pixels.
    let anchor_idx = if ordered.len() == 3 {
        1usize // canonical sorted order is [IW1, IW2, IW3]
    } else {
        let mut best_i = 0usize;
        let mut best_count = 0usize;
        for (i, (_, _, prod)) in ordered.iter().enumerate() {
            let cc = prod.conn_comp.as_deref();
            let count = (0..total)
                .filter(|&p| {
                    prod.unwrapped_phase[p].is_finite()
                        && prod.coherence[p].is_finite()
                        && (prod.coherence[p] as f64) >= cfg.min_overlap_coherence
                        && is_primary_cc(cc, p)
                })
                .count();
            if count > best_count {
                best_count = count;
                best_i = i;
            }
        }
        best_i
    };

    let anchor_name = ordered[anchor_idx].1;
    let anchor_prod = ordered[anchor_idx].2;
    let anchor_cc = anchor_prod.conn_comp.as_deref();

    // Anchor-outward integer-cycle alignment (each non-anchor aligns directly to anchor).
    let mut shifts_rad = vec![0.0f64; ordered.len()];
    let mut aligned_ok = vec![false; ordered.len()];
    aligned_ok[anchor_idx] = true;
    let mut seams = Vec::with_capacity(ordered.len() - 1);
    let mut all_warnings = Vec::new();

    for (i, &(_, target_name, target_prod)) in ordered.iter().enumerate() {
        if i == anchor_idx {
            continue;
        }
        let target_cc = target_prod.conn_comp.as_deref();
        let mut overlap_total = 0usize;
        let mut diffs: Vec<f64> = Vec::new();
        for p in 0..total {
            let ua = anchor_prod.unwrapped_phase[p];
            let ub = target_prod.unwrapped_phase[p];
            if !(ua.is_finite() && ub.is_finite()) {
                continue;
            }
            overlap_total += 1;
            let ca = anchor_prod.coherence[p];
            let cb = target_prod.coherence[p];
            if ca.is_finite()
                && cb.is_finite()
                && (ca as f64) >= cfg.min_overlap_coherence
                && (cb as f64) >= cfg.min_overlap_coherence
                && is_primary_cc(anchor_cc, p)
                && is_primary_cc(target_cc, p)
            {
                diffs.push((ub as f64) - (ua as f64));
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
                target_subswath: target_name.to_string(),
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

        if hi_count < cfg.min_overlap_pixels {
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

        shifts_rad[i] = applied_shift;
        aligned_ok[i] = true;
        seams.push(SubswathSeamQc {
            anchor_subswath: anchor_name.to_string(),
            target_subswath: target_name.to_string(),
            overlap_pixels_total: overlap_total,
            overlap_pixels_high_coh: hi_count,
            median_diff_rad: med,
            applied_integer_cycles: delta_k,
            applied_shift_rad: applied_shift,
            post_align_residual_rad: if cfg.allow_subcycle_bias {
                0.0
            } else {
                residual
            },
            post_align_mad_rad: mad,
            used_subcycle_bias: cfg.allow_subcycle_bias,
            aligned_ok: true,
            warnings: seam_warnings,
        });
    }

    // Precompute deterministic secondary connected-component remapping into 2..=255.
    let mut secondary_cc_map: BTreeMap<(usize, u8), u8> = BTreeMap::new();
    let mut next_cc_label: u8 = 2;
    let has_geom = ordered.iter().any(|(_, _, p)| {
        p.conn_comp.is_some()
            || p.dem_hae_m.is_some()
            || p.lv_theta_rad.is_some()
            || p.lv_phi_rad.is_some()
    });
    if has_geom {
        for (i, (_, _, prod)) in ordered.iter().enumerate() {
            if let Some(ref cc) = prod.conn_comp {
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

    // Compute horizontal interior-edge distance fields per subswath.
    let dists: Vec<Vec<u32>> = ordered
        .iter()
        .map(|(_, _, prod)| compute_horizontal_interior_distance(prod))
        .collect();

    let n_sw = ordered.len();
    let has_dem = ordered.iter().any(|(_, _, p)| p.dem_hae_m.is_some());
    let has_theta = ordered.iter().any(|(_, _, p)| p.lv_theta_rad.is_some());
    let has_phi = ordered.iter().any(|(_, _, p)| p.lv_phi_rad.is_some());
    let has_cc = ordered.iter().any(|(_, _, p)| p.conn_comp.is_some());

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

    let rows: Vec<MergedRow> = (0..h)
        .into_par_iter()
        .map(|r| {
            let base = r * w;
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

            for c in 0..w {
                let p = base + c;
                // Collect valid subswaths at this pixel in canonical order.
                let mut valid_indices = [0usize; 3];
                let mut nv = 0usize;
                for (i, &(_, _, prod)) in ordered.iter().enumerate().take(n_sw) {
                    if is_valid_phase_pixel(prod, p) {
                        valid_indices[nv] = i;
                        nv += 1;
                    }
                }
                if nv == 0 {
                    continue;
                }
                valid_row += 1;

                if nv == 1 {
                    let i = valid_indices[0];
                    let prod = ordered[i].2;
                    let u_raw = prod.unwrapped_phase[p];
                    let u_val = if u_raw.is_finite() {
                        (u_raw as f64 - shifts_rad[i]) as f32
                    } else {
                        f32::NAN
                    };
                    unw[c] = u_val;
                    los[c] = if u_val.is_finite() {
                        phase_to_los_mm(u_val as f64, wavelength_m) as f32
                    } else {
                        f32::NAN
                    };
                    wrap[c] = prod.wrapped_phase[p];
                    coh[c] = prod.coherence[p];
                    if has_dem {
                        if let Some(ref arr) = prod.dem_hae_m {
                            dem_h[c] = arr[p];
                        }
                    }
                    if has_theta {
                        if let Some(ref arr) = prod.lv_theta_rad {
                            lv_theta[c] = arr[p];
                        }
                    }
                    if has_phi {
                        if let Some(ref arr) = prod.lv_phi_rad {
                            lv_phi[c] = arr[p];
                        }
                    }
                    if has_cc {
                        if let Some(ref arr) = prod.conn_comp {
                            let raw_lbl = arr[p];
                            cc[c] = if raw_lbl == 0 {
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
                let mut idx_a = valid_indices[0];
                let mut idx_b = valid_indices[1];
                if nv == 3 {
                    let mut best = [valid_indices[0], valid_indices[1], valid_indices[2]];
                    best.sort_by(|&x, &y| {
                        dists[y][p].cmp(&dists[x][p]).then_with(|| {
                            ordered[y].2.coherence[p].total_cmp(&ordered[x].2.coherence[p])
                        })
                    });
                    idx_a = best[0];
                    idx_b = best[1];
                    // Keep canonical order (idx_a < idx_b) so seam weights are strictly symmetric.
                    if idx_a > idx_b {
                        std::mem::swap(&mut idx_a, &mut idx_b);
                    }
                }

                let pa = ordered[idx_a].2;
                let pb = ordered[idx_b].2;
                let prim_a = aligned_ok[idx_a] && is_primary_cc(pa.conn_comp.as_deref(), p);
                let prim_b = aligned_ok[idx_b] && is_primary_cc(pb.conn_comp.as_deref(), p);
                let (wa, wb) = seam_pair_weights(
                    dists[idx_a][p],
                    dists[idx_b][p],
                    pa.coherence[p],
                    pb.coherence[p],
                    prim_a,
                    prim_b,
                    cfg.blend_mode,
                );

                let ua = if pa.unwrapped_phase[p].is_finite() {
                    (pa.unwrapped_phase[p] as f64 - shifts_rad[idx_a]) as f32
                } else {
                    f32::NAN
                };
                let ub = if pb.unwrapped_phase[p].is_finite() {
                    (pb.unwrapped_phase[p] as f64 - shifts_rad[idx_b]) as f32
                } else {
                    f32::NAN
                };
                let u_merged = blend_scalar(ua, ub, wa, wb);
                unw[c] = u_merged;
                los[c] = if u_merged.is_finite() {
                    phase_to_los_mm(u_merged as f64, wavelength_m) as f32
                } else {
                    f32::NAN
                };
                wrap[c] = blend_wrapped_phase(pa.wrapped_phase[p], pb.wrapped_phase[p], wa, wb);
                coh[c] = blend_scalar(pa.coherence[p], pb.coherence[p], wa, wb);
                if has_dem {
                    let da = pa.dem_hae_m.as_deref().map(|a| a[p]).unwrap_or(f32::NAN);
                    let db = pb.dem_hae_m.as_deref().map(|a| a[p]).unwrap_or(f32::NAN);
                    dem_h[c] = blend_scalar(da, db, wa, wb);
                }
                if has_theta {
                    let ta = pa.lv_theta_rad.as_deref().map(|a| a[p]).unwrap_or(f32::NAN);
                    let tb = pb.lv_theta_rad.as_deref().map(|a| a[p]).unwrap_or(f32::NAN);
                    lv_theta[c] = blend_scalar(ta, tb, wa, wb);
                }
                if has_phi {
                    let fa = pa.lv_phi_rad.as_deref().map(|a| a[p]).unwrap_or(f32::NAN);
                    let fb = pb.lv_phi_rad.as_deref().map(|a| a[p]).unwrap_or(f32::NAN);
                    lv_phi[c] = blend_wrapped_phase(fa, fb, wa, wb);
                }
                if has_cc {
                    if prim_a || prim_b {
                        cc[c] = 1;
                    } else {
                        let (dom_i, dom_p) = if wa >= wb { (idx_a, pa) } else { (idx_b, pb) };
                        let raw_lbl = dom_p.conn_comp.as_deref().map(|a| a[p]).unwrap_or(0);
                        cc[c] = if raw_lbl == 0 {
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
    let dem_fallback_ratio = ordered
        .iter()
        .map(|(_, _, p)| p.dem_fallback_ratio)
        .sum::<f64>()
        / (n_sw as f64);

    let merged = GeocodedProduct {
        width: w,
        height: h,
        west_deg: first_prod.west_deg,
        south_deg: first_prod.south_deg,
        east_deg: first_prod.east_deg,
        north_deg: first_prod.north_deg,
        resolution_deg: first_prod.resolution_deg,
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
        subswaths: ordered.iter().map(|(_, n, _)| (*n).to_string()).collect(),
        blend_mode: cfg.blend_mode,
        allow_subcycle_bias: cfg.allow_subcycle_bias,
        seams,
        merged_valid_pixel_ratio: valid_pixel_ratio,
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
    let mut ref_meta: Option<(String, String, String)> = None;

    for (_rank, sw_name, pairs) in &ordered_sw {
        let mut sw_m_bboxes = Vec::with_capacity(pairs.len());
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
            if let Some((ref plat, ref pol, ref pass)) = ref_meta {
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
            } else {
                ref_meta = Some((
                    v.master_meta.platform.as_str().to_string(),
                    v.master_meta.polarization.as_str().to_string(),
                    v.master_meta.pass_direction.as_str().to_string(),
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

/// Runs pure-Rust multi-subswath (`IW1+IW2+IW3`) TOPS D-InSAR sequentially per subswath
/// (dropping full-resolution complex arrays between subswaths to keep peak RSS bounded),
/// geocodes onto one shared union `TargetGrid`, merges via anchor-outward integer-cycle
/// alignment, and atomically commits GeoTIFFs, MapLibre overlays, previews, QC manifest,
/// and optional MintPy `prep_hyp3`-compatible outputs.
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

    // Gather all burst bboxes and validate DEM once for shared reuse across subswaths.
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

    // Run each subswath sequentially, releasing full-res complex arrays after each finishes.
    let n_sw = ordered_sw.len();
    let mut geocoded_list: Vec<(String, GeocodedProduct)> = Vec::with_capacity(n_sw);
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
    let mut rg_off_sum = 0.0f64;
    let mut az_off_sum = 0.0f64;
    let mut lut_res_max = 0.0f64;
    let mut dem_cov_sum = 0.0f64;
    let mut gold_alpha_sum = 0.0f64;
    let mut total_bursts = 0usize;
    let mut rep_esd_qc = None;
    let mut rep_unwrap_method = req.unwrap.method;
    let mut rep_unwrapper_name = "mcf".to_string();
    let mut rep_ref_latlon = [0.0f64, 0.0f64];
    let mut rep_coh_win = [
        req.coherence_window_range.unwrap_or(req.multilook_range),
        req.coherence_window_azimuth
            .unwrap_or(req.multilook_azimuth),
    ];

    let t_sw = Instant::now();
    for (idx, (_rank, sw_name, pairs)) in ordered_sw.into_iter().enumerate() {
        total_bursts += pairs.len();
        let base_frac = 0.08 + 0.68 * (idx as f64 / n_sw as f64);
        let span_frac = 0.68 / n_sw as f64;
        emit(
            "subswath",
            base_frac,
            &format!("Processing subswath {sw_name} ({}/{n_sw})", idx + 1),
        );
        let geo_cfg = GeocodeConfig {
            enabled: true,
            resolution_deg: req.geocode.resolution_deg,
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
            shared_dem.as_ref(),
            shared_subgrid.as_ref(),
            Some(&forward_cb),
        )?;
        dem_source = solved.dem_source;
        rep_coh_win = solved.coherence_window;
        rg_off_sum += solved.mean_range_offset_px;
        az_off_sum += solved.mean_azimuth_offset_px;
        lut_res_max = lut_res_max.max(solved.coreg_lut_max_residual_px);
        dem_cov_sum += solved.dem_coverage_ratio;
        gold_alpha_sum += solved.goldstein_mean_alpha;
        for w in solved.warnings {
            if !all_warnings.contains(&w) {
                all_warnings.push(w);
            }
        }
        if let Some(eqc) = solved.esd_qc {
            if sw_name == "IW2" || rep_esd_qc.is_none() {
                rep_esd_qc = Some(eqc);
            }
        }
        if let Some(uqc) = solved.unwrap_qc {
            if sw_name == "IW2" || rep_meta.is_none() {
                rep_unwrap_method = uqc.unwrap_method;
                rep_unwrapper_name = uqc.unwrapper;
                rep_ref_latlon = uqc.reference_latlon;
            }
        }
        if sw_name == "IW2" || rep_meta.is_none() {
            rep_meta = Some(solved.master_meta);
            rep_sec_meta = Some(solved.secondary_meta);
            rep_orbit = Some(solved.master_orbit);
            rep_sec_orbit = Some(solved.secondary_orbit);
        }
        geocoded_list.push((sw_name, solved.geocoded));
    }
    stage_ms.insert("subswaths".to_string(), t_sw.elapsed().as_millis() as u64);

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
        "Aligning and blending cross-subswath seams (anchor-outward)",
    );
    let t_merge = Instant::now();
    let refs: Vec<(&str, &GeocodedProduct)> =
        geocoded_list.iter().map(|(n, p)| (n.as_str(), p)).collect();
    let (merged_geo, merge_qc) = merge_geocoded_subswaths(&refs, wavelength_m, &req.merge)?;
    drop(refs);
    drop(geocoded_list);
    for w in &merge_qc.warnings {
        if !all_warnings.contains(w) {
            all_warnings.push(w.clone());
        }
    }
    stage_ms.insert(
        "merge_subswaths".to_string(),
        t_merge.elapsed().as_millis() as u64,
    );

    // Compute aggregate statistics on merged WGS84 rasters.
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

    let mut los_valid: Vec<f32> = merged_geo
        .los_displacement_mm
        .iter()
        .copied()
        .filter(|v| v.is_finite())
        .collect();
    let (los_min_mm, los_max_mm, los_mean_mm, los_p98_abs_mm) = if los_valid.is_empty() {
        (0.0, 0.0, 0.0, 1.0)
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
        let p98 = percentile_abs(&los_valid, 0.98).max(1.0);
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
    write_mercator_overlay_pngs(sdir, &merged_geo, los_p98_abs_mm)?;

    // Also mirror canonical WGS84 Float32 TIFF names so every downstream consumer works seamlessly.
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

    let clip_rad = (los_p98_abs_mm * (4.0 * PI) / (1000.0 * wavelength_m)).max(1.0);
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
        los_p98_abs_mm,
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
        dem_coverage_ratio: dem_cov_sum / (n_sw as f64),
        mean_range_offset_px: rg_off_sum / (n_sw as f64),
        mean_azimuth_offset_px: az_off_sum / (n_sw as f64),
        coreg_lut_max_residual_px: lut_res_max,
        warnings: all_warnings,
        valid_pixel_ratio: merged_geo.valid_pixel_ratio,
        mean_coherence,
        median_coherence,
        p90_coherence,
        goldstein_enabled: req.goldstein.enabled,
        goldstein_mean_alpha: gold_alpha_sum / (n_sw as f64),
        unwrap_qc: Some(UnwrapQcReport {
            unwrapper: rep_unwrapper_name,
            unwrap_method: rep_unwrap_method,
            unwrapped_valid_ratio,
            residue_count: 0,
            residue_density: 0.0,
            connected_components: cc_max,
            main_component_ratio,
            re_wrapped_rmse_rad: 0.0,
            reference_pixel: [0, 0],
            reference_latlon: rep_ref_latlon,
            los_min_mm,
            los_max_mm,
            los_mean_mm,
            los_p98_abs_mm,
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
