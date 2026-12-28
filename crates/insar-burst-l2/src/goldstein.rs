use num_complex::{Complex32, Complex64};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::error::BurstL2Error;
use crate::fft2d::fft_2d_inplace;

const SMOOTH_KERNEL: [f64; 5] = [0.2, 0.4, 0.6, 0.4, 0.2];
const SMOOTH_SUM: f64 = 2.0;
const SPEC_EPS: f64 = 1e-12;
const SMAX_FLOOR: f64 = 1e-15;

/// Configuration for the Baran coherence-adaptive Goldstein phase filter.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct GoldsteinConfig {
    pub enabled: bool,
    pub patch_size: usize,
    pub overlap: usize,
    pub alpha_override: Option<f64>,
    pub alpha_min: f64,
    pub alpha_max: f64,
}

impl Default for GoldsteinConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            patch_size: 32,
            overlap: 16,
            alpha_override: None,
            alpha_min: 0.2,
            alpha_max: 0.8,
        }
    }
}

impl GoldsteinConfig {
    pub fn validate(&self) -> Result<(), BurstL2Error> {
        if !self.enabled {
            return Ok(());
        }
        if self.patch_size != 32 && self.patch_size != 64 {
            return Err(BurstL2Error::InvalidRequest(format!(
                "goldstein patch_size must be 32 or 64, got {}",
                self.patch_size
            )));
        }
        if self.overlap >= self.patch_size {
            return Err(BurstL2Error::InvalidRequest(format!(
                "goldstein overlap ({}) must be < patch_size ({})",
                self.overlap, self.patch_size
            )));
        }
        if !self.alpha_min.is_finite()
            || !self.alpha_max.is_finite()
            || self.alpha_min < 0.0
            || self.alpha_max > 1.0
            || self.alpha_min > self.alpha_max
        {
            return Err(BurstL2Error::InvalidRequest(
                "goldstein alpha_min/alpha_max must be finite with 0.0 <= min <= max <= 1.0"
                    .to_string(),
            ));
        }
        if let Some(a) = self.alpha_override {
            if !a.is_finite() || !(0.0..=1.0).contains(&a) {
                return Err(BurstL2Error::InvalidRequest(format!(
                    "goldstein alpha_override must be finite in [0.0, 1.0], got {a}"
                )));
            }
        }
        Ok(())
    }
}

/// Output of the adaptive Goldstein filter.
pub struct GoldsteinProduct {
    pub filtered_complex: Vec<Complex32>,
    pub filtered_phase: Vec<f32>,
    pub mean_alpha: f64,
    pub patch_count: usize,
}

/// Applies Baran coherence-adaptive Goldstein filtering via 50%-overlapping
/// modified Bartlett-windowed 2D FFT patches.
pub fn apply_goldstein_filter(
    width: usize,
    height: usize,
    ifg_complex: &[Complex32],
    coherence: &[f32],
    valid_mask: &[bool],
    cfg: &GoldsteinConfig,
) -> Result<GoldsteinProduct, BurstL2Error> {
    apply_goldstein_filter_cancellable(width, height, ifg_complex, coherence, valid_mask, cfg, None)
}

/// Same as [`apply_goldstein_filter`], polling `cancel` periodically (every 16 patches)
/// so long-running Goldstein passes abort promptly when cancelled.
pub fn apply_goldstein_filter_cancellable(
    width: usize,
    height: usize,
    ifg_complex: &[Complex32],
    coherence: &[f32],
    valid_mask: &[bool],
    cfg: &GoldsteinConfig,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<GoldsteinProduct, BurstL2Error> {
    cfg.validate()?;
    let total = width
        .checked_mul(height)
        .ok_or_else(|| BurstL2Error::ArithmeticOverflow("goldstein grid size".to_string()))?;
    if ifg_complex.len() != total || coherence.len() != total || valid_mask.len() != total {
        return Err(BurstL2Error::InvalidRequest(
            "goldstein input buffers must match width * height".to_string(),
        ));
    }

    if !cfg.enabled || total == 0 {
        let mut filtered_phase = vec![f32::NAN; total];
        for i in 0..total {
            let z = ifg_complex[i];
            if valid_mask[i] && z.re.is_finite() && z.im.is_finite() && (z.re != 0.0 || z.im != 0.0)
            {
                filtered_phase[i] = z.im.atan2(z.re);
            }
        }
        return Ok(GoldsteinProduct {
            filtered_complex: ifg_complex.to_vec(),
            filtered_phase,
            mean_alpha: 0.0,
            patch_count: 0,
        });
    }

    let n = cfg.patch_size;
    let step = n - cfg.overlap;
    let w1 = modified_bartlett_1d(n);
    let mut win2d = vec![0.0f64; n * n];
    for r in 0..n {
        for c in 0..n {
            win2d[r * n + c] = w1[r] * w1[c];
        }
    }

    let row_starts = build_patch_starts(height, n, step);
    let col_starts = build_patch_starts(width, n, step);

    // Parallelize over patch row indices and accumulate weighted patches cleanly.
    struct PatchRowResult {
        r0: usize,
        bands: Vec<Complex64>,
        weights: Vec<f64>,
        alpha_sum: f64,
        patch_count: usize,
    }

    let is_cancelled =
        || -> bool { cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::SeqCst)) };

    let patch_rows: Result<Vec<PatchRowResult>, BurstL2Error> = row_starts
        .par_iter()
        .map(|&r0| {
            if is_cancelled() {
                return Err(BurstL2Error::InvalidRequest(
                    "NISAR_GSLC_CANCELLED: job cancelled by user".to_string(),
                ));
            }
            let band_h = n.min(height.saturating_sub(r0));
            let mut bands = vec![Complex64::new(0.0, 0.0); band_h * width];
            let mut weights = vec![0.0f64; band_h * width];
            let mut alpha_sum = 0.0f64;
            let mut patch_count = 0usize;

            let mut patch = vec![Complex64::new(0.0, 0.0); n * n];
            let mut amp = vec![0.0f64; n * n];
            let mut smooth_row = vec![0.0f64; n * n];
            let mut smooth = vec![0.0f64; n * n];

            for (col_idx, &c0) in col_starts.iter().enumerate() {
                if col_idx % 16 == 0 && is_cancelled() {
                    return Err(BurstL2Error::InvalidRequest(
                        "NISAR_GSLC_CANCELLED: job cancelled by user".to_string(),
                    ));
                }
                let mut valid_n = 0usize;
                let mut coh_sum = 0.0f64;
                for pr in 0..n {
                    let gr = r0 + pr;
                    for pc in 0..n {
                        let gc = c0 + pc;
                        let dst = pr * n + pc;
                        if gr < height && gc < width {
                            let idx = gr * width + gc;
                            let z = ifg_complex[idx];
                            if valid_mask[idx] && z.re.is_finite() && z.im.is_finite() {
                                patch[dst] = Complex64::new(z.re as f64, z.im as f64);
                                let coh = coherence[idx];
                                if coh.is_finite() {
                                    coh_sum += (coh as f64).clamp(0.0, 1.0);
                                }
                                valid_n += 1;
                                continue;
                            }
                        }
                        patch[dst] = Complex64::new(0.0, 0.0);
                    }
                }

                if valid_n < 4 {
                    continue;
                }

                let mean_coh = coh_sum / (valid_n as f64);
                let alpha = match cfg.alpha_override {
                    Some(a) => a.clamp(0.0, 1.0),
                    None => (1.0 - mean_coh).clamp(cfg.alpha_min, cfg.alpha_max),
                };

                // Keep original patch if spectrum is degenerate (zero energy).
                let orig_ok = if alpha > 0.0 {
                    let patch_backup = patch.clone();
                    fft_2d_inplace(&mut patch, n, false)?;
                    for i in 0..(n * n) {
                        amp[i] = patch[i].norm();
                    }
                    // Separable 5-tap cyclic smoothing along rows then columns.
                    for u in 0..n {
                        let base = u * n;
                        for v in 0..n {
                            let mut s = 0.0f64;
                            for (ki, &w) in SMOOTH_KERNEL.iter().enumerate() {
                                let vv = (v + n + ki - 2) % n;
                                s += w * amp[base + vv];
                            }
                            smooth_row[base + v] = s / SMOOTH_SUM;
                        }
                    }
                    let mut s_max = 0.0f64;
                    for u in 0..n {
                        for v in 0..n {
                            let mut s = 0.0f64;
                            for (ki, &w) in SMOOTH_KERNEL.iter().enumerate() {
                                let uu = (u + n + ki - 2) % n;
                                s += w * smooth_row[uu * n + v];
                            }
                            let val = s / SMOOTH_SUM;
                            smooth[u * n + v] = val;
                            if val > s_max {
                                s_max = val;
                            }
                        }
                    }
                    if s_max > SMAX_FLOOR {
                        let inv_smax = 1.0 / s_max;
                        for i in 0..(n * n) {
                            let s_tilde = smooth[i] * inv_smax;
                            let h = (s_tilde + SPEC_EPS).powf(alpha);
                            patch[i] *= h;
                        }
                        fft_2d_inplace(&mut patch, n, true)?;
                        true
                    } else {
                        patch.copy_from_slice(&patch_backup);
                        false
                    }
                } else {
                    true
                };

                if orig_ok {
                    alpha_sum += alpha;
                    patch_count += 1;
                }

                let cols_write = n.min(width.saturating_sub(c0));
                for pr in 0..band_h {
                    let dst_base = pr * width + c0;
                    let src_base = pr * n;
                    for pc in 0..cols_write {
                        let w = win2d[src_base + pc];
                        bands[dst_base + pc] += patch[src_base + pc] * w;
                        weights[dst_base + pc] += w;
                    }
                }
            }

            Ok(PatchRowResult {
                r0,
                bands,
                weights,
                alpha_sum,
                patch_count,
            })
        })
        .collect();

    let patch_rows = patch_rows?;
    let mut acc = vec![Complex64::new(0.0, 0.0); total];
    let mut wsum = vec![0.0f64; total];
    let mut alpha_sum = 0.0f64;
    let mut patch_count = 0usize;

    for pr in patch_rows {
        let band_h = pr.weights.len() / width.max(1);
        for dr in 0..band_h {
            let dst_base = (pr.r0 + dr) * width;
            let src_base = dr * width;
            for c in 0..width {
                acc[dst_base + c] += pr.bands[src_base + c];
                wsum[dst_base + c] += pr.weights[src_base + c];
            }
        }
        alpha_sum += pr.alpha_sum;
        patch_count += pr.patch_count;
    }

    let mut filtered_complex = vec![Complex32::new(0.0, 0.0); total];
    let mut filtered_phase = vec![f32::NAN; total];
    for i in 0..total {
        if !valid_mask[i] {
            continue;
        }
        let w = wsum[i];
        let z = if w > 0.0 {
            let c = acc[i] / w;
            Complex32::new(c.re as f32, c.im as f32)
        } else {
            ifg_complex[i]
        };
        if z.re.is_finite() && z.im.is_finite() && (z.re != 0.0 || z.im != 0.0) {
            filtered_complex[i] = z;
            filtered_phase[i] = z.im.atan2(z.re);
        }
    }

    let mean_alpha = if patch_count > 0 {
        alpha_sum / (patch_count as f64)
    } else {
        0.0
    };

    Ok(GoldsteinProduct {
        filtered_complex,
        filtered_phase,
        mean_alpha,
        patch_count,
    })
}

/// Modified Bartlett window `w1(k) = 1 - |2k + 1 - N| / N`, strictly positive at corners
/// and satisfying `w1(k) + w1(k + N/2) == 1` for 50% overlap.
fn modified_bartlett_1d(n: usize) -> Vec<f64> {
    let nf = n as f64;
    (0..n)
        .map(|k| 1.0 - ((2 * k + 1) as f64 - nf).abs() / nf)
        .collect()
}

fn build_patch_starts(len: usize, patch: usize, step: usize) -> Vec<usize> {
    if len == 0 {
        return Vec::new();
    }
    let mut starts = Vec::new();
    let mut s = 0usize;
    while s < len {
        starts.push(s);
        if s + patch >= len {
            break;
        }
        s += step;
    }
    starts
}
