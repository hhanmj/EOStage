//! Pure-Rust deterministic Costantini (1998) dual-graph Minimum Cost Flow (MCF)
//! 2D phase unwrapper.
//!
//! Solves the L1 integer ambiguity problem on a regular wrapped phase grid by
//! minimizing the coherence/PDV/residue-density weighted sum of 2pi cycle jumps
//! subject to exact clockwise 2x2 loop conservation:
//!
//! ```text
//! k^x[r,c] + k^y[r,c+1] - k^x[r+1,c] - k^y[r,c] = -R[r,c]
//! ```
//!
//! Uses a deterministic multi-stage solver with zero `HashMap`/`HashSet`
//! iteration and compact implicit 4-neighbor dual arrays:
//! 0. Wave-front complex-phasor NaN hole-filling (`inpaint_nan_phase_bfs`) so
//!    Stokes' theorem holds globally across formerly-NaN voids (while keeping
//!    `cost = 1` and masking originally-NaN pixels back to NaN in output).
//! 1. Row-major local dipole pre-cancellation (d=1, then d=2 where coh < 0.35),
//!    plus linear-time spanning-forest neutralization strictly inside `cost == 1`
//!    low-coherence pockets (draining outer-border-touching pockets straight to `E`).
//! 2. Exact implicit 4-neighbor Successive Shortest Augmenting Path (SSP) with
//!    Johnson potentials and early-stopping binary-heap Dijkstra (global solve
//!    for <= 12M dual nodes; parallel overlapping tiles + seam reconciliation
//!    for gigantic mosaics or explicit small `tile_size`).
//! 3. `f64` quality-priority BFS irrotational integration (uncut edges first)
//!    with automatic fallback to `QualityGuidedUnwrapper` if any budget cap is
//!    exceeded.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, VecDeque};
use std::f64::consts::PI;

use rayon::prelude::*;

use crate::error::BurstL2Error;
use crate::unwrap::{
    phase_to_los_mm, wrap_principal, PhaseUnwrapper, QualityGuidedUnwrapper, UnwrapConfig,
    UnwrapProduct,
};

const TWO_PI: f64 = 2.0 * PI;
const QUALITY_QUANT: f64 = 1_000_000.0;
const MAX_EDGE_COST: f64 = 20_000.0;
const DEFAULT_TILE_SIZE: usize = 512;
const DEFAULT_HALO: usize = 64;
const DEFAULT_MAX_AUG_PER_TILE: usize = 250_000;
const DEFAULT_MACRO_BLOCK: usize = 8;
const MAX_GLOBAL_DUAL_NODES: usize = 12_000_000;
const REWRAP_RMSE_LIMIT_RAD: f64 = 1e-12;
const UNUSED_EPOCH: u32 = 0;

/// Warning emitted when MCF exceeds its configured augmentation budget and falls
/// back safely to `QualityGuidedUnwrapper`.
pub const MCF_FALLBACK_WARNING: &str = "MCF_FALLBACK_TO_QGFF";

/// Tuning parameters for the Costantini MCF hybrid solver.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct McfConfig {
    pub tile_size: usize,
    pub halo: usize,
    pub max_augmentations_per_tile: usize,
    pub macro_block_size: usize,
    pub max_augmentations_macro: usize,
}

impl Default for McfConfig {
    fn default() -> Self {
        Self {
            tile_size: DEFAULT_TILE_SIZE,
            halo: DEFAULT_HALO,
            max_augmentations_per_tile: DEFAULT_MAX_AUG_PER_TILE,
            macro_block_size: DEFAULT_MACRO_BLOCK,
            max_augmentations_macro: DEFAULT_MAX_AUG_PER_TILE,
        }
    }
}

impl McfConfig {
    pub fn from_unwrap_config(cfg: &UnwrapConfig) -> Self {
        Self {
            tile_size: cfg.mcf_tile_size.max(64),
            halo: DEFAULT_HALO.min(cfg.mcf_tile_size.max(64) / 2),
            max_augmentations_per_tile: cfg.mcf_max_iters_per_tile.max(1),
            macro_block_size: DEFAULT_MACRO_BLOCK,
            max_augmentations_macro: cfg.mcf_max_iters_per_tile.max(1),
        }
    }
}

/// Pure-Rust deterministic Costantini (1998) MCF 2D phase unwrapper.
#[derive(Debug, Clone, Copy, Default)]
pub struct McfUnwrapper {
    pub mcf: McfConfig,
}

impl McfUnwrapper {
    pub fn new(mcf: McfConfig) -> Self {
        Self { mcf }
    }

    /// Runs MCF unwrapping and returns `(product, warning)`. If any tile or global
    /// reconciliation budget is exhausted (or closure check fails), safely falls
    /// back to `QualityGuidedUnwrapper` and returns `Some(MCF_FALLBACK_WARNING)`.
    pub fn unwrap_with_warning(
        &self,
        width: usize,
        height: usize,
        wrapped_phase: &[f32],
        coherence: &[f32],
        wavelength_m: f64,
        cfg: &UnwrapConfig,
    ) -> Result<(UnwrapProduct, Option<String>), BurstL2Error> {
        cfg.validate()?;
        if !wavelength_m.is_finite() || wavelength_m <= 0.0 {
            return Err(BurstL2Error::InvalidRequest(format!(
                "wavelength_m must be finite and > 0, got {wavelength_m}"
            )));
        }
        let total = width
            .checked_mul(height)
            .ok_or_else(|| BurstL2Error::ArithmeticOverflow("mcf grid size".to_string()))?;
        if wrapped_phase.len() != total || coherence.len() != total {
            return Err(BurstL2Error::InvalidRequest(
                "mcf buffers must match width * height".to_string(),
            ));
        }

        // Degenerate tiny grids bypass dual flow altogether.
        if width < 2 || height < 2 {
            let prod = QualityGuidedUnwrapper.unwrap_2d(
                width,
                height,
                wrapped_phase,
                coherence,
                wavelength_m,
                cfg,
            )?;
            return Ok((prod, None));
        }

        match self.try_solve_mcf(width, height, wrapped_phase, coherence, wavelength_m, cfg) {
            Ok(Some(prod)) => Ok((prod, None)),
            Ok(None) => {
                let prod = QualityGuidedUnwrapper.unwrap_2d(
                    width,
                    height,
                    wrapped_phase,
                    coherence,
                    wavelength_m,
                    cfg,
                )?;
                Ok((prod, Some(MCF_FALLBACK_WARNING.to_string())))
            }
            Err(e) => Err(e),
        }
    }

    fn try_solve_mcf(
        &self,
        width: usize,
        height: usize,
        wrapped_phase: &[f32],
        coherence: &[f32],
        wavelength_m: f64,
        cfg: &UnwrapConfig,
    ) -> Result<Option<UnwrapProduct>, BurstL2Error> {
        let total = width
            .checked_mul(height)
            .ok_or_else(|| BurstL2Error::ArithmeticOverflow("mcf grid size".to_string()))?;
        let dh = height - 1;
        let dw = width - 1;
        let n_dual = dh
            .checked_mul(dw)
            .ok_or_else(|| BurstL2Error::ArithmeticOverflow("mcf dual grid size".to_string()))?;

        // 0. Build wrapped differences, clockwise 2x2 residues, local PDV, and edge costs.
        // First count real valid pixels & original valid-2x2 residue stats matching QGFF QC.
        let mut orig_valid_count = 0usize;
        for &p in wrapped_phase {
            if p.is_finite() {
                orig_valid_count += 1;
            }
        }
        let mut residue_count = 0u64;
        let mut valid_2x2_cells = 0u64;
        for r in 0..dh {
            let prow = r * width;
            for c in 0..dw {
                let p00 = wrapped_phase[prow + c];
                let p01 = wrapped_phase[prow + c + 1];
                let p10 = wrapped_phase[prow + width + c];
                let p11 = wrapped_phase[prow + width + c + 1];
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
                }
            }
        }
        let residue_density = if valid_2x2_cells > 0 {
            residue_count as f64 / (valid_2x2_cells as f64)
        } else {
            0.0
        };

        // Deterministically flood-fill any NaN holes with a smooth complex-phasor average so
        // every 2x2 dual cell in the grid is defined and Stokes' theorem holds globally without
        // missing-residue winding tears around NaN voids. Originally-NaN pixels keep cost=1
        // and are masked back to NaN in Stage 4 output.
        let work_phase = inpaint_nan_phase_bfs(width, height, wrapped_phase);

        let mut dx = vec![0.0f32; height * dw];
        let mut dy = vec![0.0f32; dh * width];
        for r in 0..height {
            let prow = r * width;
            let hrow = r * dw;
            for c in 0..dw {
                dx[hrow + c] = wrap_principal(
                    (work_phase[prow + c + 1] as f64) - (work_phase[prow + c] as f64),
                ) as f32;
            }
        }
        for r in 0..dh {
            let prow = r * width;
            for c in 0..width {
                dy[prow + c] = wrap_principal(
                    (work_phase[prow + width + c] as f64) - (work_phase[prow + c] as f64),
                ) as f32;
            }
        }

        // Standard SSP convention: outflow - inflow = supply[u], with supply[u] = -R[u].
        let mut supply = vec![0i32; n_dual];
        let mut res_flag = vec![0u8; n_dual];
        let mut valid_cell = vec![1u8; n_dual];
        for r in 0..dh {
            let drow = r * dw;
            let h0 = r * dw;
            let h1 = (r + 1) * dw;
            let v0 = r * width;
            for c in 0..dw {
                let gx0 = dx[h0 + c];
                let gx1 = dx[h1 + c];
                let gy0 = dy[v0 + c];
                let gy1 = dy[v0 + c + 1];
                let loop_sum = (gx0 as f64) + (gy1 as f64) - (gx1 as f64) - (gy0 as f64);
                let charge = (loop_sum / TWO_PI).round() as i32;
                if charge != 0 {
                    let clamped = charge.clamp(-1, 1);
                    supply[drow + c] = -clamped;
                    res_flag[drow + c] = 1;
                }
            }
        }
        let _ = &mut valid_cell;

        // Compute per-pixel local PDV and 3x3 residue density for deterministic edge weights.
        let mut pdv_map = vec![0.0f32; total];
        let mut rho_map = vec![0.0f32; total];
        for r in 0..height {
            let r0 = r.saturating_sub(1);
            let r1 = (r + 1).min(height - 1);
            let dr0 = r.saturating_sub(1);
            let dr1 = r.min(dh - 1);
            for c in 0..width {
                let c0 = c.saturating_sub(1);
                let c1 = (c + 1).min(width - 1);
                let mut sum_x = 0.0f64;
                let mut sum_x2 = 0.0f64;
                let mut nx = 0usize;
                let mut sum_y = 0.0f64;
                let mut sum_y2 = 0.0f64;
                let mut ny = 0usize;
                for rr in r0..=r1 {
                    for cc in c0..=c1 {
                        if cc < dw {
                            let gx = dx[rr * dw + cc];
                            if gx.is_finite() {
                                let v = gx as f64;
                                sum_x += v;
                                sum_x2 += v * v;
                                nx += 1;
                            }
                        }
                        if rr < dh {
                            let gy = dy[rr * width + cc];
                            if gy.is_finite() {
                                let v = gy as f64;
                                sum_y += v;
                                sum_y2 += v * v;
                                ny += 1;
                            }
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
                pdv_map[r * width + c] = (var_x + var_y).sqrt() as f32;

                let dc0 = c.saturating_sub(1);
                let dc1 = c.min(dw - 1);
                let mut rc = 0u32;
                let mut vc = 0u32;
                for dr in dr0..=dr1 {
                    let drow = dr * dw;
                    for dc in dc0..=dc1 {
                        if valid_cell[drow + dc] != 0 {
                            vc += 1;
                            if res_flag[drow + dc] != 0 {
                                rc += 1;
                            }
                        }
                    }
                }
                rho_map[r * width + c] = if vc > 0 { rc as f32 / vc as f32 } else { 0.0 };
            }
        }

        let gamma_cut = cfg.coherence_threshold.min(0.25);
        let gamma_span = (1.0 - gamma_cut).max(1e-6);
        let edge_cost = |p: usize, q: usize| -> u32 {
            let wp = wrapped_phase[p];
            let wq = wrapped_phase[q];
            let cp = coherence[p];
            let cq = coherence[q];
            if !(wp.is_finite() && wq.is_finite() && cp.is_finite() && cq.is_finite()) {
                return 1;
            }
            let g_min = (cp.min(cq) as f64).clamp(0.0, 1.0);
            if g_min < gamma_cut {
                return 1;
            }
            let norm = ((g_min - gamma_cut) / gamma_span).clamp(0.0, 1.0);
            let rho = 0.5 * (rho_map[p] as f64 + rho_map[q] as f64);
            let pdv = 0.5 * (pdv_map[p] as f64 + pdv_map[q] as f64);
            // Strong continuity floor (2000) ensures marginally coherent bridges (e.g. coh ~ 0.38)
            // are never torn by bundled noise cuts just to shorten a path through a void.
            let base = 2_000.0 + (MAX_EDGE_COST - 2_000.0) * norm * norm;
            let raw = base / (1.0 + 2.0 * rho) * (-pdv / 2.0).exp();
            1u32.saturating_add(raw.round().clamp(1.0, MAX_EDGE_COST) as u32)
        };

        let mut cost_h = vec![1u32; height * dw];
        for r in 0..height {
            let prow = r * width;
            let hrow = r * dw;
            for c in 0..dw {
                cost_h[hrow + c] = edge_cost(prow + c, prow + c + 1);
            }
        }
        let mut cost_v = vec![1u32; dh * width];
        for r in 0..dh {
            let prow = r * width;
            for c in 0..width {
                cost_v[prow + c] = edge_cost(prow + c, prow + width + c);
            }
        }

        // Primal integer jump fields (signed cycle counts k^x, k^y).
        let initial_supply = supply.clone();
        let mut kh = vec![0i16; height * dw];
        let mut kv = vec![0i16; dh * width];

        // Stage 1: Row-major local dipole pre-cancellation (d=1, then d=2 if coh < 0.35),
        // followed by linear-time neutralization strictly inside zero-coherence (cost == 1) pockets.
        stage1_dipole_cancel(
            width,
            height,
            coherence,
            &cost_h,
            &cost_v,
            &mut supply,
            &mut kh,
            &mut kv,
        );
        stage1c_low_cost_pocket_cancel(
            dh,
            dw,
            width,
            &cost_h,
            &cost_v,
            &mut supply,
            &mut kh,
            &mut kv,
        );

        let tile_size = self.mcf.tile_size.max(64);
        let halo = self.mcf.halo.min(tile_size / 2);

        // Use exact global Costantini SSP (zero tile-seam artifacts, zero boundary leakage)
        // whenever the grid fits comfortably in memory (<= 12M dual nodes, ~250 MiB peak)
        // or fits inside a single tile + halo. Smaller explicit `tile_size` values exercise
        // the parallel overlapping-tile path for gigantic mosaics or tests.
        let use_single_global = (tile_size >= DEFAULT_TILE_SIZE && n_dual <= MAX_GLOBAL_DUAL_NODES)
            || (dh <= tile_size + halo && dw <= tile_size + halo);

        if use_single_global {
            let ok = solve_region_ssp(
                dh,
                dw,
                &cost_h,
                &cost_v,
                &mut supply,
                &mut kh,
                &mut kv,
                false,
                self.mcf.max_augmentations_per_tile,
            );
            if !ok {
                return Ok(None);
            }
        } else {
            // Stage 2: Parallel overlapping-tile SSP (retaining core-tile flows only).
            let mut tile_specs: Vec<TileSpec> = Vec::new();
            let mut r0 = 0usize;
            while r0 < dh {
                let r1 = (r0 + tile_size).min(dh);
                let mut c0 = 0usize;
                while c0 < dw {
                    let c1 = (c0 + tile_size).min(dw);
                    let hr0 = r0.saturating_sub(halo);
                    let hr1 = (r1 + halo).min(dh);
                    let hc0 = c0.saturating_sub(halo);
                    let hc1 = (c1 + halo).min(dw);
                    tile_specs.push(TileSpec {
                        core_r0: r0,
                        core_r1: r1,
                        core_c0: c0,
                        core_c1: c1,
                        halo_r0: hr0,
                        halo_r1: hr1,
                        halo_c0: hc0,
                        halo_c1: hc1,
                    });
                    c0 = c1;
                }
                r0 = r1;
            }

            let max_aug_tile = self.mcf.max_augmentations_per_tile;
            let tile_results: Vec<Option<TileCoreFlow>> = tile_specs
                .par_iter()
                .map(|spec| {
                    solve_tile_core(spec, width, dh, dw, &cost_h, &cost_v, &supply, max_aug_tile)
                })
                .collect();

            // Merge core flows in fixed (tile_r, tile_c) order -> 100% deterministic.
            for (spec, res_opt) in tile_specs.iter().zip(tile_results) {
                let Some(core) = res_opt else {
                    return Ok(None);
                };
                let ch = spec.core_r1 - spec.core_r0;
                let cw = spec.core_c1 - spec.core_c0;
                // Internal horizontal edges belonging to core [core_r0..core_r1] x [core_c0..core_c1).
                // Shared seam rows are owned by the lower tile (r == core_r0); bottom outer row
                // is owned by the bottom-most tile.
                let h_rows = if spec.core_r1 == dh { ch + 1 } else { ch };
                for lr in 0..h_rows {
                    let gr = spec.core_r0 + lr;
                    let src = lr * cw;
                    let dst = gr * dw + spec.core_c0;
                    for lc in 0..cw {
                        kh[dst + lc] = kh[dst + lc].saturating_add(core.kh[src + lc]);
                    }
                }
                // Shared seam columns are owned by the right tile (c == core_c0); right outer col
                // is owned by the right-most tile.
                let v_cols = if spec.core_c1 == dw { cw + 1 } else { cw };
                let v_stride = cw + 1;
                for lr in 0..ch {
                    let gr = spec.core_r0 + lr;
                    let src = lr * v_stride;
                    let dst = gr * width + spec.core_c0;
                    for lc in 0..v_cols {
                        kv[dst + lc] = kv[dst + lc].saturating_add(core.kv[src + lc]);
                    }
                }
            }

            // Recompute exact global residual after Stage 1 + Stage 2 merge.
            recompute_supply_from_flows(dh, dw, width, &initial_supply, &kh, &kv, &mut supply);

            // Stage 3a: Fast global dipole cancel on seam mismatches (d=1..2).
            stage1_dipole_cancel(
                width,
                height,
                coherence,
                &cost_h,
                &cost_v,
                &mut supply,
                &mut kh,
                &mut kv,
            );

            // Stage 3b: Coarse macro-grid global SSP + residual fine repair so wide barriers
            // (reservoirs / surface ruptures) balance globally without exceeding memory/time.
            let any_residual = supply.iter().any(|&v| v != 0);
            if any_residual {
                let macro_ok = apply_coarse_macro_balance(
                    dh,
                    dw,
                    width,
                    self.mcf.macro_block_size.max(2),
                    &cost_h,
                    &cost_v,
                    &mut supply,
                    &mut kh,
                    &mut kv,
                    self.mcf.max_augmentations_macro,
                );
                if !macro_ok {
                    return Ok(None);
                }

                // Exact fine-scale SSP cleanup for any remaining local seam mismatches.
                let still_residual = supply.iter().any(|&v| v != 0);
                if still_residual {
                    // Use non-negative fresh delta costs (existing cut edges get cost 1 to prefer
                    // snapping seam mismatches cleanly onto already-routed branch cuts).
                    let mut repair_ch = cost_h.clone();
                    let mut repair_cv = cost_v.clone();
                    for i in 0..repair_ch.len() {
                        if kh[i] != 0 {
                            repair_ch[i] = 1;
                        }
                    }
                    for i in 0..repair_cv.len() {
                        if kv[i] != 0 {
                            repair_cv[i] = 1;
                        }
                    }
                    let ok = solve_region_ssp(
                        dh,
                        dw,
                        &repair_ch,
                        &repair_cv,
                        &mut supply,
                        &mut kh,
                        &mut kv,
                        true,
                        self.mcf.max_augmentations_per_tile,
                    );
                    if !ok {
                        return Ok(None);
                    }
                }
            }
        }

        // Stage 4: f64 quality-priority BFS irrotational integration (uncut edges first).
        let prod = integrate_mcf_solution(
            width,
            height,
            wrapped_phase,
            coherence,
            &dx,
            &dy,
            &kh,
            &kv,
            wavelength_m,
            cfg,
            orig_valid_count,
            residue_count,
            residue_density,
        )?;
        if !prod.re_wrapped_rmse_rad.is_finite()
            || prod.re_wrapped_rmse_rad >= REWRAP_RMSE_LIMIT_RAD
        {
            return Ok(None);
        }
        Ok(Some(prod))
    }
}

impl PhaseUnwrapper for McfUnwrapper {
    fn name(&self) -> &'static str {
        "rust_costantini_mcf"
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
        let (prod, _) =
            self.unwrap_with_warning(width, height, wrapped_phase, coherence, wavelength_m, cfg)?;
        Ok(prod)
    }
}

#[derive(Clone, Copy)]
struct TileSpec {
    core_r0: usize,
    core_r1: usize,
    core_c0: usize,
    core_c1: usize,
    halo_r0: usize,
    halo_r1: usize,
    halo_c0: usize,
    halo_c1: usize,
}

struct TileCoreFlow {
    kh: Vec<i16>,
    kv: Vec<i16>,
}

/// Deterministically flood-fills any non-finite wrapped phase pixels using a
/// wave-front 4-neighbor complex-phasor `(cos, sin)` average so every `2x2` dual
/// cell is finite and Stokes' theorem holds globally across formerly-NaN holes.
/// Originally finite pixels are preserved bit-for-bit.
fn inpaint_nan_phase_bfs(width: usize, height: usize, wrapped_phase: &[f32]) -> Vec<f32> {
    let total = width * height;
    let mut out = wrapped_phase.to_vec();
    let mut filled = vec![false; total];
    let mut frontier: Vec<usize> = Vec::new();
    let mut has_nan = false;

    for i in 0..total {
        if out[i].is_finite() {
            filled[i] = true;
        } else {
            has_nan = true;
        }
    }
    if !has_nan {
        return out;
    }

    // Seed initial frontier with every NaN pixel adjacent to at least one finite pixel.
    let mut queued = filled.clone();
    for r in 0..height {
        let row = r * width;
        for c in 0..width {
            let idx = row + c;
            if filled[idx] {
                continue;
            }
            let adj_ok = (r > 0 && filled[idx - width])
                || (r + 1 < height && filled[idx + width])
                || (c > 0 && filled[idx - 1])
                || (c + 1 < width && filled[idx + 1]);
            if adj_ok {
                queued[idx] = true;
                frontier.push(idx);
            }
        }
    }
    if frontier.is_empty() {
        out.fill(0.0);
        return out;
    }

    let mut next_frontier: Vec<usize> = Vec::new();
    let mut updates: Vec<(usize, f32)> = Vec::new();
    while !frontier.is_empty() {
        next_frontier.clear();
        updates.clear();
        for &idx in &frontier {
            let r = idx / width;
            let c = idx % width;
            let mut sx = 0.0f64;
            let mut sy = 0.0f64;
            let mut cnt = 0u32;
            let mut sample = |n: usize| {
                if filled[n] {
                    let a = out[n] as f64;
                    sx += a.cos();
                    sy += a.sin();
                    cnt += 1;
                } else if !queued[n] {
                    queued[n] = true;
                    next_frontier.push(n);
                }
            };
            if r > 0 {
                sample(idx - width);
            }
            if r + 1 < height {
                sample(idx + width);
            }
            if c > 0 {
                sample(idx - 1);
            }
            if c + 1 < width {
                sample(idx + 1);
            }
            let val = if cnt > 0 && (sx * sx + sy * sy) > 1e-18 {
                sy.atan2(sx) as f32
            } else {
                0.0
            };
            updates.push((idx, val));
        }
        for &(idx, val) in &updates {
            out[idx] = val;
            filled[idx] = true;
        }
        std::mem::swap(&mut frontier, &mut next_frontier);
    }

    // Any completely isolated non-finite pixel (no finite neighbor in grid) falls back to 0.
    for (i, v) in out.iter_mut().enumerate() {
        if !filled[i] || !v.is_finite() {
            *v = 0.0;
        }
    }
    out
}

/// Recomputes `supply = initial_supply - div(kh, kv)` strictly from current integer jumps.
fn recompute_supply_from_flows(
    dh: usize,
    dw: usize,
    width: usize,
    initial_supply: &[i32],
    kh: &[i16],
    kv: &[i16],
    supply: &mut [i32],
) {
    for r in 0..dh {
        let drow = r * dw;
        let h_top = r * dw;
        let h_bot = (r + 1) * dw;
        let v_row = r * width;
        for c in 0..dw {
            let idx = drow + c;
            let div = (kh[h_top + c] as i32) + (kv[v_row + c + 1] as i32)
                - (kh[h_bot + c] as i32)
                - (kv[v_row + c] as i32);
            supply[idx] = initial_supply[idx] - div;
        }
    }
}

/// Row-major local dipole pre-cancellation (`d=1`, then `d=2` across low-coherence `< 0.35`).
#[allow(clippy::too_many_arguments)]
fn stage1_dipole_cancel(
    width: usize,
    height: usize,
    coherence: &[f32],
    cost_h: &[u32],
    cost_v: &[u32],
    supply: &mut [i32],
    kh: &mut [i16],
    kv: &mut [i16],
) {
    let dh = height - 1;
    let dw = width - 1;

    // Pass 1: distance-1 adjacent opposite residues.
    for r in 0..dh {
        let drow = r * dw;
        for c in 0..dw {
            let u = drow + c;
            let bu = supply[u];
            if bu == 0 {
                continue;
            }
            // Right neighbor (r, c+1) shares vertical primal edge kv[r, c+1].
            if c + 1 < dw {
                let v = u + 1;
                if supply[v] == -bu {
                    let e = r * width + c + 1;
                    kv[e] = kv[e].saturating_add(bu as i16);
                    supply[u] = 0;
                    supply[v] = 0;
                    continue;
                }
            }
            // Bottom neighbor (r+1, c) shares horizontal primal edge kh[r+1, c].
            if r + 1 < dh {
                let v = u + dw;
                if supply[v] == -bu {
                    let e = (r + 1) * dw + c;
                    kh[e] = kh[e].saturating_sub(bu as i16);
                    supply[u] = 0;
                    supply[v] = 0;
                }
            }
        }
    }

    // Pass 2: distance-2 opposite residues where bottleneck coherence < 0.35.
    let low_coh = |r: usize, c: usize| -> f32 {
        let v = coherence[r * width + c];
        if v.is_finite() {
            v
        } else {
            0.0
        }
    };
    for r in 0..dh {
        let drow = r * dw;
        for c in 0..dw {
            let u = drow + c;
            let bu = supply[u];
            if bu == 0 {
                continue;
            }
            // (r, c) -> (r, c+2) via kv[r,c+1] then kv[r,c+2].
            if c + 2 < dw {
                let v = u + 2;
                if supply[v] == -bu {
                    let g1 = low_coh(r, c + 1).min(low_coh(r + 1, c + 1));
                    let g2 = low_coh(r, c + 2).min(low_coh(r + 1, c + 2));
                    if g1.min(g2) < 0.35 {
                        let e1 = r * width + c + 1;
                        let e2 = r * width + c + 2;
                        kv[e1] = kv[e1].saturating_add(bu as i16);
                        kv[e2] = kv[e2].saturating_add(bu as i16);
                        supply[u] = 0;
                        supply[v] = 0;
                        continue;
                    }
                }
            }
            // (r, c) -> (r+2, c) via kh[r+1,c] then kh[r+2,c].
            if r + 2 < dh {
                let v = u + 2 * dw;
                if supply[v] == -bu {
                    let g1 = low_coh(r + 1, c).min(low_coh(r + 1, c + 1));
                    let g2 = low_coh(r + 2, c).min(low_coh(r + 2, c + 1));
                    if g1.min(g2) < 0.35 {
                        let e1 = (r + 1) * dw + c;
                        let e2 = (r + 2) * dw + c;
                        kh[e1] = kh[e1].saturating_sub(bu as i16);
                        kh[e2] = kh[e2].saturating_sub(bu as i16);
                        supply[u] = 0;
                        supply[v] = 0;
                        continue;
                    }
                }
            }
            // Diagonal (r, c) -> (r+1, c+1): pick cheaper L-path if low coherence.
            if r + 1 < dh && c + 1 < dw {
                let v = u + dw + 1;
                if supply[v] == -bu {
                    let g_mid = low_coh(r + 1, c + 1);
                    if g_mid < 0.35 {
                        let e_r = r * width + c + 1;
                        let e_rb = (r + 1) * dw + c + 1;
                        let e_b = (r + 1) * dw + c;
                        let e_br = (r + 1) * width + c + 1;
                        let c_path1 = cost_v[e_r] as u64 + cost_h[e_rb] as u64;
                        let c_path2 = cost_h[e_b] as u64 + cost_v[e_br] as u64;
                        if c_path1 <= c_path2 {
                            kv[e_r] = kv[e_r].saturating_add(bu as i16);
                            kh[e_rb] = kh[e_rb].saturating_sub(bu as i16);
                        } else {
                            kh[e_b] = kh[e_b].saturating_sub(bu as i16);
                            kv[e_br] = kv[e_br].saturating_add(bu as i16);
                        }
                        supply[u] = 0;
                        supply[v] = 0;
                        continue;
                    }
                }
            }
            // Anti-diagonal (r, c) -> (r+1, c-1): pick cheaper L-path if low coherence.
            if r + 1 < dh && c >= 1 {
                let v = u + dw - 1;
                if supply[v] == -bu {
                    let g_mid = low_coh(r + 1, c);
                    if g_mid < 0.35 {
                        let e_l = r * width + c;
                        let e_lb = (r + 1) * dw + c - 1;
                        let e_b = (r + 1) * dw + c;
                        let e_bl = (r + 1) * width + c;
                        let c_path1 = cost_v[e_l] as u64 + cost_h[e_lb] as u64;
                        let c_path2 = cost_h[e_b] as u64 + cost_v[e_bl] as u64;
                        if c_path1 <= c_path2 {
                            kv[e_l] = kv[e_l].saturating_sub(bu as i16);
                            kh[e_lb] = kh[e_lb].saturating_sub(bu as i16);
                        } else {
                            kh[e_b] = kh[e_b].saturating_sub(bu as i16);
                            kv[e_bl] = kv[e_bl].saturating_sub(bu as i16);
                        }
                        supply[u] = 0;
                        supply[v] = 0;
                    }
                }
            }
        }
    }
}

/// Deterministic linear-time spanning-forest neutralization strictly inside
/// minimum-cost (`cost == 1`) low-coherence pockets (water bodies, layover,
/// decorrelated rupture trenches). Never touches any edge with `cost > 1`, so
/// coherent fringes are completely untouched while collapsing interior noise
/// dipoles to at most the pocket's exact net charge.
#[allow(clippy::too_many_arguments)]
fn stage1c_low_cost_pocket_cancel(
    dh: usize,
    dw: usize,
    width: usize,
    cost_h: &[u32],
    cost_v: &[u32],
    supply: &mut [i32],
    kh: &mut [i16],
    kv: &mut [i16],
) {
    let n_dual = dh * dw;
    let mut visited = vec![false; n_dual];
    let mut queue = VecDeque::new();
    let mut order: Vec<usize> = Vec::new();
    // Encoding: (parent_dual_idx, edge_idx, is_horiz, sign_to_parent)
    let mut parent_info: Vec<(usize, usize, bool, i32)> = vec![(0, 0, false, 0); n_dual];

    for start in 0..n_dual {
        if visited[start] || supply[start] == 0 {
            continue;
        }
        // Only start BFS inside a pocket connected by at least one cost-1 edge.
        let r0 = start / dw;
        let c0 = start % dw;
        let has_unit_edge = (r0 > 0 && cost_h[r0 * dw + c0] == 1)
            || (r0 + 1 < dh && cost_h[(r0 + 1) * dw + c0] == 1)
            || (c0 > 0 && cost_v[r0 * width + c0] == 1)
            || (c0 + 1 < dw && cost_v[r0 * width + c0 + 1] == 1);
        if !has_unit_edge {
            continue;
        }

        visited[start] = true;
        queue.clear();
        order.clear();
        queue.push_back(start);
        let mut nz_count = 0usize;

        while let Some(u) = queue.pop_front() {
            order.push(u);
            if supply[u] != 0 {
                nz_count += 1;
            }
            let r = u / dw;
            let c = u % dw;
            // Up: neighbor v=(r-1,c) across kh[r,c]. Flow +b from u->v adds +b to kh.
            if r > 0 {
                let v = u - dw;
                let e = r * dw + c;
                if !visited[v] && cost_h[e] == 1 {
                    visited[v] = true;
                    parent_info[v] = (u, e, true, -1); // push v->u (DOWN): kh -= b
                    queue.push_back(v);
                }
            }
            // Down: neighbor v=(r+1,c) across kh[r+1,c].
            if r + 1 < dh {
                let v = u + dw;
                let e = (r + 1) * dw + c;
                if !visited[v] && cost_h[e] == 1 {
                    visited[v] = true;
                    parent_info[v] = (u, e, true, 1); // push v->u (UP): kh += b
                    queue.push_back(v);
                }
            }
            // Left: neighbor v=(r,c-1) across kv[r,c].
            if c > 0 {
                let v = u - 1;
                let e = r * width + c;
                if !visited[v] && cost_v[e] == 1 {
                    visited[v] = true;
                    parent_info[v] = (u, e, false, 1); // push v->u (RIGHT): kv += b
                    queue.push_back(v);
                }
            }
            // Right: neighbor v=(r,c+1) across kv[r,c+1].
            if c + 1 < dw {
                let v = u + 1;
                let e = r * width + c + 1;
                if !visited[v] && cost_v[e] == 1 {
                    visited[v] = true;
                    parent_info[v] = (u, e, false, -1); // push v->u (LEFT): kv -= b
                    queue.push_back(v);
                }
            }
        }

        if nz_count < 2 {
            continue;
        }
        // Check whether this cost-1 pocket touches the outer image boundary E via a cost-1 edge.
        let mut border_exit: Option<(usize, usize, bool, i64)> = None;
        for &u in &order {
            let r = u / dw;
            let c = u % dw;
            if r == 0 && cost_h[c] == 1 {
                border_exit = Some((u, c, true, 1));
                break;
            }
            if r + 1 == dh && cost_h[dh * dw + c] == 1 {
                border_exit = Some((u, dh * dw + c, true, -1));
                break;
            }
            if c == 0 && cost_v[r * width] == 1 {
                border_exit = Some((u, r * width, false, -1));
                break;
            }
            if c + 1 == dw && cost_v[r * width + dw] == 1 {
                border_exit = Some((u, r * width + dw, false, 1));
                break;
            }
        }
        // Reverse BFS postorder pushes subtree net supply up to `start`.
        for &u in order.iter().skip(1).rev() {
            let b = supply[u];
            if b == 0 {
                continue;
            }
            let (p, e, is_horiz, sign) = parent_info[u];
            let delta = (b as i64) * (sign as i64);
            let cur = if is_horiz { kh[e] as i64 } else { kv[e] as i64 };
            let next = cur + delta;
            if next < (i16::MIN + 16) as i64 || next > (i16::MAX - 16) as i64 {
                continue;
            }
            if is_horiz {
                kh[e] = next as i16;
            } else {
                kv[e] = next as i16;
            }
            supply[p] += b;
            supply[u] = 0;
        }
        // If this cost-1 pocket touches the outer image boundary E, route `start`'s residual
        // net charge along the reversed tree path from `start` -> `bnode` -> `E` at cost 1 per
        // edge, so it NEVER tears a coherent bridge just to reach the nearest frame border.
        let root_b = supply[start];
        if root_b != 0 {
            if let Some((bnode, be, bis_h, bsign)) = border_exit {
                let mut cur = bnode;
                let mut path_edges: Vec<(usize, bool, i64)> = Vec::new();
                let mut ok = true;
                while cur != start {
                    let (p, e, is_horiz, sign) = parent_info[cur];
                    // Reverse edge direction (from `p` down to `cur`).
                    let rev_sign = -(sign as i64);
                    let edge_val = if is_horiz { kh[e] as i64 } else { kv[e] as i64 };
                    let next = edge_val + (root_b as i64) * rev_sign;
                    if next < (i16::MIN + 16) as i64 || next > (i16::MAX - 16) as i64 {
                        ok = false;
                        break;
                    }
                    path_edges.push((e, is_horiz, rev_sign));
                    cur = p;
                }
                let exit_val = if bis_h { kh[be] as i64 } else { kv[be] as i64 };
                let exit_next = exit_val + (root_b as i64) * bsign;
                if ok && exit_next >= (i16::MIN + 16) as i64 && exit_next <= (i16::MAX - 16) as i64
                {
                    for (e, is_horiz, rev_sign) in path_edges {
                        if is_horiz {
                            kh[e] = (kh[e] as i64 + (root_b as i64) * rev_sign) as i16;
                        } else {
                            kv[e] = (kv[e] as i64 + (root_b as i64) * rev_sign) as i16;
                        }
                    }
                    if bis_h {
                        kh[be] = exit_next as i16;
                    } else {
                        kv[be] = exit_next as i16;
                    }
                    supply[start] = 0;
                }
            }
        }
    }
}

/// Solves one overlapping halo tile and extracts only the core-tile edge flows.
#[allow(clippy::too_many_arguments)]
fn solve_tile_core(
    spec: &TileSpec,
    width: usize,
    dh: usize,
    dw: usize,
    global_ch: &[u32],
    global_cv: &[u32],
    global_supply: &[i32],
    max_augmentations: usize,
) -> Option<TileCoreFlow> {
    let th = spec.halo_r1 - spec.halo_r0;
    let tw = spec.halo_c1 - spec.halo_c0;
    let pw = tw + 1;

    let mut local_supply = vec![0i32; th * tw];
    for lr in 0..th {
        let gr = spec.halo_r0 + lr;
        let dst = lr * tw;
        let src = gr * dw + spec.halo_c0;
        local_supply[dst..dst + tw].copy_from_slice(&global_supply[src..src + tw]);
    }
    let mut local_ch = vec![1u32; (th + 1) * tw];
    for lr in 0..=th {
        let gr = spec.halo_r0 + lr;
        let dst = lr * tw;
        let src = gr * dw + spec.halo_c0;
        local_ch[dst..dst + tw].copy_from_slice(&global_ch[src..src + tw]);
    }
    let mut local_cv = vec![1u32; th * pw];
    for lr in 0..th {
        let gr = spec.halo_r0 + lr;
        let dst = lr * pw;
        let src = gr * width + spec.halo_c0;
        local_cv[dst..dst + pw].copy_from_slice(&global_cv[src..src + pw]);
    }

    let mut local_kh = vec![0i16; (th + 1) * tw];
    let mut local_kv = vec![0i16; th * pw];

    // Inside a tile, open tile boundary serves as an unconstrained sink/source for cuts that
    // legitimately exit the tile; global conservation is enforced after merging in Stage 3.
    let ok = solve_region_ssp(
        th,
        tw,
        &local_ch,
        &local_cv,
        &mut local_supply,
        &mut local_kh,
        &mut local_kv,
        false,
        max_augmentations,
    );
    if !ok {
        return None;
    }

    let ch = spec.core_r1 - spec.core_r0;
    let cw = spec.core_c1 - spec.core_c0;
    let off_r = spec.core_r0 - spec.halo_r0;
    let off_c = spec.core_c0 - spec.halo_c0;
    let h_rows = if spec.core_r1 == dh { ch + 1 } else { ch };
    let v_cols = if spec.core_c1 == dw { cw + 1 } else { cw };

    let mut core_kh = vec![0i16; h_rows * cw];
    for lr in 0..h_rows {
        let src = (off_r + lr) * tw + off_c;
        let dst = lr * cw;
        core_kh[dst..dst + cw].copy_from_slice(&local_kh[src..src + cw]);
    }
    let v_stride = cw + 1;
    let mut core_kv = vec![0i16; ch * v_stride];
    for lr in 0..ch {
        let src = (off_r + lr) * pw + off_c;
        let dst = lr * v_stride;
        core_kv[dst..dst + v_cols].copy_from_slice(&local_kv[src..src + v_cols]);
    }
    Some(TileCoreFlow {
        kh: core_kh,
        kv: core_kv,
    })
}

/// Direction encoding for parent-edge backtracking during SSP augmentation.
/// `0 = from up`, `1 = from down`, `2 = from left`, `3 = from right`, `4 = from E`.
/// Exact Costantini (1998) L1 marginal cost for `k -> k + 1` on `cost(k) = base_cost * |k|`.
#[inline]
fn marginal_cost_inc(flow: i16, base_cost: u32) -> i64 {
    if flow >= 0 {
        base_cost as i64
    } else {
        -(base_cost as i64)
    }
}

/// Exact Costantini (1998) L1 marginal cost for `k -> k - 1` on `cost(k) = base_cost * |k|`.
#[inline]
fn marginal_cost_dec(flow: i16, base_cost: u32) -> i64 {
    if flow <= 0 {
        base_cost as i64
    } else {
        -(base_cost as i64)
    }
}

/// Implicit 4-neighbor Successive Shortest Augmenting Path (SSP) solver with
/// Johnson potentials and epoch-stamped early-stopping binary-heap Dijkstra.
///
/// Edge conventions on dual grid `dh x dw` (primal `(dh+1) x (dw+1)`):
/// - Horizontal edge `kh[r * dw + c]`: flow `+1` goes from `(r, c)` UP to `(r-1, c)` (or `E`).
/// - Vertical edge `kv[r * (dw+1) + c]`: flow `+1` goes from `(r, c-1)` (or `E`) RIGHT to `(r, c)`.
#[allow(clippy::too_many_arguments)]
fn solve_region_ssp(
    dh: usize,
    dw: usize,
    cost_h: &[u32],
    cost_v: &[u32],
    supply: &mut [i32],
    kh: &mut [i16],
    kv: &mut [i16],
    balanced_ground: bool,
    max_augmentations: usize,
) -> bool {
    let n_int = dh * dw;
    let pw = dw + 1;
    let ground_node = n_int as u32;
    let n_nodes = n_int + 1;

    let mut ground_supply: i64 = if balanced_ground {
        -supply.iter().map(|&v| v as i64).sum::<i64>()
    } else {
        0
    };

    let mut sources: Vec<u32> = Vec::new();
    let mut sinks: Vec<u32> = Vec::new();
    for (i, &b) in supply.iter().enumerate() {
        if b > 0 {
            sources.push(i as u32);
        } else if b < 0 {
            sinks.push(i as u32);
        }
    }
    if sources.is_empty() && sinks.is_empty() {
        return true;
    }

    let mut potential = vec![0i64; n_nodes];
    let mut dist = vec![0u64; n_nodes];
    let mut dist_epoch = vec![UNUSED_EPOCH; n_nodes];
    let mut settled_epoch = vec![UNUSED_EPOCH; n_nodes];
    let mut parent = vec![0u32; n_nodes];
    let mut parent_dir = vec![0u8; n_nodes];
    let mut settled_list: Vec<u32> = Vec::with_capacity(256);
    let mut heap: BinaryHeap<Reverse<(u64, u32)>> = BinaryHeap::new();

    let mut epoch = 0u32;
    let mut augmentations = 0usize;

    // Pass A: drain all positive interior supply nodes `s` to negative interior sinks `t`
    // or (if allowed) the ground super-node `E`.
    for s in sources {
        while supply[s as usize] > 0 {
            if augmentations >= max_augmentations {
                return false;
            }
            epoch = epoch.wrapping_add(1);
            if epoch == UNUSED_EPOCH {
                dist_epoch.fill(UNUSED_EPOCH);
                settled_epoch.fill(UNUSED_EPOCH);
                epoch = 1;
            }
            heap.clear();
            settled_list.clear();

            let s_idx = s as usize;
            dist[s_idx] = 0;
            dist_epoch[s_idx] = epoch;
            heap.push(Reverse((0, s)));

            let can_hit_ground = !balanced_ground || ground_supply < 0;
            let mut found_target: Option<(u32, u64)> = None;

            while let Some(Reverse((d, u))) = heap.pop() {
                let ui = u as usize;
                if settled_epoch[ui] == epoch {
                    continue;
                }
                if dist_epoch[ui] != epoch || d != dist[ui] {
                    continue;
                }
                settled_epoch[ui] = epoch;
                settled_list.push(u);

                if u == ground_node {
                    if can_hit_ground {
                        found_target = Some((ground_node, d));
                        break;
                    }
                    continue;
                }
                if supply[ui] < 0 {
                    found_target = Some((u, d));
                    break;
                }

                let r = ui / dw;
                let c = ui % dw;
                let pi_u = potential[ui];

                // Up: kh[r, c], outflow adds +1 to kh.
                let e_up = r * dw + c;
                if kh[e_up] < i16::MAX - 2 {
                    let v = if r == 0 {
                        ground_node
                    } else {
                        (ui - dw) as u32
                    };
                    if v != ground_node || can_hit_ground {
                        let vi = v as usize;
                        let rc = marginal_cost_inc(kh[e_up], cost_h[e_up]) + pi_u - potential[vi];
                        let step = rc.max(0) as u64;
                        let nd = d.saturating_add(step);
                        if settled_epoch[vi] != epoch && (dist_epoch[vi] != epoch || nd < dist[vi])
                        {
                            dist[vi] = nd;
                            dist_epoch[vi] = epoch;
                            parent[vi] = u;
                            parent_dir[vi] = 0; // arrived at v by going UP from u (kh += 1)
                            heap.push(Reverse((nd, v)));
                        }
                    }
                }

                // Down: kh[r+1, c], outflow subtracts 1 from kh.
                let e_dn = (r + 1) * dw + c;
                if kh[e_dn] > i16::MIN + 2 {
                    let v = if r + 1 == dh {
                        ground_node
                    } else {
                        (ui + dw) as u32
                    };
                    if v != ground_node || can_hit_ground {
                        let vi = v as usize;
                        let rc = marginal_cost_dec(kh[e_dn], cost_h[e_dn]) + pi_u - potential[vi];
                        let step = rc.max(0) as u64;
                        let nd = d.saturating_add(step);
                        if settled_epoch[vi] != epoch && (dist_epoch[vi] != epoch || nd < dist[vi])
                        {
                            dist[vi] = nd;
                            dist_epoch[vi] = epoch;
                            parent[vi] = u;
                            parent_dir[vi] = 1; // arrived at v by going DOWN from u (kh -= 1)
                            heap.push(Reverse((nd, v)));
                        }
                    }
                }

                // Left: kv[r, c], outflow subtracts 1 from kv.
                let e_lt = r * pw + c;
                if kv[e_lt] > i16::MIN + 2 {
                    let v = if c == 0 { ground_node } else { (ui - 1) as u32 };
                    if v != ground_node || can_hit_ground {
                        let vi = v as usize;
                        let rc = marginal_cost_dec(kv[e_lt], cost_v[e_lt]) + pi_u - potential[vi];
                        let step = rc.max(0) as u64;
                        let nd = d.saturating_add(step);
                        if settled_epoch[vi] != epoch && (dist_epoch[vi] != epoch || nd < dist[vi])
                        {
                            dist[vi] = nd;
                            dist_epoch[vi] = epoch;
                            parent[vi] = u;
                            parent_dir[vi] = 2; // arrived at v by going LEFT from u (kv -= 1)
                            heap.push(Reverse((nd, v)));
                        }
                    }
                }

                // Right: kv[r, c+1], outflow adds +1 to kv.
                let e_rt = r * pw + c + 1;
                if kv[e_rt] < i16::MAX - 2 {
                    let v = if c + 1 == dw {
                        ground_node
                    } else {
                        (ui + 1) as u32
                    };
                    if v != ground_node || can_hit_ground {
                        let vi = v as usize;
                        let rc = marginal_cost_inc(kv[e_rt], cost_v[e_rt]) + pi_u - potential[vi];
                        let step = rc.max(0) as u64;
                        let nd = d.saturating_add(step);
                        if settled_epoch[vi] != epoch && (dist_epoch[vi] != epoch || nd < dist[vi])
                        {
                            dist[vi] = nd;
                            dist_epoch[vi] = epoch;
                            parent[vi] = u;
                            parent_dir[vi] = 3; // arrived at v by going RIGHT from u (kv += 1)
                            heap.push(Reverse((nd, v)));
                        }
                    }
                }
            }

            let Some((target, d_t)) = found_target else {
                return false;
            };

            // O(|settled|) Johnson potential update keeping all residual reduced costs >= 0.
            for &u in &settled_list {
                let ui = u as usize;
                let du = dist[ui];
                if du < d_t {
                    potential[ui] -= (d_t - du) as i64;
                }
            }

            // Augment 1 unit along s -> target.
            let mut cur = target;
            while cur != s {
                let ci = cur as usize;
                let p = parent[ci];
                let pi = p as usize;
                let pr = pi / dw;
                let pc = pi % dw;
                match parent_dir[ci] {
                    0 => {
                        let e = pr * dw + pc;
                        kh[e] = kh[e].saturating_add(1);
                    }
                    1 => {
                        let e = (pr + 1) * dw + pc;
                        kh[e] = kh[e].saturating_sub(1);
                    }
                    2 => {
                        let e = pr * pw + pc;
                        kv[e] = kv[e].saturating_sub(1);
                    }
                    _ => {
                        let e = pr * pw + pc + 1;
                        kv[e] = kv[e].saturating_add(1);
                    }
                }
                cur = p;
            }
            supply[s_idx] -= 1;
            if target == ground_node {
                ground_supply += 1;
            } else {
                supply[target as usize] += 1;
            }
            augmentations += 1;
        }
    }

    // Pass B: drain any remaining negative interior sinks `t` backwards to ground super-node `E`.
    // At this point every interior supply >= 0 is already 0.
    for t in sinks {
        while supply[t as usize] < 0 {
            if augmentations >= max_augmentations {
                return false;
            }
            epoch = epoch.wrapping_add(1);
            if epoch == UNUSED_EPOCH {
                dist_epoch.fill(UNUSED_EPOCH);
                settled_epoch.fill(UNUSED_EPOCH);
                epoch = 1;
            }
            heap.clear();
            settled_list.clear();

            let ti = t as usize;
            dist[ti] = 0;
            dist_epoch[ti] = epoch;
            heap.push(Reverse((0, t)));

            let mut found_ground: Option<u64> = None;

            while let Some(Reverse((d, u))) = heap.pop() {
                let ui = u as usize;
                if settled_epoch[ui] == epoch {
                    continue;
                }
                if dist_epoch[ui] != epoch || d != dist[ui] {
                    continue;
                }
                settled_epoch[ui] = epoch;
                settled_list.push(u);

                if u == ground_node {
                    found_ground = Some(d);
                    break;
                }

                let r = ui / dw;
                let c = ui % dw;
                let pi_u = potential[ui];

                // Walk backwards along incoming residual arc (v -> u).
                // 1. From UP neighbor v = (r-1, c) or E -> u across kh[r, c] (kh -= 1).
                let e_up = r * dw + c;
                if kh[e_up] > i16::MIN + 2 {
                    let v = if r == 0 {
                        ground_node
                    } else {
                        (ui - dw) as u32
                    };
                    let vi = v as usize;
                    let rc = marginal_cost_dec(kh[e_up], cost_h[e_up]) + potential[vi] - pi_u;
                    let nd = d.saturating_add(rc.max(0) as u64);
                    if settled_epoch[vi] != epoch && (dist_epoch[vi] != epoch || nd < dist[vi]) {
                        dist[vi] = nd;
                        dist_epoch[vi] = epoch;
                        parent[vi] = u;
                        parent_dir[vi] = 0; // forward arc is v -> u going DOWN (kh -= 1)
                        heap.push(Reverse((nd, v)));
                    }
                }

                // 2. From DOWN neighbor v = (r+1, c) or E -> u across kh[r+1, c] (kh += 1).
                let e_dn = (r + 1) * dw + c;
                if kh[e_dn] < i16::MAX - 2 {
                    let v = if r + 1 == dh {
                        ground_node
                    } else {
                        (ui + dw) as u32
                    };
                    let vi = v as usize;
                    let rc = marginal_cost_inc(kh[e_dn], cost_h[e_dn]) + potential[vi] - pi_u;
                    let nd = d.saturating_add(rc.max(0) as u64);
                    if settled_epoch[vi] != epoch && (dist_epoch[vi] != epoch || nd < dist[vi]) {
                        dist[vi] = nd;
                        dist_epoch[vi] = epoch;
                        parent[vi] = u;
                        parent_dir[vi] = 1; // forward arc is v -> u going UP (kh += 1)
                        heap.push(Reverse((nd, v)));
                    }
                }

                // 3. From LEFT neighbor v = (r, c-1) or E -> u across kv[r, c] (kv += 1).
                let e_lt = r * pw + c;
                if kv[e_lt] < i16::MAX - 2 {
                    let v = if c == 0 { ground_node } else { (ui - 1) as u32 };
                    let vi = v as usize;
                    let rc = marginal_cost_inc(kv[e_lt], cost_v[e_lt]) + potential[vi] - pi_u;
                    let nd = d.saturating_add(rc.max(0) as u64);
                    if settled_epoch[vi] != epoch && (dist_epoch[vi] != epoch || nd < dist[vi]) {
                        dist[vi] = nd;
                        dist_epoch[vi] = epoch;
                        parent[vi] = u;
                        parent_dir[vi] = 2; // forward arc is v -> u going RIGHT (kv += 1)
                        heap.push(Reverse((nd, v)));
                    }
                }

                // 4. From RIGHT neighbor v = (r, c+1) or E -> u across kv[r, c+1] (kv -= 1).
                let e_rt = r * pw + c + 1;
                if kv[e_rt] > i16::MIN + 2 {
                    let v = if c + 1 == dw {
                        ground_node
                    } else {
                        (ui + 1) as u32
                    };
                    let vi = v as usize;
                    let rc = marginal_cost_dec(kv[e_rt], cost_v[e_rt]) + potential[vi] - pi_u;
                    let nd = d.saturating_add(rc.max(0) as u64);
                    if settled_epoch[vi] != epoch && (dist_epoch[vi] != epoch || nd < dist[vi]) {
                        dist[vi] = nd;
                        dist_epoch[vi] = epoch;
                        parent[vi] = u;
                        parent_dir[vi] = 3; // forward arc is v -> u going LEFT (kv -= 1)
                        heap.push(Reverse((nd, v)));
                    }
                }
            }

            let Some(d_e) = found_ground else {
                return false;
            };

            // Backward Johnson potential update keeping all forward arcs rc >= 0.
            for &u in &settled_list {
                let ui = u as usize;
                let du = dist[ui];
                if du < d_e {
                    potential[ui] += (d_e - du) as i64;
                }
            }

            // Trace forward from ground_node to t and apply exact edge updates.
            let mut cur = ground_node;
            while cur != t {
                let ci = cur as usize;
                let u = parent[ci];
                let ui = u as usize;
                let ur = ui / dw;
                let uc = ui % dw;
                match parent_dir[ci] {
                    0 => {
                        let e = ur * dw + uc;
                        kh[e] = kh[e].saturating_sub(1);
                    }
                    1 => {
                        let e = (ur + 1) * dw + uc;
                        kh[e] = kh[e].saturating_add(1);
                    }
                    2 => {
                        let e = ur * pw + uc;
                        kv[e] = kv[e].saturating_add(1);
                    }
                    _ => {
                        let e = ur * pw + uc + 1;
                        kv[e] = kv[e].saturating_sub(1);
                    }
                }
                cur = u;
            }
            supply[ti] += 1;
            if balanced_ground {
                ground_supply -= 1;
            }
            augmentations += 1;
        }
    }

    if balanced_ground && ground_supply != 0 {
        return false;
    }

    true
}

/// Coarsens remaining residual supply onto an `m x m` macro dual grid, solves
/// global SSP at coarse scale, and projects each unit of macro flow back onto
/// the cheapest fine-scale path crossing the macro-cell boundary.
#[allow(clippy::too_many_arguments)]
fn apply_coarse_macro_balance(
    dh: usize,
    dw: usize,
    width: usize,
    block: usize,
    cost_h: &[u32],
    cost_v: &[u32],
    supply: &mut [i32],
    kh: &mut [i16],
    kv: &mut [i16],
    max_augmentations: usize,
) -> bool {
    let mh = dh.div_ceil(block);
    let mw = dw.div_ceil(block);
    if mh < 2 || mw < 2 {
        return true;
    }

    let mut m_supply = vec![0i32; mh * mw];
    for r in 0..dh {
        let mr = r / block;
        let drow = r * dw;
        for c in 0..dw {
            let b = supply[drow + c];
            if b != 0 {
                m_supply[mr * mw + (c / block)] += b;
            }
        }
    }
    if !m_supply.iter().any(|&v| v != 0) {
        return true;
    }

    // Macro edge cost = minimum fine edge cost across that block interface (plus best pin index).
    let mut m_ch = vec![u32::MAX; (mh + 1) * mw];
    let mut m_ch_col = vec![0usize; (mh + 1) * mw];
    for mr in 0..=mh {
        let gr = (mr * block).min(dh);
        for mc in 0..mw {
            let c0 = mc * block;
            let c1 = (c0 + block).min(dw);
            let mut best = u32::MAX;
            let mut best_c = c0;
            for c in c0..c1 {
                let cost = cost_h[gr * dw + c];
                if cost < best {
                    best = cost;
                    best_c = c;
                }
            }
            m_ch[mr * mw + mc] = best.max(1);
            m_ch_col[mr * mw + mc] = best_c;
        }
    }

    let mpw = mw + 1;
    let mut m_cv = vec![u32::MAX; mh * mpw];
    let mut m_cv_row = vec![0usize; mh * mpw];
    for mr in 0..mh {
        let r0 = mr * block;
        let r1 = (r0 + block).min(dh);
        for mc in 0..=mw {
            let gc = (mc * block).min(dw);
            let mut best = u32::MAX;
            let mut best_r = r0;
            for r in r0..r1 {
                let cost = cost_v[r * width + gc];
                if cost < best {
                    best = cost;
                    best_r = r;
                }
            }
            m_cv[mr * mpw + mc] = best.max(1);
            m_cv_row[mr * mpw + mc] = best_r;
        }
    }

    let mut m_kh = vec![0i16; (mh + 1) * mw];
    let mut m_kv = vec![0i16; mh * mpw];
    if !solve_region_ssp(
        mh,
        mw,
        &m_ch,
        &m_cv,
        &mut m_supply,
        &mut m_kh,
        &mut m_kv,
        true,
        max_augmentations,
    ) {
        return false;
    }

    // Project macro jumps onto the single cheapest pinned fine edge along each seam and
    // update `supply` at the two adjacent fine dual cells to maintain exact conservation.
    for mr in 0..=mh {
        let gr = (mr * block).min(dh);
        for mc in 0..mw {
            let f = m_kh[mr * mw + mc];
            if f == 0 {
                continue;
            }
            let gc = m_ch_col[mr * mw + mc];
            let e = gr * dw + gc;
            kh[e] = kh[e].saturating_add(f);
            // Flow +f goes from lower (gr, gc) to upper (gr-1, gc).
            if gr > 0 {
                supply[(gr - 1) * dw + gc] += f as i32;
            }
            if gr < dh {
                supply[gr * dw + gc] -= f as i32;
            }
        }
    }
    for mr in 0..mh {
        for mc in 0..=mw {
            let f = m_kv[mr * mpw + mc];
            if f == 0 {
                continue;
            }
            let gc = (mc * block).min(dw);
            let gr = m_cv_row[mr * mpw + mc];
            let e = gr * width + gc;
            kv[e] = kv[e].saturating_add(f);
            // Flow +f goes from left (gr, gc-1) to right (gr, gc).
            if gc > 0 {
                supply[gr * dw + (gc - 1)] -= f as i32;
            }
            if gc < dw {
                supply[gr * dw + gc] += f as i32;
            }
        }
    }
    true
}

/// Integrates a curl-free integer jump field `(kh, kv)` in `f64` using a
/// quality-priority BFS that exhausts all uncut edges (`k_e == 0`) before
/// crossing any branch cut (`k_e != 0`).
#[allow(clippy::too_many_arguments)]
fn integrate_mcf_solution(
    width: usize,
    height: usize,
    wrapped_phase: &[f32],
    coherence: &[f32],
    dx: &[f32],
    dy: &[f32],
    kh: &[i16],
    kv: &[i16],
    wavelength_m: f64,
    cfg: &UnwrapConfig,
    orig_valid_count: usize,
    residue_count: u64,
    residue_density: f64,
) -> Result<UnwrapProduct, BurstL2Error> {
    let total = width
        .checked_mul(height)
        .ok_or_else(|| BurstL2Error::ArithmeticOverflow("mcf integrate size".to_string()))?;
    let dw = width - 1;

    let mut mask = vec![false; total];
    for i in 0..total {
        let p = wrapped_phase[i];
        let c = coherence[i];
        if p.is_finite() && c.is_finite() && (c as f64) >= cfg.coherence_threshold {
            mask[i] = true;
        }
    }

    // 4-neighbor connected components filtering out tiny isolated islands.
    let mut raw_comp = vec![0u32; total];
    let mut comp_sizes: Vec<usize> = vec![0];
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
            if r > 0 && mask[u - width] && raw_comp[u - width] == 0 {
                raw_comp[u - width] = cid;
                queue.push_back(u - width);
            }
            if r + 1 < height && mask[u + width] && raw_comp[u + width] == 0 {
                raw_comp[u + width] = cid;
                queue.push_back(u + width);
            }
            if c > 0 && mask[u - 1] && raw_comp[u - 1] == 0 {
                raw_comp[u - 1] = cid;
                queue.push_back(u - 1);
            }
            if c + 1 < width && mask[u + 1] && raw_comp[u + 1] == 0 {
                raw_comp[u + 1] = cid;
                queue.push_back(u + 1);
            }
        }
        comp_sizes.push(size);
    }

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

    // Pick highest-coherence interior seed per component deterministically.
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
        let q = (coherence[i].clamp(0.0, 1.0) as f64 * QUALITY_QUANT) as u32;
        let score = q.saturating_mul(2) + u32::from(is_interior);
        match best_seed_by_comp[cid] {
            None => best_seed_by_comp[cid] = Some((score, i)),
            Some((best_s, best_i)) if score > best_s || (score == best_s && i < best_i) => {
                best_seed_by_comp[cid] = Some((score, i));
            }
            _ => {}
        }
    }

    let mut unwrapped_f64 = vec![f64::NAN; total];
    let mut visited = vec![false; total];
    // Heap key: (uncut_flag, q_edge, Reverse(target), source, signed_k)
    let mut heap: BinaryHeap<(u8, u32, Reverse<usize>, usize, i16)> = BinaryHeap::new();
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
        unwrapped_f64[seed] = wrapped_phase[seed] as f64;
        visited[seed] = true;

        let push_nbrs =
            |u: usize,
             conn_comp: &[u32],
             visited: &[bool],
             heap: &mut BinaryHeap<(u8, u32, Reverse<usize>, usize, i16)>| {
                let r = u / width;
                let c = u % width;
                let cu = (coherence[u].clamp(0.0, 1.0) as f64 * QUALITY_QUANT) as u32;
                let mut push = |v: usize, k_step: i16| {
                    if !visited[v] && conn_comp[v] as usize == cid {
                        let cv = (coherence[v].clamp(0.0, 1.0) as f64 * QUALITY_QUANT) as u32;
                        let uncut = u8::from(k_step == 0);
                        heap.push((uncut, cu.min(cv), Reverse(v), u, k_step));
                    }
                };
                if c + 1 < width && dx[r * dw + c].is_finite() {
                    push(u + 1, kh[r * dw + c]);
                }
                if c > 0 && dx[r * dw + c - 1].is_finite() {
                    push(u - 1, -kh[r * dw + c - 1]);
                }
                if r + 1 < height && dy[r * width + c].is_finite() {
                    push(u + width, kv[r * width + c]);
                }
                if r > 0 && dy[(r - 1) * width + c].is_finite() {
                    push(u - width, -kv[(r - 1) * width + c]);
                }
            };

        push_nbrs(seed, &conn_comp, &visited, &mut heap);
        while let Some((_, _, Reverse(v), u, k_step)) = heap.pop() {
            if visited[v] {
                continue;
            }
            visited[v] = true;
            let diff = wrap_principal((wrapped_phase[v] as f64) - (wrapped_phase[u] as f64));
            unwrapped_f64[v] = unwrapped_f64[u] + diff + TWO_PI * (k_step as f64);
            push_nbrs(v, &conn_comp, &visited, &mut heap);
        }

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

    // Compute exact re-wrap RMSE in f64 before casting output arrays to f32.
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

    let mut unwrapped_phase = vec![f32::NAN; total];
    let mut los_displacement_mm = vec![f32::NAN; total];
    let mut rewrap_sq_sum = 0.0f64;
    let mut unw_count = 0usize;
    let mut los_vals: Vec<f32> = Vec::new();
    let mut los_sum = 0.0f64;
    let mut los_min = f64::INFINITY;
    let mut los_max = f64::NEG_INFINITY;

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

    Ok(UnwrapProduct {
        unwrapped_phase,
        los_displacement_mm,
        conn_comp,
        reference_pixel,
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
    })
}
