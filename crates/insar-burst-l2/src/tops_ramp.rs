use std::f64::consts::PI;

use insar_s1_safe::types::UtcTimestamp;
use num_complex::Complex32;

use crate::error::BurstL2Error;
use crate::geometry::C_LIGHT;
use crate::orbit::OrbitInterpolator;
use crate::xml_meta::{AzimuthFmRate, BurstPhysicsMeta, DcEstimate};

/// Precomputed TOPS azimuth deramp/reramp ramp parameters for one Sentinel-1 IW burst.
///
/// Follows the ESA Sentinel-1 TOPS SLC Deramping Technical Note (COPE-GSEG-EOPG-TN-14-0025):
/// - `azimuthFmRatePolynomial` stores negative FM rates (`K_a(tau) < 0` in Hz/s); we normalize
///   `k_a(tau) = |K_a(tau)| > 0`.
/// - Steering rate `k_psi` is converted from `deg/s` to `rad/s`, giving
///   `k_s = 2 v_s / lambda * k_psi > 0`.
/// - Effective focused ramp rate is `k_t(tau) = k_a(tau) * k_s / (k_a(tau) + k_s) > 0`.
/// - Reference slant-range time `tau_ref` is the mid-swath slant-range time.
/// - Reference zero-Doppler time offset (with burst start at 0, center at `eta_c`) is:
///   `eta_ref(tau) = eta_c + (f_dc(tau) / k_a(tau) - f_dc(tau_ref) / k_a(tau_ref))`.
/// - Ramp phase is:
///   `phi_ramp(eta, tau) = pi * k_t(tau) * (eta - eta_ref(tau))^2 + 2*pi * f_dc(tau) * (eta - eta_ref(tau))`.
/// - Deramping multiplies by `exp(-j * phi_ramp(eta_s, tau_s))` on the secondary grid;
///   reramping multiplies by `exp(+j * phi_ramp(eta_s, tau_s))` at the mapped secondary coordinates.
#[derive(Debug, Clone)]
pub struct TopsRampParams {
    pub k_s: f64,
    pub eta_c: f64,
    pub dt_az: f64,
    pub tau_0: f64,
    pub tau_ref: f64,
    pub fs_range: f64,
    pub k_t_per_sample: Vec<f64>,
    pub eta_ref_per_sample: Vec<f64>,
    pub f_dc_per_sample: Vec<f64>,
    fm_t0: f64,
    fm_coeffs: Vec<f64>,
    dc_t0: f64,
    dc_coeffs: Vec<f64>,
    fdc_over_ka_ref: f64,
}

impl TopsRampParams {
    /// Constructs ramp parameters from burst XML metadata and interpolated orbit velocity at burst mid-time.
    pub fn from_meta(
        meta: &BurstPhysicsMeta,
        orbit: &OrbitInterpolator,
    ) -> Result<Self, BurstL2Error> {
        let eta_mid = meta.burst_mid_time_offset_s();
        let sv_mid = orbit.evaluate_offset(meta.burst_start_time, eta_mid)?;
        let v_s = (sv_mid.vel[0] * sv_mid.vel[0]
            + sv_mid.vel[1] * sv_mid.vel[1]
            + sv_mid.vel[2] * sv_mid.vel[2])
            .sqrt();
        let lambda = C_LIGHT / meta.radar_frequency;
        let k_psi_rad_s = meta.azimuth_steering_rate_deg_s.to_radians();
        let k_s = 2.0 * v_s / lambda * k_psi_rad_s;
        if !k_s.is_finite() || k_s <= 0.0 {
            return Err(BurstL2Error::XmlParse(format!(
                "invalid TOPS steering Doppler rate k_s={k_s}"
            )));
        }

        let burst_mid_ts = meta.burst_start_time.add_seconds(eta_mid)?;
        let fm = select_nearest_fm(&meta.fm_rates, burst_mid_ts)?;
        let dc = select_nearest_dc(&meta.dc_estimates, burst_mid_ts)?;
        let dc_coeffs = select_dc_coeffs(dc);

        Self::from_polynomials(
            k_s,
            eta_mid,
            meta.azimuth_time_interval,
            meta.slant_range_time,
            meta.range_sampling_rate,
            meta.samples_per_burst,
            fm.t0,
            fm.coeffs.clone(),
            dc.t0,
            dc_coeffs,
        )
    }

    /// Direct constructor for analytic synthetic testing and verification.
    #[allow(clippy::too_many_arguments)]
    pub fn from_polynomials(
        k_s: f64,
        eta_c: f64,
        dt_az: f64,
        tau_0: f64,
        fs_range: f64,
        samples: usize,
        fm_t0: f64,
        fm_coeffs: Vec<f64>,
        dc_t0: f64,
        dc_coeffs: Vec<f64>,
    ) -> Result<Self, BurstL2Error> {
        if samples == 0 {
            return Err(BurstL2Error::XmlParse(
                "samples must be non-zero for TOPS ramp construction".to_string(),
            ));
        }
        if !k_s.is_finite() || k_s <= 0.0 {
            return Err(BurstL2Error::XmlParse(format!(
                "invalid TOPS steering rate k_s={k_s}"
            )));
        }
        if !fs_range.is_finite() || fs_range <= 0.0 {
            return Err(BurstL2Error::XmlParse(format!(
                "invalid range sampling rate fs_range={fs_range}"
            )));
        }

        // Mid-swath reference slant-range time per TN-14-0025 Rev 3 Eq. 6.
        let tau_ref = tau_0 + 0.5 * (samples.saturating_sub(1) as f64) / fs_range;
        let k_a_ref = eval_ka_pos(&fm_coeffs, tau_ref - fm_t0)?;
        let f_dc_ref = eval_poly(&dc_coeffs, tau_ref - dc_t0);
        let fdc_over_ka_ref = f_dc_ref / k_a_ref;

        let mut k_t_per_sample = Vec::with_capacity(samples);
        let mut eta_ref_per_sample = Vec::with_capacity(samples);
        let mut f_dc_per_sample = Vec::with_capacity(samples);
        for s in 0..samples {
            let tau = tau_0 + (s as f64) / fs_range;
            let k_a = eval_ka_pos(&fm_coeffs, tau - fm_t0)?;
            let k_t = (k_a * k_s) / (k_a + k_s);
            let f_dc = eval_poly(&dc_coeffs, tau - dc_t0);
            let eta_ref = eta_c + (f_dc / k_a - fdc_over_ka_ref);
            k_t_per_sample.push(k_t);
            eta_ref_per_sample.push(eta_ref);
            f_dc_per_sample.push(f_dc);
        }

        Ok(Self {
            k_s,
            eta_c,
            dt_az,
            tau_0,
            tau_ref,
            fs_range,
            k_t_per_sample,
            eta_ref_per_sample,
            f_dc_per_sample,
            fm_t0,
            fm_coeffs,
            dc_t0,
            dc_coeffs,
            fdc_over_ka_ref,
        })
    }

    /// Evaluates `phi_ramp` (radians) at exact integer grid coordinates `(line, sample)`.
    #[inline]
    pub fn phi_ramp_grid(&self, line: usize, sample: usize) -> f64 {
        let eta = (line as f64) * self.dt_az;
        let d_eta = eta - self.eta_ref_per_sample[sample];
        let k_t = self.k_t_per_sample[sample];
        let f_dc = self.f_dc_per_sample[sample];
        PI * k_t * d_eta * d_eta + 2.0 * PI * f_dc * d_eta
    }

    /// Evaluates `phi_ramp` (radians) at continuous burst-local coordinates `(line, sample)`.
    #[inline]
    pub fn phi_ramp_continuous(&self, line: f64, sample: f64) -> Result<f64, BurstL2Error> {
        let eta = line * self.dt_az;
        let tau = self.tau_0 + sample / self.fs_range;
        let k_a = eval_ka_pos(&self.fm_coeffs, tau - self.fm_t0)?;
        let k_t = (k_a * self.k_s) / (k_a + self.k_s);
        let f_dc = eval_poly(&self.dc_coeffs, tau - self.dc_t0);
        let eta_ref = self.eta_c + (f_dc / k_a - self.fdc_over_ka_ref);
        let d_eta = eta - eta_ref;
        Ok(PI * k_t * d_eta * d_eta + 2.0 * PI * f_dc * d_eta)
    }

    /// Multiplies a sample by `exp(-j * phi_ramp)` to shift the burst azimuth spectrum to baseband.
    #[inline]
    pub fn deramp_sample(&self, z: Complex32, line: usize, sample: usize) -> Complex32 {
        let phi = self.phi_ramp_grid(line, sample);
        let (sin_p, cos_p) = phi.sin_cos();
        let w = Complex32::new(cos_p as f32, -sin_p as f32);
        z * w
    }

    /// Multiplies a resampled sample by `exp(+j * phi_ramp)` evaluated at the mapped secondary coordinates.
    #[inline]
    pub fn reramp_sample(
        &self,
        z: Complex32,
        line: f64,
        sample: f64,
    ) -> Result<Complex32, BurstL2Error> {
        let phi = self.phi_ramp_continuous(line, sample)?;
        let (sin_p, cos_p) = phi.sin_cos();
        let w = Complex32::new(cos_p as f32, sin_p as f32);
        Ok(z * w)
    }
}

fn eval_ka_pos(coeffs: &[f64], dt: f64) -> Result<f64, BurstL2Error> {
    let raw = eval_poly(coeffs, dt);
    let mag = raw.abs();
    if !mag.is_finite() || mag < 1e-6 {
        return Err(BurstL2Error::XmlParse(format!(
            "invalid azimuth FM rate value: {raw}"
        )));
    }
    Ok(mag)
}

#[inline]
fn eval_poly(coeffs: &[f64], x: f64) -> f64 {
    let mut acc = 0.0f64;
    for &c in coeffs.iter().rev() {
        acc = acc * x + c;
    }
    acc
}

fn select_nearest_fm(
    list: &[AzimuthFmRate],
    target: UtcTimestamp,
) -> Result<&AzimuthFmRate, BurstL2Error> {
    list.iter()
        .min_by(|a, b| {
            a.azimuth_time
                .seconds_since(target)
                .abs()
                .total_cmp(&b.azimuth_time.seconds_since(target).abs())
        })
        .ok_or_else(|| BurstL2Error::XmlParse("azimuthFmRateList is empty".to_string()))
}

fn select_nearest_dc(
    list: &[DcEstimate],
    target: UtcTimestamp,
) -> Result<&DcEstimate, BurstL2Error> {
    list.iter()
        .min_by(|a, b| {
            a.azimuth_time
                .seconds_since(target)
                .abs()
                .total_cmp(&b.azimuth_time.seconds_since(target).abs())
        })
        .ok_or_else(|| BurstL2Error::XmlParse("dcEstimateList is empty".to_string()))
}

fn select_dc_coeffs(dc: &DcEstimate) -> Vec<f64> {
    let data_nonzero = !dc.data_poly.is_empty() && dc.data_poly.iter().any(|&v| v.abs() > 1e-12);
    if data_nonzero {
        dc.data_poly.clone()
    } else {
        dc.geometry_poly.clone()
    }
}
