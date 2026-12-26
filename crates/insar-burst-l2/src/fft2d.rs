use std::f64::consts::PI;

use num_complex::Complex64;

use crate::error::BurstL2Error;

/// In-place radix-2 Cooley-Tukey 1D FFT (`inverse = true` divides by `n`).
pub fn fft_1d_inplace(buf: &mut [Complex64], inverse: bool) -> Result<(), BurstL2Error> {
    let n = buf.len();
    if n == 0 || !n.is_power_of_two() {
        return Err(BurstL2Error::InvalidRequest(format!(
            "FFT length must be a non-zero power of two, got {n}"
        )));
    }
    if n == 1 {
        return Ok(());
    }

    // Bit-reversal permutation.
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            buf.swap(i, j);
        }
    }

    // Iterative Danielson-Lanczos butterflies.
    let sign = if inverse { 1.0 } else { -1.0 };
    let mut len = 2usize;
    while len <= n {
        let half = len >> 1;
        let angle = sign * (2.0 * PI) / (len as f64);
        let (ws, wc) = angle.sin_cos();
        let w_len = Complex64::new(wc, ws);

        let mut base = 0usize;
        while base < n {
            let mut w = Complex64::new(1.0, 0.0);
            for k in 0..half {
                let u = buf[base + k];
                let v = buf[base + k + half] * w;
                buf[base + k] = u + v;
                buf[base + k + half] = u - v;
                w *= w_len;
            }
            base += len;
        }
        len <<= 1;
    }

    if inverse {
        let inv_n = 1.0 / (n as f64);
        for x in buf.iter_mut() {
            *x *= inv_n;
        }
    }

    Ok(())
}

/// In-place square radix-2 2D FFT on a row-major `n x n` complex buffer.
pub fn fft_2d_inplace(buf: &mut [Complex64], n: usize, inverse: bool) -> Result<(), BurstL2Error> {
    if n == 0 || !n.is_power_of_two() {
        return Err(BurstL2Error::InvalidRequest(format!(
            "2D FFT dimension must be a non-zero power of two, got {n}"
        )));
    }
    let expected = n
        .checked_mul(n)
        .ok_or_else(|| BurstL2Error::ArithmeticOverflow("2D FFT buffer size".to_string()))?;
    if buf.len() != expected {
        return Err(BurstL2Error::InvalidRequest(format!(
            "2D FFT buffer length {} does not match {n}x{n}",
            buf.len()
        )));
    }

    for row in buf.chunks_exact_mut(n) {
        fft_1d_inplace(row, inverse)?;
    }
    transpose_square_inplace(buf, n);
    for row in buf.chunks_exact_mut(n) {
        fft_1d_inplace(row, inverse)?;
    }
    transpose_square_inplace(buf, n);
    Ok(())
}

fn transpose_square_inplace(buf: &mut [Complex64], n: usize) {
    for r in 0..n {
        for c in (r + 1)..n {
            buf.swap(r * n + c, c * n + r);
        }
    }
}
