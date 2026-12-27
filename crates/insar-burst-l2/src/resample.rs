use std::f64::consts::PI;

use num_complex::Complex32;

use crate::types::SincWindow;

/// Number of taps for the separable 2D sinc interpolator.
pub const SINC_TAPS: usize = 8;

/// Number of quantized fractional-offset bins in the L1-resident kernel LUT (32 KiB).
pub const LUT_BINS: usize = 1024;

/// CInt16 NoData sentinel reserved for RSLC pool outputs.
pub const CINT16_NODATA: (i16, i16) = (-32768, -32768);

/// Precomputed 8-tap windowed sinc kernel table for fractional offsets in `[0, 1)`.
#[derive(Debug, Clone)]
pub struct SincKernelLut {
    /// Row-major `LUT_BINS * SINC_TAPS` stored as `f32` (32 KiB total).
    weights: Vec<f32>,
}

impl SincKernelLut {
    /// Builds the normalized 8-tap kernel LUT for the selected window function.
    pub fn new(window: SincWindow) -> Self {
        let mut weights = vec![0.0f32; LUT_BINS * SINC_TAPS];
        let half = (SINC_TAPS / 2) as f64;
        for bin in 0..LUT_BINS {
            let delta = (bin as f64) / (LUT_BINS as f64);
            let mut row = [0.0f64; SINC_TAPS];
            let mut sum = 0.0f64;
            for (i, slot) in row.iter_mut().enumerate() {
                let k = (i as i32 - 3) as f64;
                let u = k - delta;
                let s = sinc(u);
                let w = match window {
                    SincWindow::Knab { nu } => knab_window(u, half, nu),
                    SincWindow::RaisedCosine { alpha } => raised_cosine_window(u, half, alpha),
                };
                let val = s * w;
                *slot = val;
                sum += val;
            }
            let inv = if sum.abs() > 1e-12 { 1.0 / sum } else { 1.0 };
            for i in 0..SINC_TAPS {
                weights[bin * SINC_TAPS + i] = (row[i] * inv) as f32;
            }
        }
        Self { weights }
    }

    #[inline]
    pub fn taps(&self, frac: f64) -> &[f32] {
        let clamped = frac.clamp(0.0, 1.0 - f64::EPSILON);
        let bin = ((clamped * LUT_BINS as f64) as usize).min(LUT_BINS - 1);
        let start = bin * SINC_TAPS;
        &self.weights[start..start + SINC_TAPS]
    }

    /// Evaluates 2D separable 8-tap sinc interpolation at continuous `(row, col)`.
    /// Returns `None` if the 8x8 support window leaves image bounds, leaves
    /// `[first_valid[r], last_valid[r]]`, or touches a non-finite (`NaN`) invalid sentinel.
    #[inline]
    #[allow(clippy::too_many_arguments)]
    pub fn interpolate_2d(
        &self,
        data: &[Complex32],
        width: usize,
        height: usize,
        first_valid: &[i32],
        last_valid: &[i32],
        row: f64,
        col: f64,
    ) -> Option<Complex32> {
        if !row.is_finite() || !col.is_finite() || width < SINC_TAPS || height < SINC_TAPS {
            return None;
        }
        let expected_len = width.checked_mul(height)?;
        if data.len() < expected_len || first_valid.len() < height || last_valid.len() < height {
            return None;
        }
        // Guard in f64 domain before casting to isize to prevent saturation and iy +/- 4 overflow.
        let max_row = (height - 5) as f64;
        let max_col = (width - 5) as f64;
        if row < 3.0 || col < 3.0 || row >= max_row + 1.0 || col >= max_col + 1.0 {
            return None;
        }
        let iy = row.floor() as usize;
        let ix = col.floor() as usize;
        if iy < 3 || ix < 3 || iy + 4 >= height || ix + 4 >= width {
            return None;
        }
        let r0_u = iy - 3;
        let r1_u = iy + 4;
        let c0_u = ix - 3;
        let c0_i = c0_u as i32;
        let c1_i = (ix + 4) as i32;

        // Verify entire 8x8 stencil lies strictly inside valid sample bounds on every row.
        for r in r0_u..=r1_u {
            let fv = first_valid[r];
            let lv = last_valid[r];
            if fv < 0 || c0_i < fv || c1_i > lv {
                return None;
            }
        }

        let wy = self.taps(row - iy as f64);
        let wx = self.taps(col - ix as f64);

        let mut acc_re = 0.0f32;
        let mut acc_im = 0.0f32;
        for (kr, &w_y) in wy.iter().enumerate() {
            let row_slice =
                &data[(r0_u + kr) * width + c0_u..(r0_u + kr) * width + c0_u + SINC_TAPS];
            let mut row_re = 0.0f32;
            let mut row_im = 0.0f32;
            for (kc, &w_x) in wx.iter().enumerate() {
                let z = row_slice[kc];
                if !z.re.is_finite() || !z.im.is_finite() {
                    return None;
                }
                row_re += w_x * z.re;
                row_im += w_x * z.im;
            }
            acc_re += w_y * row_re;
            acc_im += w_y * row_im;
        }
        if acc_re.is_finite() && acc_im.is_finite() {
            Some(Complex32::new(acc_re, acc_im))
        } else {
            None
        }
    }
}

/// Computes the global overflow-safe CInt16 quantization scale factor for a complex buffer.
/// Preserves phase and coherence strictly by scaling real and imaginary components equally.
pub fn compute_cint16_scale(max_abs_component: f32) -> f64 {
    if !max_abs_component.is_finite() || max_abs_component <= 32767.0 {
        1.0
    } else {
        32767.0 / (max_abs_component as f64)
    }
}

/// Quantizes a complex sample into CInt16 with `(-32768, -32768)` reserved strictly as NoData.
#[inline]
pub fn quantize_cint16(z: Option<Complex32>, scale: f64) -> (i16, i16) {
    match z {
        Some(v) if v.re.is_finite() && v.im.is_finite() => {
            let re = ((v.re as f64) * scale).round().clamp(-32767.0, 32767.0) as i16;
            let im = ((v.im as f64) * scale).round().clamp(-32767.0, 32767.0) as i16;
            (re, im)
        }
        _ => CINT16_NODATA,
    }
}

#[inline]
fn sinc(u: f64) -> f64 {
    if u.abs() < 1e-12 {
        1.0
    } else {
        (PI * u).sin() / (PI * u)
    }
}

#[inline]
fn knab_window(u: f64, half: f64, nu: f64) -> f64 {
    let ratio = u / half;
    let rad = (1.0 - ratio * ratio).max(0.0).sqrt();
    let arg = 4.0 * PI * nu;
    (arg * rad).cosh() / arg.cosh()
}

#[inline]
fn raised_cosine_window(u: f64, half: f64, alpha: f64) -> f64 {
    let a = alpha.clamp(0.0, 1.0);
    let r = (u / half).abs();
    if r >= 1.0 {
        return 0.0;
    }
    if a <= 1e-12 || r <= 1.0 - a {
        return 1.0;
    }
    0.5 * (1.0 + (PI * (r - (1.0 - a)) / a).cos())
}
