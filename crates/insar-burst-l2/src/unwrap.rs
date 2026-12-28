use std::cmp::Reverse;
use std::collections::{BinaryHeap, VecDeque};
use std::f64::consts::PI;

use serde::{Deserialize, Serialize};

use crate::error::BurstL2Error;

const TWO_PI: f64 = 2.0 * PI;
const QUALITY_QUANT: f64 = 1_000_000.0;
const DEFAULT_MCF_TILE_SIZE: usize = 512;
const DEFAULT_MCF_MAX_ITERS_PER_TILE: usize = 250_000;

fn default_mcf_tile_size() -> usize {
    DEFAULT_MCF_TILE_SIZE
}

fn default_mcf_max_iters_per_tile() -> usize {
    DEFAULT_MCF_MAX_ITERS_PER_TILE
}

/// Selectable 2D phase unwrapping algorithm.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnwrapMethod {
    /// Deterministic Costantini (1998) dual-graph Minimum Cost Flow solver (default).
    #[default]
    Mcf,
    /// Deterministic Quality-Guided Flood-Fill solver.
    QualityGuided,
}

impl UnwrapMethod {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Mcf => "mcf",
            Self::QualityGuided => "quality_guided",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, BurstL2Error> {
        match raw.trim() {
            "mcf" => Ok(Self::Mcf),
            "quality_guided" => Ok(Self::QualityGuided),
            other => Err(BurstL2Error::InvalidRequest(format!(
                "invalid unwrap_method '{other}', expected 'mcf' or 'quality_guided'"
            ))),
        }
    }
}

/// Configuration for 2D phase unwrapping.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct UnwrapConfig {
    pub coherence_threshold: f64,
    pub min_component_pixels: usize,
    pub keep_secondary_components: bool,
    pub reference_pixel: Option<[usize; 2]>,
    #[serde(default)]
    pub method: UnwrapMethod,
    #[serde(default = "default_mcf_tile_size")]
    pub mcf_tile_size: usize,
    #[serde(default = "default_mcf_max_iters_per_tile")]
    pub mcf_max_iters_per_tile: usize,
}

impl Default for UnwrapConfig {
    fn default() -> Self {
        Self {
            coherence_threshold: 0.25,
            min_component_pixels: 64,
            keep_secondary_components: true,
            reference_pixel: None,
            method: UnwrapMethod::Mcf,
            mcf_tile_size: DEFAULT_MCF_TILE_SIZE,
            mcf_max_iters_per_tile: DEFAULT_MCF_MAX_ITERS_PER_TILE,
        }
    }
}

impl UnwrapConfig {
    pub fn validate(&self) -> Result<(), BurstL2Error> {
        if !self.coherence_threshold.is_finite() || !(0.0..=1.0).contains(&self.coherence_threshold)
        {
            return Err(BurstL2Error::InvalidRequest(format!(
                "unwrap coherence_threshold must be finite in [0.0, 1.0], got {}",
                self.coherence_threshold
            )));
        }
        if self.min_component_pixels == 0 {
            return Err(BurstL2Error::InvalidRequest(
                "unwrap min_component_pixels must be >= 1".to_string(),
            ));
        }
        if self.mcf_tile_size < 64 {
            return Err(BurstL2Error::InvalidRequest(format!(
                "unwrap mcf_tile_size must be >= 64, got {}",
                self.mcf_tile_size
            )));
        }
        if self.mcf_max_iters_per_tile == 0 {
            return Err(BurstL2Error::InvalidRequest(
                "unwrap mcf_max_iters_per_tile must be >= 1".to_string(),
            ));
        }
        Ok(())
    }
}

/// Dispatches 2D phase unwrapping according to `cfg.method`.
///
/// Returns `(product, unwrapper_name, optional_warning)`. When `UnwrapMethod::Mcf`
/// exhausts its augmentation budget or fails closure verification, it safely
/// falls back to `QualityGuidedUnwrapper` and returns `Some("MCF_FALLBACK_TO_QGFF")`.
pub fn unwrap_phase_2d(
    width: usize,
    height: usize,
    wrapped_phase: &[f32],
    coherence: &[f32],
    wavelength_m: f64,
    cfg: &UnwrapConfig,
) -> Result<(UnwrapProduct, &'static str, Option<String>), BurstL2Error> {
    cfg.validate()?;
    match cfg.method {
        UnwrapMethod::QualityGuided => {
            let unwrapper = QualityGuidedUnwrapper;
            let prod =
                unwrapper.unwrap_2d(width, height, wrapped_phase, coherence, wavelength_m, cfg)?;
            Ok((prod, unwrapper.name(), None))
        }
        UnwrapMethod::Mcf => {
            let mcf = crate::mcf::McfUnwrapper::new(crate::mcf::McfConfig::from_unwrap_config(cfg));
            let (prod, warn) = mcf.unwrap_with_warning(
                width,
                height,
                wrapped_phase,
                coherence,
                wavelength_m,
                cfg,
            )?;
            let name = if warn.is_some() {
                QualityGuidedUnwrapper.name()
            } else {
                mcf.name()
            };
            Ok((prod, name, warn))
        }
    }
}

/// Quantitative quality report for the phase unwrapping stage.
#[derive(Debug, Clone, Serialize)]
pub struct UnwrapQcReport {
    pub unwrapper: String,
    pub unwrap_method: UnwrapMethod,
    pub unwrapped_valid_ratio: f64,
    pub residue_count: u64,
    pub residue_density: f64,
    pub connected_components: usize,
    pub main_component_ratio: f64,
    pub re_wrapped_rmse_rad: f64,
    pub reference_pixel: [usize; 2],
    pub reference_latlon: [f64; 2],
    #[serde(default)]
    pub reference_wrapped_phase_rad: f64,
    pub los_min_mm: f64,
    pub los_max_mm: f64,
    pub los_mean_mm: f64,
    pub los_p98_abs_mm: f64,
    #[serde(default)]
    pub los_robust_clip_abs_mm: f64,
}

impl<'de> Deserialize<'de> for UnwrapQcReport {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct RawUnwrapQcReport {
            unwrapper: String,
            #[serde(default)]
            unwrap_method: Option<UnwrapMethod>,
            unwrapped_valid_ratio: f64,
            residue_count: u64,
            residue_density: f64,
            connected_components: usize,
            main_component_ratio: f64,
            re_wrapped_rmse_rad: f64,
            reference_pixel: [usize; 2],
            reference_latlon: [f64; 2],
            #[serde(default)]
            reference_wrapped_phase_rad: f64,
            los_min_mm: f64,
            los_max_mm: f64,
            los_mean_mm: f64,
            los_p98_abs_mm: f64,
            #[serde(default)]
            los_robust_clip_abs_mm: Option<f64>,
        }
        let raw = RawUnwrapQcReport::deserialize(deserializer)?;
        let unwrap_method = match raw.unwrap_method {
            Some(m) => m,
            None if raw.unwrapper == "rust_costantini_mcf" => UnwrapMethod::Mcf,
            // Legacy pre-Slice-3A reports without `unwrap_method` were produced by QGFF.
            None => UnwrapMethod::QualityGuided,
        };
        let los_robust_clip_abs_mm = raw
            .los_robust_clip_abs_mm
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or_else(|| {
                raw.los_p98_abs_mm
                    .max(insar_colormap::NOISE_FLOOR_DISPLACEMENT_MM)
            });
        Ok(Self {
            unwrapper: raw.unwrapper,
            unwrap_method,
            unwrapped_valid_ratio: raw.unwrapped_valid_ratio,
            residue_count: raw.residue_count,
            residue_density: raw.residue_density,
            connected_components: raw.connected_components,
            main_component_ratio: raw.main_component_ratio,
            re_wrapped_rmse_rad: raw.re_wrapped_rmse_rad,
            reference_pixel: raw.reference_pixel,
            reference_latlon: raw.reference_latlon,
            reference_wrapped_phase_rad: raw.reference_wrapped_phase_rad,
            los_min_mm: raw.los_min_mm,
            los_max_mm: raw.los_max_mm,
            los_mean_mm: raw.los_mean_mm,
            los_p98_abs_mm: raw.los_p98_abs_mm,
            los_robust_clip_abs_mm,
        })
    }
}

/// Output arrays and metrics produced by `PhaseUnwrapper::unwrap_2d`.
pub struct UnwrapProduct {
    pub unwrapped_phase: Vec<f32>,
    pub los_displacement_mm: Vec<f32>,
    pub conn_comp: Vec<u32>,
    pub reference_pixel: [usize; 2],
    pub reference_wrapped_phase_rad: f64,
    pub residue_count: u64,
    pub residue_density: f64,
    pub connected_components: usize,
    pub main_component_ratio: f64,
    pub unwrapped_valid_ratio: f64,
    pub re_wrapped_rmse_rad: f64,
    pub los_min_mm: f64,
    pub los_max_mm: f64,
    pub los_mean_mm: f64,
    pub los_p98_abs_mm: f64,
    pub los_robust_clip_abs_mm: f64,
}

/// Compute the signal-aware robust LOS displacement clip bound (mm) via
/// `insar_colormap::estimate_robust_insar_bounds(..., BoundsKind::DisplacementMm)`.
/// Enforces the `2.0 mm` physical noise floor, protects localized subsidence centers
/// from global `p98` clipping, and caps uniform ramps at `p99.9`.
pub fn estimate_los_robust_clip_abs_mm(los_vals_mm: &[f32]) -> f64 {
    let samples: Vec<f64> = los_vals_mm
        .iter()
        .copied()
        .filter(|v| v.is_finite())
        .map(|v| v as f64)
        .collect();
    insar_colormap::estimate_robust_insar_bounds(
        &samples,
        insar_colormap::BoundsKind::DisplacementMm,
    )
    .vabs_auto
}

/// Trait allowing pluggable 2D phase unwrappers while keeping pure-Rust QGFF as default.
pub trait PhaseUnwrapper: Send + Sync {
    fn name(&self) -> &'static str;
    fn unwrap_2d(
        &self,
        width: usize,
        height: usize,
        wrapped_phase: &[f32],
        coherence: &[f32],
        wavelength_m: f64,
        cfg: &UnwrapConfig,
    ) -> Result<UnwrapProduct, BurstL2Error>;
}

/// Pure-Rust deterministic Quality-Guided Flood-Fill (QGFF) 2D phase unwrapper.
#[derive(Debug, Default, Clone, Copy)]
pub struct QualityGuidedUnwrapper;

/// Principal-value wrapping operator mapping any angle in radians into `(-pi, +pi]`.
#[inline]
pub fn wrap_principal(delta: f64) -> f64 {
    let w = (delta + PI).rem_euclid(TWO_PI) - PI;
    if w <= -PI {
        w + TWO_PI
    } else {
        w
    }
}

/// Converts unwrapped interferometric phase (radians) to MintPy-aligned LOS displacement (mm).
///
/// Sign convention:
/// - Ground moves away from radar (subsidence): `delta_r > 0 -> phi_unw > 0 -> d_los_mm < 0`.
/// - Ground moves toward radar (uplift): `delta_r < 0 -> phi_unw < 0 -> d_los_mm > 0`.
#[inline]
pub fn phase_to_los_mm(phi_unw_rad: f64, wavelength_m: f64) -> f64 {
    -(1000.0 * wavelength_m / (4.0 * PI)) * phi_unw_rad
}

impl PhaseUnwrapper for QualityGuidedUnwrapper {
    fn name(&self) -> &'static str {
        "rust_quality_guided_flood_fill"
    }

    fn unwrap_2d(
        &self,
        width: usize,
        height: usize,
        wrapped_phase: &[f32],
        coherence: &[f32],
        wavelength_m: f64,
        cfg: &UnwrapConfig,
    ) -> Result<UnwrapProduct, BurstL2Error> {
        cfg.validate()?;
        if !wavelength_m.is_finite() || wavelength_m <= 0.0 {
            return Err(BurstL2Error::InvalidRequest(format!(
                "wavelength_m must be finite and > 0, got {wavelength_m}"
            )));
        }
        let total = width
            .checked_mul(height)
            .ok_or_else(|| BurstL2Error::ArithmeticOverflow("unwrap grid size".to_string()))?;
        if wrapped_phase.len() != total || coherence.len() != total {
            return Err(BurstL2Error::InvalidRequest(
                "unwrap buffers must match width * height".to_string(),
            ));
        }

        // 1. Original valid interferogram pixel count + thresholded unwrapping mask.
        let mut orig_valid_count = 0usize;
        let mut mask = vec![false; total];
        for i in 0..total {
            let p = wrapped_phase[i];
            let c = coherence[i];
            if p.is_finite() {
                orig_valid_count += 1;
                if c.is_finite() && (c as f64) >= cfg.coherence_threshold {
                    mask[i] = true;
                }
            }
        }

        // 2. 2x2 closed-loop residue detection + 3x3 cluster mask.
        let mut residue_adj = vec![false; total];
        let mut residue_cell = vec![false; total];
        let mut residue_count = 0u64;
        let mut valid_2x2_cells = 0u64;
        if width >= 2 && height >= 2 {
            for r in 0..(height - 1) {
                for c in 0..(width - 1) {
                    let i00 = r * width + c;
                    let i01 = i00 + 1;
                    let i10 = i00 + width;
                    let i11 = i10 + 1;
                    let p00 = wrapped_phase[i00];
                    let p01 = wrapped_phase[i01];
                    let p10 = wrapped_phase[i10];
                    let p11 = wrapped_phase[i11];
                    if !(p00.is_finite() && p01.is_finite() && p10.is_finite() && p11.is_finite()) {
                        continue;
                    }
                    valid_2x2_cells += 1;
                    let loop_sum = wrap_principal((p01 as f64) - (p00 as f64))
                        + wrap_principal((p11 as f64) - (p01 as f64))
                        + wrap_principal((p10 as f64) - (p11 as f64))
                        + wrap_principal((p00 as f64) - (p10 as f64));
                    if loop_sum.abs() > PI {
                        residue_count += 1;
                        residue_cell[i00] = true;
                        residue_adj[i00] = true;
                        residue_adj[i01] = true;
                        residue_adj[i10] = true;
                        residue_adj[i11] = true;
                    }
                }
            }
        }
        let residue_density = if valid_2x2_cells > 0 {
            residue_count as f64 / (valid_2x2_cells as f64)
        } else {
            0.0
        };

        // Sever spurious noisy bridges across open water / steep layover by masking out
        // pixels inside dense 3x3 residue clusters with low-to-moderate coherence.
        let cluster_coh_cap = (cfg.coherence_threshold + 0.15).min(0.45);
        for r in 0..height {
            let r0 = r.saturating_sub(1);
            let r1 = (r + 1).min(height.saturating_sub(1));
            for c in 0..width {
                let idx = r * width + c;
                if !mask[idx] || (coherence[idx] as f64) >= cluster_coh_cap {
                    continue;
                }
                let c0 = c.saturating_sub(1);
                let c1 = (c + 1).min(width.saturating_sub(1));
                let mut local_res_3x3 = 0u8;
                'count: for rr in r0..=r1 {
                    let row_off = rr * width;
                    for cc in c0..=c1 {
                        if residue_cell[row_off + cc] {
                            local_res_3x3 = local_res_3x3.saturating_add(1);
                            if local_res_3x3 >= 2 {
                                mask[idx] = false;
                                break 'count;
                            }
                        }
                    }
                }
            }
        }

        // 3. Composite quality map: coherence * exp(-PDV / 1.5) * residue-neighbor penalty.
        let mut dx_wrap = vec![f32::NAN; total];
        let mut dy_wrap = vec![f32::NAN; total];
        for r in 0..height {
            let row = r * width;
            for c in 0..width {
                let idx = row + c;
                let p = wrapped_phase[idx];
                if !p.is_finite() {
                    continue;
                }
                if c + 1 < width {
                    let pn = wrapped_phase[idx + 1];
                    if pn.is_finite() {
                        dx_wrap[idx] = wrap_principal((pn as f64) - (p as f64)) as f32;
                    }
                }
                if r + 1 < height {
                    let pn = wrapped_phase[idx + width];
                    if pn.is_finite() {
                        dy_wrap[idx] = wrap_principal((pn as f64) - (p as f64)) as f32;
                    }
                }
            }
        }

        let mut quality = vec![0.0f32; total];
        for r in 0..height {
            let r0 = r.saturating_sub(1);
            let r1 = (r + 1).min(height.saturating_sub(1));
            for c in 0..width {
                let idx = r * width + c;
                if !mask[idx] {
                    continue;
                }
                let c0 = c.saturating_sub(1);
                let c1 = (c + 1).min(width.saturating_sub(1));
                let mut sum_x = 0.0f64;
                let mut sum_x2 = 0.0f64;
                let mut nx = 0usize;
                let mut sum_y = 0.0f64;
                let mut sum_y2 = 0.0f64;
                let mut ny = 0usize;
                for rr in r0..=r1 {
                    for cc in c0..=c1 {
                        let ii = rr * width + cc;
                        let gx = dx_wrap[ii];
                        if gx.is_finite() {
                            let v = gx as f64;
                            sum_x += v;
                            sum_x2 += v * v;
                            nx += 1;
                        }
                        let gy = dy_wrap[ii];
                        if gy.is_finite() {
                            let v = gy as f64;
                            sum_y += v;
                            sum_y2 += v * v;
                            ny += 1;
                        }
                    }
                }
                let var_x = if nx > 1 {
                    let m = sum_x / (nx as f64);
                    (sum_x2 / (nx as f64) - m * m).max(0.0)
                } else {
                    0.0
                };
                let var_y = if ny > 1 {
                    let m = sum_y / (ny as f64);
                    (sum_y2 / (ny as f64) - m * m).max(0.0)
                } else {
                    0.0
                };
                let pdv = (var_x + var_y).sqrt();
                let res_pen = if residue_adj[idx] { 0.05 } else { 1.0 };
                let coh_val = (coherence[idx] as f64).clamp(0.0, 1.0);
                quality[idx] = (coh_val * (-pdv / 1.5).exp() * res_pen).clamp(0.0, 1.0) as f32;
            }
        }

        // 4. 4-neighbor connected components filtering out tiny noisy islands.
        let mut raw_comp = vec![0u32; total];
        let mut comp_sizes: Vec<usize> = vec![0]; // 1-indexed
        let mut queue = VecDeque::new();
        for start in 0..total {
            if !mask[start] || raw_comp[start] != 0 {
                continue;
            }
            let cid = u32::try_from(comp_sizes.len())
                .map_err(|_| BurstL2Error::ArithmeticOverflow("component ID".to_string()))?;
            raw_comp[start] = cid;
            queue.clear();
            queue.push_back(start);
            let mut size = 0usize;
            while let Some(u) = queue.pop_front() {
                size += 1;
                let r = u / width;
                let c = u % width;
                if r > 0 {
                    let v = u - width;
                    if mask[v] && raw_comp[v] == 0 {
                        raw_comp[v] = cid;
                        queue.push_back(v);
                    }
                }
                if r + 1 < height {
                    let v = u + width;
                    if mask[v] && raw_comp[v] == 0 {
                        raw_comp[v] = cid;
                        queue.push_back(v);
                    }
                }
                if c > 0 {
                    let v = u - 1;
                    if mask[v] && raw_comp[v] == 0 {
                        raw_comp[v] = cid;
                        queue.push_back(v);
                    }
                }
                if c + 1 < width {
                    let v = u + 1;
                    if mask[v] && raw_comp[v] == 0 {
                        raw_comp[v] = cid;
                        queue.push_back(v);
                    }
                }
            }
            comp_sizes.push(size);
        }

        // Keep components >= min_component_pixels, sorted descending by size so main = 1.
        let mut kept: Vec<(u32, usize)> = comp_sizes
            .iter()
            .enumerate()
            .skip(1)
            .filter_map(|(cid, &sz)| {
                if sz >= cfg.min_component_pixels {
                    Some((cid as u32, sz))
                } else {
                    None
                }
            })
            .collect();
        kept.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

        let mut remap = vec![0u32; comp_sizes.len()];
        for (new_idx, &(old_cid, _)) in kept.iter().enumerate() {
            let new_id = (new_idx + 1) as u32;
            if new_id == 1 || cfg.keep_secondary_components {
                remap[old_cid as usize] = new_id;
            }
        }

        let mut conn_comp = vec![0u32; total];
        for i in 0..total {
            let old = raw_comp[i] as usize;
            if old > 0 {
                conn_comp[i] = remap[old];
            }
        }

        let active_comp_count = if cfg.keep_secondary_components {
            kept.len()
        } else {
            kept.len().min(1)
        };
        let main_comp_size = kept.first().map(|&(_, sz)| sz).unwrap_or(0);

        // 5. Quality-guided flood-fill unwrapping independently inside each kept component.
        let mut unwrapped_f64 = vec![f64::NAN; total];
        let mut visited = vec![false; total];
        let mut best_seed_by_comp: Vec<Option<(u32, usize)>> = vec![None; active_comp_count + 1];
        for i in 0..total {
            let cid = conn_comp[i] as usize;
            if cid == 0 || cid > active_comp_count {
                continue;
            }
            let r = i / width;
            let c = i % width;
            let is_interior = r > 0
                && r + 1 < height
                && c > 0
                && c + 1 < width
                && conn_comp[i - width] as usize == cid
                && conn_comp[i + width] as usize == cid
                && conn_comp[i - 1] as usize == cid
                && conn_comp[i + 1] as usize == cid;
            let q = (quality[i].clamp(0.0, 1.0) as f64 * QUALITY_QUANT) as u32;
            // Slightly prefer interior pixels at equal quality for safer seeding.
            let score = q.saturating_mul(2) + u32::from(is_interior);
            match best_seed_by_comp[cid] {
                None => best_seed_by_comp[cid] = Some((score, i)),
                Some((best_s, best_i)) => {
                    if score > best_s || (score == best_s && i < best_i) {
                        best_seed_by_comp[cid] = Some((score, i));
                    }
                }
            }
        }

        // Deterministic heap entry: (quality_key, Reverse(target_idx), source_idx).
        let mut heap: BinaryHeap<(u32, Reverse<usize>, usize)> = BinaryHeap::new();
        let mut reference_pixel = [0usize, 0usize];

        for (cid, seed_opt) in best_seed_by_comp
            .iter()
            .enumerate()
            .take(active_comp_count + 1)
            .skip(1)
        {
            let Some((_, seed)) = *seed_opt else {
                continue;
            };
            heap.clear();
            let q_seed = (quality[seed].clamp(0.0, 1.0) as f64 * QUALITY_QUANT) as u32;
            unwrapped_f64[seed] = wrapped_phase[seed] as f64;
            visited[seed] = true;

            let push_neighbors =
                |u: usize,
                 conn_comp: &[u32],
                 visited: &[bool],
                 quality: &[f32],
                 heap: &mut BinaryHeap<(u32, Reverse<usize>, usize)>| {
                    let r = u / width;
                    let c = u % width;
                    let qu = (quality[u].clamp(0.0, 1.0) as f64 * QUALITY_QUANT) as u32;
                    let mut try_push = |v: usize| {
                        if !visited[v] && conn_comp[v] as usize == cid {
                            let qv = (quality[v].clamp(0.0, 1.0) as f64 * QUALITY_QUANT) as u32;
                            // Bottleneck edge quality prevents leaking across weak noisy bridges.
                            let q_edge = qu.min(qv);
                            heap.push((q_edge, Reverse(v), u));
                        }
                    };
                    if r > 0 {
                        try_push(u - width);
                    }
                    if r + 1 < height {
                        try_push(u + width);
                    }
                    if c > 0 {
                        try_push(u - 1);
                    }
                    if c + 1 < width {
                        try_push(u + 1);
                    }
                };

            let _ = q_seed;
            push_neighbors(seed, &conn_comp, &visited, &quality, &mut heap);
            while let Some((_, Reverse(v), u)) = heap.pop() {
                if visited[v] {
                    continue;
                }
                visited[v] = true;
                let diff = wrap_principal((wrapped_phase[v] as f64) - (wrapped_phase[u] as f64));
                unwrapped_f64[v] = unwrapped_f64[u] + diff;
                push_neighbors(v, &conn_comp, &visited, &quality, &mut heap);
            }

            // Reference zeroing inside each component.
            let ref_idx = if cid == 1 {
                if let Some([rl, rs]) = cfg.reference_pixel {
                    if rl < height && rs < width && conn_comp[rl * width + rs] == 1 {
                        rl * width + rs
                    } else {
                        seed
                    }
                } else {
                    seed
                }
            } else {
                seed
            };
            if cid == 1 {
                reference_pixel = [ref_idx / width, ref_idx % width];
            }
            let ref_val = unwrapped_f64[ref_idx];
            if ref_val.is_finite() {
                for i in 0..total {
                    if conn_comp[i] as usize == cid && unwrapped_f64[i].is_finite() {
                        unwrapped_f64[i] -= ref_val;
                    }
                }
            }
        }

        // 6. Compute exact re-wrap consistency RMSE & MintPy-aligned LOS displacement (mm).
        let mut unwrapped_phase = vec![f32::NAN; total];
        let mut los_displacement_mm = vec![f32::NAN; total];
        let mut rewrap_sq_sum = 0.0f64;
        let mut unw_count = 0usize;
        let mut los_vals: Vec<f32> = Vec::new();
        let mut los_sum = 0.0f64;
        let mut los_min = f64::INFINITY;
        let mut los_max = f64::NEG_INFINITY;

        // Re-wrap error is checked relative to each component's reference zero offset.
        // Because `wrap_principal(phi_unw[i] - phi_wrap[i])` is constant (mod 2pi) within a
        // component equal to `-wrap_principal(phi_wrap[ref])`, measure relative to component seed!
        let mut comp_ref_wrap = vec![0.0f64; active_comp_count + 1];
        for cid in 1..=active_comp_count {
            let ref_idx = if cid == 1 {
                reference_pixel[0] * width + reference_pixel[1]
            } else if let Some((_, s)) = best_seed_by_comp[cid] {
                s
            } else {
                continue;
            };
            comp_ref_wrap[cid] = wrapped_phase[ref_idx] as f64;
        }

        for i in 0..total {
            let u = unwrapped_f64[i];
            if !u.is_finite() {
                continue;
            }
            let cid = conn_comp[i] as usize;
            let err = wrap_principal(u - ((wrapped_phase[i] as f64) - comp_ref_wrap[cid]));
            rewrap_sq_sum += err * err;

            unwrapped_phase[i] = u as f32;
            let los = phase_to_los_mm(u, wavelength_m);
            los_displacement_mm[i] = los as f32;
            los_vals.push(los as f32);
            los_sum += los;
            if los < los_min {
                los_min = los;
            }
            if los > los_max {
                los_max = los;
            }
            unw_count += 1;
        }

        let re_wrapped_rmse_rad = if unw_count > 0 {
            (rewrap_sq_sum / (unw_count as f64)).sqrt()
        } else {
            0.0
        };
        let unwrapped_valid_ratio = if orig_valid_count > 0 {
            unw_count as f64 / (orig_valid_count as f64)
        } else {
            0.0
        };
        let main_component_ratio = if orig_valid_count > 0 {
            main_comp_size as f64 / (orig_valid_count as f64)
        } else {
            0.0
        };

        let (los_min_mm, los_max_mm, los_mean_mm, los_p98_abs_mm) = if los_vals.is_empty() {
            (0.0, 0.0, 0.0, 0.0)
        } else {
            let mut abs_vals: Vec<f32> = los_vals.iter().map(|v| v.abs()).collect();
            abs_vals.sort_by(|a, b| a.total_cmp(b));
            let p98_idx = ((abs_vals.len() - 1) as f64 * 0.98).round() as usize;
            let p98 = abs_vals[p98_idx.min(abs_vals.len() - 1)] as f64;
            (los_min, los_max, los_sum / (los_vals.len() as f64), p98)
        };
        let los_robust_clip_abs_mm = estimate_los_robust_clip_abs_mm(&los_vals);

        Ok(UnwrapProduct {
            unwrapped_phase,
            los_displacement_mm,
            conn_comp,
            reference_pixel,
            reference_wrapped_phase_rad: comp_ref_wrap.get(1).copied().unwrap_or(0.0),
            residue_count,
            residue_density,
            connected_components: active_comp_count,
            main_component_ratio,
            unwrapped_valid_ratio,
            re_wrapped_rmse_rad,
            los_min_mm,
            los_max_mm,
            los_mean_mm,
            los_p98_abs_mm,
            los_robust_clip_abs_mm,
        })
    }
}

#[cfg(test)]
mod robust_bounds_tests {
    use super::estimate_los_robust_clip_abs_mm;

    #[test]
    fn localized_subsidence_center_not_clipped_by_p98() {
        // 95% stable background (+/-0.5 mm) + 5% localized subsidence cone (-10..-80 mm, peak -80 mm).
        let mut vals = Vec::with_capacity(2000);
        for i in 0..1900 {
            vals.push(((i as f32) * 0.37).sin() * 0.5);
        }
        for i in 0..100 {
            let t = i as f32 / 99.0;
            vals.push(-(10.0 + 70.0 * t * t));
        }
        let mut abs_sorted: Vec<f32> = vals.iter().map(|v| v.abs()).collect();
        abs_sorted.sort_by(|a, b| a.total_cmp(b));
        let naive_p98 = abs_sorted[((abs_sorted.len() - 1) as f64 * 0.98).round() as usize] as f64;
        let robust_clip = estimate_los_robust_clip_abs_mm(&vals);
        assert!(
            robust_clip > naive_p98,
            "robust_clip ({robust_clip}) should protect localized subsidence center better than naive p98 ({naive_p98})"
        );
        assert!(
            robust_clip >= 70.0,
            "localized subsidence peak (-80 mm) must not be clipped below 70 mm, got {robust_clip}"
        );
    }

    #[test]
    fn micro_noise_enforces_two_mm_floor() {
        let noise: Vec<f32> = (0..1000)
            .map(|i| ((i as f32) * 0.21).sin() * 0.25)
            .collect();
        let robust_clip = estimate_los_robust_clip_abs_mm(&noise);
        assert!(
            robust_clip >= 2.0,
            "micro-noise clip must respect 2.0 mm physical floor, got {robust_clip}"
        );
        assert!((robust_clip - 2.0).abs() < 1e-6);
    }
}
