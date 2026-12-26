//! Enhanced Spectral Diversity (ESD) residual azimuth coregistration estimation
//! for consecutive Sentinel-1 TOPS IW burst overlaps.

use num_complex::Complex64;
use serde::{Deserialize, Serialize};

use crate::error::BurstL2Error;
use crate::interferogram::BurstFullResIfg;
use crate::tops_ramp::TopsRampParams;
use crate::xml_meta::BurstPhysicsMeta;

/// Default minimum local coherence required for ESD double-differential pixels.
pub const ESD_MIN_COHERENCE: f64 = 0.50;
/// Minimum number of valid high-coherence overlap pixels required to apply ESD.
pub const ESD_MIN_PIXELS: usize = 200;
/// Minimum weighted ESD coherence required to apply compensation.
pub const ESD_MIN_WEIGHTED_COH: f64 = 0.35;
/// Maximum absolute azimuth correction accepted in a single ESD iteration (pixels).
pub const ESD_MAX_ITER_SHIFT_PX: f64 = 0.04;
/// Maximum cumulative absolute azimuth correction accepted across iterations (pixels).
pub const ESD_MAX_TOTAL_SHIFT_PX: f64 = 0.08;
/// Maximum number of overlap-only ESD refinement iterations.
pub const ESD_MAX_ITERS: usize = 2;
/// Convergence threshold between consecutive ESD iterations (pixels).
pub const ESD_CONVERGENCE_PX: f64 = 1e-4;

/// Configuration for multi-burst ESD residual azimuth offset estimation.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct EsdConfig {
    pub enabled: bool,
    pub min_coherence: f64,
    pub min_pixels: usize,
    pub min_weighted_coh: f64,
    pub max_iter_shift_px: f64,
    pub max_total_shift_px: f64,
    pub max_iters: usize,
}

impl Default for EsdConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            min_coherence: ESD_MIN_COHERENCE,
            min_pixels: ESD_MIN_PIXELS,
            min_weighted_coh: ESD_MIN_WEIGHTED_COH,
            max_iter_shift_px: ESD_MAX_ITER_SHIFT_PX,
            max_total_shift_px: ESD_MAX_TOTAL_SHIFT_PX,
            max_iters: ESD_MAX_ITERS,
        }
    }
}

impl EsdConfig {
    pub fn validate(&self) -> Result<(), BurstL2Error> {
        if !self.enabled {
            return Ok(());
        }
        if !self.min_coherence.is_finite() || !(0.0..=1.0).contains(&self.min_coherence) {
            return Err(BurstL2Error::InvalidRequest(format!(
                "esd min_coherence must be finite in [0.0, 1.0], got {}",
                self.min_coherence
            )));
        }
        if !self.min_weighted_coh.is_finite() || !(0.0..=1.0).contains(&self.min_weighted_coh) {
            return Err(BurstL2Error::InvalidRequest(format!(
                "esd min_weighted_coh must be finite in [0.0, 1.0], got {}",
                self.min_weighted_coh
            )));
        }
        if self.min_pixels == 0 {
            return Err(BurstL2Error::InvalidRequest(
                "esd min_pixels must be >= 1".to_string(),
            ));
        }
        if !self.max_iter_shift_px.is_finite() || self.max_iter_shift_px <= 0.0 {
            return Err(BurstL2Error::InvalidRequest(
                "esd max_iter_shift_px must be finite and > 0".to_string(),
            ));
        }
        if !self.max_total_shift_px.is_finite() || self.max_total_shift_px < self.max_iter_shift_px
        {
            return Err(BurstL2Error::InvalidRequest(
                "esd max_total_shift_px must be finite and >= max_iter_shift_px".to_string(),
            ));
        }
        Ok(())
    }
}

/// Quality control report for multi-burst stitching and ESD estimation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EsdQcReport {
    pub burst_count: usize,
    pub esd_applied: bool,
    pub esd_azimuth_offset_px: f64,
    pub esd_coherence: f64,
    pub esd_overlap_pixels: usize,
    pub esd_iterations: usize,
    #[serde(default)]
    pub warnings: Vec<String>,
}

/// Validated azimuth overlap window between consecutive bursts `k` and `k + 1`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BurstOverlapWindow {
    /// First overlap row index in burst `k`.
    pub k_line_start: usize,
    /// Exclusive end row index in burst `k`.
    pub k_line_end: usize,
    /// Continuous line shift `(t_start_{k+1} - t_start_k) / dt_az`.
    pub line_shift: f64,
    /// Integer row offset used for global continuous stitching.
    pub integer_row_shift: usize,
    /// Approximate overlap duration in seconds.
    pub overlap_duration_s: f64,
}

/// Result of a single ESD estimation pass across one or more adjacent burst overlaps.
#[derive(Debug, Clone, Copy)]
pub struct EsdEstimate {
    pub delta_l_px: f64,
    pub delta_phi_rad: f64,
    pub mean_delta_f_dc_hz: f64,
    pub weighted_coherence: f64,
    pub valid_pixels: usize,
}

/// Validates compatibility and computes the azimuth overlap window between burst `k` and `k+1`.
pub fn detect_burst_overlap(
    curr: &BurstPhysicsMeta,
    next: &BurstPhysicsMeta,
) -> Result<BurstOverlapWindow, BurstL2Error> {
    if curr.subswath != next.subswath {
        return Err(BurstL2Error::IncompatiblePair {
            field: "multi_burst_subswath".to_string(),
            master: curr.subswath.to_string(),
            secondary: next.subswath.to_string(),
        });
    }
    if curr.polarization != next.polarization {
        return Err(BurstL2Error::IncompatiblePair {
            field: "multi_burst_polarization".to_string(),
            master: curr.polarization.to_string(),
            secondary: next.polarization.to_string(),
        });
    }
    if curr.pass_direction != next.pass_direction {
        return Err(BurstL2Error::IncompatiblePair {
            field: "multi_burst_pass_direction".to_string(),
            master: curr.pass_direction.to_string(),
            secondary: next.pass_direction.to_string(),
        });
    }
    if curr.samples_per_burst != next.samples_per_burst {
        return Err(BurstL2Error::IncompatiblePair {
            field: "multi_burst_samples_per_burst".to_string(),
            master: curr.samples_per_burst.to_string(),
            secondary: next.samples_per_burst.to_string(),
        });
    }
    if (curr.azimuth_time_interval - next.azimuth_time_interval).abs() > 1e-9 {
        return Err(BurstL2Error::IncompatiblePair {
            field: "multi_burst_azimuth_time_interval".to_string(),
            master: format!("{:.12e}", curr.azimuth_time_interval),
            secondary: format!("{:.12e}", next.azimuth_time_interval),
        });
    }
    if (curr.range_sampling_rate - next.range_sampling_rate).abs() > 1.0 {
        return Err(BurstL2Error::IncompatiblePair {
            field: "multi_burst_range_sampling_rate".to_string(),
            master: format!("{:.3}", curr.range_sampling_rate),
            secondary: format!("{:.3}", next.range_sampling_rate),
        });
    }

    let dt_az = curr.azimuth_time_interval;
    let dt_start = next.burst_start_time.seconds_since(curr.burst_start_time);
    if !dt_start.is_finite() || dt_start <= 0.0 {
        return Err(BurstL2Error::InvalidRequest(format!(
            "adjacent bursts must have strictly increasing azimuth start time (dt={dt_start:.6} s)"
        )));
    }
    let line_shift = dt_start / dt_az;
    let integer_row_shift = line_shift.round() as usize;
    let k_line_start = integer_row_shift;
    let k_line_end = curr.lines_per_burst;
    let curr_stop_s = (curr.lines_per_burst.saturating_sub(1) as f64) * dt_az;
    let overlap_duration_s = curr_stop_s - dt_start;
    if overlap_duration_s <= 0.0 || k_line_start >= k_line_end {
        return Err(BurstL2Error::InvalidRequest(format!(
            "adjacent bursts have no positive temporal overlap (dt_start={dt_start:.4} s, dur={curr_stop_s:.4} s)"
        )));
    }
    Ok(BurstOverlapWindow {
        k_line_start,
        k_line_end,
        line_shift,
        integer_row_shift,
        overlap_duration_s,
    })
}

/// Evaluates instantaneous TOPS Doppler frequency `f_dc(l, s)` in Hz.
#[inline]
pub fn instantaneous_doppler_hz(ramp: &TopsRampParams, line: f64, sample: usize) -> f64 {
    let eta = line * ramp.dt_az;
    let d_eta = eta - ramp.eta_ref_per_sample[sample];
    ramp.k_t_per_sample[sample] * d_eta + ramp.f_dc_per_sample[sample]
}

/// Accumulates double-differential ESD statistics across one adjacent burst overlap slice.
///
/// `ovl_k` covers rows `[ovl.k_line_start, ovl.k_line_end)` of burst `k`.
/// `ovl_next` covers rows `[0, ovl.k_line_end - ovl.k_line_start)` of burst `k + 1`.
#[allow(clippy::too_many_arguments)]
pub fn accumulate_overlap_esd(
    ovl: &BurstOverlapWindow,
    ramp_k: &TopsRampParams,
    ramp_next: &TopsRampParams,
    ovl_k: &BurstFullResIfg,
    ovl_next: &BurstFullResIfg,
    min_coherence: f64,
    z_sum: &mut Complex64,
    w_mag_sum: &mut f64,
    w_df_sum: &mut f64,
    valid_pixels: &mut usize,
) {
    let samples = ovl_k.samples.min(ovl_next.samples);
    let rows_k = ovl_k.lines;
    let rows_n = ovl_next.lines;
    if rows_k == 0 || rows_n == 0 || samples == 0 {
        return;
    }

    // Fast 1x5 range boxcar coherence estimate inside each overlap slice for Cramér-Rao weighting.
    let half_w = 2usize;
    for r in 0..rows_k {
        let lk = (ovl.k_line_start + r) as f64;
        // Match nearest common azimuth sampling instant so fractional line_shift never shifts by 1 row.
        let rn_isize = (lk - ovl.line_shift).round() as isize;
        if rn_isize < 0 || rn_isize >= rows_n as isize {
            continue;
        }
        let rn = rn_isize as usize;
        let base_k = r * ovl_k.samples;
        let base_n = rn * ovl_next.samples;
        for s in 0..samples {
            let idx_k = base_k + s;
            let idx_n = base_n + s;
            let ik = ovl_k.ifg_complex[idx_k];
            let inext = ovl_next.ifg_complex[idx_n];
            if !(ik.re.is_finite()
                && ik.im.is_finite()
                && inext.re.is_finite()
                && inext.im.is_finite())
            {
                continue;
            }
            let c0 = s.saturating_sub(half_w);
            let c1 = (s + half_w).min(samples - 1);
            let (mut sk, mut mk, mut tk) = (Complex64::new(0.0, 0.0), 0.0f64, 0.0f64);
            let (mut sn, mut mn, mut tn) = (Complex64::new(0.0, 0.0), 0.0f64, 0.0f64);
            let mut n_box = 0usize;
            for cc in c0..=c1 {
                let jk = base_k + cc;
                let jn = base_n + cc;
                let a = ovl_k.ifg_complex[jk];
                let b = ovl_next.ifg_complex[jn];
                if a.re.is_finite() && a.im.is_finite() && b.re.is_finite() && b.im.is_finite() {
                    sk += Complex64::new(a.re as f64, a.im as f64);
                    mk += ovl_k.master_power[jk] as f64;
                    tk += ovl_k.secondary_power[jk] as f64;
                    sn += Complex64::new(b.re as f64, b.im as f64);
                    mn += ovl_next.master_power[jn] as f64;
                    tn += ovl_next.secondary_power[jn] as f64;
                    n_box += 1;
                }
            }
            if n_box == 0 || mk <= 0.0 || tk <= 0.0 || mn <= 0.0 || tn <= 0.0 {
                continue;
            }
            let coh_k = (sk.norm() / (mk * tk).sqrt()).clamp(0.0, 1.0);
            let coh_n = (sn.norm() / (mn * tn).sqrt()).clamp(0.0, 1.0);
            let coh = coh_k.min(coh_n);
            if coh < min_coherence {
                continue;
            }
            let fk = instantaneous_doppler_hz(ramp_k, lk, s);
            let fn_hz = instantaneous_doppler_hz(ramp_next, rn as f64, s);
            let df_hz = fk - fn_hz;
            if !df_hz.is_finite() || df_hz.abs() < 10.0 {
                continue;
            }
            let i_k = Complex64::new(ik.re as f64, ik.im as f64);
            let i_n = Complex64::new(inext.re as f64, inext.im as f64);
            let i_esd = i_k * i_n.conj();
            let mag = i_esd.norm();
            if !mag.is_finite() || mag <= 0.0 {
                continue;
            }
            // Cramér-Rao inverse-variance optimal weight.
            let g2 = coh * coh;
            let w = g2 / (1.0 - g2 + 1e-3);
            let w_mag = w * mag;
            *z_sum += i_esd * w;
            *w_mag_sum += w_mag;
            *w_df_sum += w_mag * df_hz;
            *valid_pixels += 1;
        }
    }
}

/// Converts accumulated double-differential ESD sums into a fine azimuth shift (pixels).
pub fn finalize_esd_estimate(
    z_sum: Complex64,
    w_mag_sum: f64,
    w_df_sum: f64,
    valid_pixels: usize,
    dt_az: f64,
) -> Option<EsdEstimate> {
    if valid_pixels == 0 || !w_mag_sum.is_finite() || w_mag_sum <= 0.0 || dt_az <= 0.0 {
        return None;
    }
    let mean_df_hz = w_df_sum / w_mag_sum;
    if !mean_df_hz.is_finite() || mean_df_hz.abs() < 10.0 {
        return None;
    }
    let delta_phi_rad = z_sum.im.atan2(z_sum.re);
    let delta_t_s = delta_phi_rad / (2.0 * std::f64::consts::PI * mean_df_hz);
    let delta_l_px = delta_t_s / dt_az;
    let weighted_coherence = (z_sum.norm() / w_mag_sum).clamp(0.0, 1.0);
    if !delta_l_px.is_finite() {
        return None;
    }
    Some(EsdEstimate {
        delta_l_px,
        delta_phi_rad,
        mean_delta_f_dc_hz: mean_df_hz,
        weighted_coherence,
        valid_pixels,
    })
}

/// Convenience estimator directly from two already-computed overlap complex interferograms
/// with known per-pixel coherence values (used by synthetic unit tests and direct callers).
#[allow(clippy::too_many_arguments)]
pub fn estimate_esd_from_complex_overlap(
    samples: usize,
    rows: usize,
    k_line_start: usize,
    line_shift: f64,
    ramp_k: &TopsRampParams,
    ramp_next: &TopsRampParams,
    ifg_k: &[Complex64],
    ifg_next: &[Complex64],
    coh: &[f64],
    min_coherence: f64,
) -> Option<EsdEstimate> {
    let total = samples.checked_mul(rows)?;
    if ifg_k.len() != total || ifg_next.len() != total || coh.len() != total {
        return None;
    }
    let mut z_sum = Complex64::new(0.0, 0.0);
    let mut w_mag_sum = 0.0f64;
    let mut w_df_sum = 0.0f64;
    let mut valid_pixels = 0usize;
    for r in 0..rows {
        let lk = (k_line_start + r) as f64;
        let ln = lk - line_shift;
        if ln < 0.0 {
            continue;
        }
        let base = r * samples;
        for s in 0..samples {
            let idx = base + s;
            let c = coh[idx];
            if !c.is_finite() || c < min_coherence {
                continue;
            }
            let ik = ifg_k[idx];
            let inext = ifg_next[idx];
            if !(ik.re.is_finite()
                && ik.im.is_finite()
                && inext.re.is_finite()
                && inext.im.is_finite())
            {
                continue;
            }
            let df_hz = instantaneous_doppler_hz(ramp_k, lk, s)
                - instantaneous_doppler_hz(ramp_next, ln, s);
            if !df_hz.is_finite() || df_hz.abs() < 10.0 {
                continue;
            }
            let i_esd = ik * inext.conj();
            let mag = i_esd.norm();
            if mag <= 0.0 {
                continue;
            }
            let g2 = c * c;
            let w = g2 / (1.0 - g2 + 1e-3);
            z_sum += i_esd * w;
            w_mag_sum += w * mag;
            w_df_sum += w * mag * df_hz;
            valid_pixels += 1;
        }
    }
    finalize_esd_estimate(z_sum, w_mag_sum, w_df_sum, valid_pixels, ramp_k.dt_az)
}
