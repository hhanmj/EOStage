use std::f32::consts::PI;
use std::fs::File;
use std::io::BufWriter;
use std::path::Path;

use crate::error::BurstL2Error;

const MAX_PREVIEW_EDGE: usize = 2048;
const LEGEND_HEIGHT: usize = 52;

/// Renders a cyclic scientific wrapped-phase preview PNG (`[-pi, +pi] rad`)
/// with transparent NoData and an optional bottom colorbar legend.
pub fn write_wrapped_phase_preview(
    path: &Path,
    width: usize,
    height: usize,
    wrapped_phase: &[f32],
    wavelength_m: f64,
) -> Result<(), BurstL2Error> {
    write_wrapped_phase_preview_with_legend(path, width, height, wrapped_phase, wavelength_m, true)
}

/// Renders a cyclic scientific wrapped-phase preview PNG (`[-pi, +pi] rad`)
/// with transparent NoData, optionally omitting the burned-in legend bar.
pub fn write_wrapped_phase_preview_with_legend(
    path: &Path,
    width: usize,
    height: usize,
    wrapped_phase: &[f32],
    wavelength_m: f64,
    include_legend: bool,
) -> Result<(), BurstL2Error> {
    let (pw, ph, down) = downsample_phase(width, height, wrapped_phase, MAX_PREVIEW_EDGE);
    let legend_h = if include_legend { LEGEND_HEIGHT } else { 0 };
    let total_h = ph + legend_h;
    let mut rgba = vec![0u8; pw * total_h * 4];

    for y in 0..ph {
        for x in 0..pw {
            let v = down[y * pw + x];
            if !v.is_finite() {
                continue; // stays transparent (0,0,0,0)
            }
            let t = ((v + PI) / (2.0 * PI)).rem_euclid(1.0);
            let [r, g, b] = twilight_shifted_rgb(t);
            let idx = (y * pw + x) * 4;
            rgba[idx] = r;
            rgba[idx + 1] = g;
            rgba[idx + 2] = b;
            rgba[idx + 3] = 255;
        }
    }

    if include_legend {
        let half_lam_cm = wavelength_m * 50.0;
        let caption = format!(
            "WRAPPED PHASE [-PI, +PI] RAD  (1 CYCLE = {:.2} CM LOS)",
            half_lam_cm
        );
        draw_legend_bar(
            &mut rgba,
            pw,
            ph,
            LEGEND_HEIGHT,
            twilight_shifted_rgb,
            "-PI",
            "0",
            "+PI",
            &caption,
        );
    }

    encode_rgba_png(path, pw, total_h, &rgba)
}

/// Renders a diverging `RdBu_r` LOS displacement preview PNG (`[-clip_mm, +clip_mm]`).
/// Sign parity with MintPy: negative (subsidence / away) = deep blue `#053061`,
/// zero = white `#f7f6f6`, positive (uplift / toward) = deep red `#67001f`.
pub fn write_los_displacement_preview_with_legend(
    path: &Path,
    width: usize,
    height: usize,
    los_mm: &[f32],
    clip_abs_mm: f64,
    include_legend: bool,
) -> Result<(), BurstL2Error> {
    let (pw, ph, down) = downsample_scalar(width, height, los_mm, MAX_PREVIEW_EDGE);
    let legend_h = if include_legend { LEGEND_HEIGHT } else { 0 };
    let total_h = ph + legend_h;
    let mut rgba = vec![0u8; pw * total_h * 4];
    let bound = if clip_abs_mm.is_finite() && clip_abs_mm > 1e-6 {
        clip_abs_mm as f32
    } else {
        1.0
    };

    for y in 0..ph {
        for x in 0..pw {
            let v = down[y * pw + x];
            if !v.is_finite() {
                continue;
            }
            let t = ((v + bound) / (2.0 * bound)).clamp(0.0, 1.0);
            let [r, g, b] = rdbu_r_rgb(t);
            let idx = (y * pw + x) * 4;
            rgba[idx] = r;
            rgba[idx + 1] = g;
            rgba[idx + 2] = b;
            rgba[idx + 3] = 255;
        }
    }

    if include_legend {
        let left = format!("-{:.1}", bound);
        let right = format!("+{:.1}", bound);
        draw_legend_bar(
            &mut rgba,
            pw,
            ph,
            LEGEND_HEIGHT,
            rdbu_r_rgb,
            &left,
            "0.0",
            &right,
            "LOS DISPLACEMENT [MM]  (BLUE = AWAY, RED = TOWARD)",
        );
    }

    encode_rgba_png(path, pw, total_h, &rgba)
}

/// Renders an unwrapped phase preview PNG (`[-clip_rad, +clip_rad]`) using `RdBu_r`.
pub fn write_unwrapped_phase_preview_with_legend(
    path: &Path,
    width: usize,
    height: usize,
    unwrapped_rad: &[f32],
    clip_abs_rad: f64,
    include_legend: bool,
) -> Result<(), BurstL2Error> {
    let (pw, ph, down) = downsample_scalar(width, height, unwrapped_rad, MAX_PREVIEW_EDGE);
    let legend_h = if include_legend { LEGEND_HEIGHT } else { 0 };
    let total_h = ph + legend_h;
    let mut rgba = vec![0u8; pw * total_h * 4];
    let bound = if clip_abs_rad.is_finite() && clip_abs_rad > 1e-6 {
        clip_abs_rad as f32
    } else {
        PI
    };

    for y in 0..ph {
        for x in 0..pw {
            let v = down[y * pw + x];
            if !v.is_finite() {
                continue;
            }
            let t = ((v + bound) / (2.0 * bound)).clamp(0.0, 1.0);
            let [r, g, b] = rdbu_r_rgb(t);
            let idx = (y * pw + x) * 4;
            rgba[idx] = r;
            rgba[idx + 1] = g;
            rgba[idx + 2] = b;
            rgba[idx + 3] = 255;
        }
    }

    if include_legend {
        let left = format!("-{:.1}", bound);
        let right = format!("+{:.1}", bound);
        draw_legend_bar(
            &mut rgba,
            pw,
            ph,
            LEGEND_HEIGHT,
            rdbu_r_rgb,
            &left,
            "0.0",
            &right,
            "UNWRAPPED PHASE [RAD]",
        );
    }

    encode_rgba_png(path, pw, total_h, &rgba)
}

/// Renders a Viridis `[0.0, 1.0]` coherence preview PNG with transparent NoData and legend.
pub fn write_coherence_preview(
    path: &Path,
    width: usize,
    height: usize,
    coherence: &[f32],
) -> Result<(), BurstL2Error> {
    write_coherence_preview_with_legend(path, width, height, coherence, true)
}

/// Renders a Viridis `[0.0, 1.0]` coherence preview PNG with transparent NoData,
/// optionally omitting the burned-in legend bar.
pub fn write_coherence_preview_with_legend(
    path: &Path,
    width: usize,
    height: usize,
    coherence: &[f32],
    include_legend: bool,
) -> Result<(), BurstL2Error> {
    let (pw, ph, down) = downsample_scalar(width, height, coherence, MAX_PREVIEW_EDGE);
    let legend_h = if include_legend { LEGEND_HEIGHT } else { 0 };
    let total_h = ph + legend_h;
    let mut rgba = vec![0u8; pw * total_h * 4];

    for y in 0..ph {
        for x in 0..pw {
            let v = down[y * pw + x];
            if !v.is_finite() {
                continue;
            }
            let [r, g, b] = viridis_rgb(v.clamp(0.0, 1.0));
            let idx = (y * pw + x) * 4;
            rgba[idx] = r;
            rgba[idx + 1] = g;
            rgba[idx + 2] = b;
            rgba[idx + 3] = 255;
        }
    }

    if include_legend {
        draw_legend_bar(
            &mut rgba,
            pw,
            ph,
            LEGEND_HEIGHT,
            viridis_rgb,
            "0.0",
            "0.5",
            "1.0",
            "COHERENCE [0, 1]",
        );
    }

    encode_rgba_png(path, pw, total_h, &rgba)
}

pub(crate) fn encode_rgba_png(
    path: &Path,
    width: usize,
    height: usize,
    rgba: &[u8],
) -> Result<(), BurstL2Error> {
    let file = File::create(path)
        .map_err(|e| BurstL2Error::io(format!("create PNG '{}'", path.display()), e))?;
    let mut w = BufWriter::new(file);
    let mut encoder = png::Encoder::new(&mut w, width as u32, height as u32);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder
        .write_header()
        .map_err(|e| BurstL2Error::PngEncode(e.to_string()))?;
    writer
        .write_image_data(rgba)
        .map_err(|e| BurstL2Error::PngEncode(e.to_string()))?;
    writer
        .finish()
        .map_err(|e| BurstL2Error::PngEncode(e.to_string()))?;
    let file = w
        .into_inner()
        .map_err(|e| BurstL2Error::io("flush PNG", e.into_error()))?;
    file.sync_all()
        .map_err(|e| BurstL2Error::io("sync PNG", e))?;
    Ok(())
}

/// Phase-preserving complex unit-vector box downsampling so cyclic fringes never wash out.
fn downsample_phase(
    width: usize,
    height: usize,
    data: &[f32],
    max_edge: usize,
) -> (usize, usize, Vec<f32>) {
    let scale = if width.max(height) > max_edge {
        width.max(height).div_ceil(max_edge)
    } else {
        1
    };
    if scale == 1 {
        return (width, height, data.to_vec());
    }
    let pw = width.div_ceil(scale);
    let ph = height.div_ceil(scale);
    let mut out = vec![f32::NAN; pw * ph];
    for py in 0..ph {
        let y0 = py * scale;
        let y1 = (y0 + scale).min(height);
        for px in 0..pw {
            let x0 = px * scale;
            let x1 = (x0 + scale).min(width);
            let mut sum_c = 0.0f32;
            let mut sum_s = 0.0f32;
            let mut n = 0usize;
            for y in y0..y1 {
                for x in x0..x1 {
                    let v = data[y * width + x];
                    if v.is_finite() {
                        let (s, c) = v.sin_cos();
                        sum_s += s;
                        sum_c += c;
                        n += 1;
                    }
                }
            }
            if n > 0 {
                out[py * pw + px] = sum_s.atan2(sum_c);
            }
        }
    }
    (pw, ph, out)
}

fn downsample_scalar(
    width: usize,
    height: usize,
    data: &[f32],
    max_edge: usize,
) -> (usize, usize, Vec<f32>) {
    let scale = if width.max(height) > max_edge {
        width.max(height).div_ceil(max_edge)
    } else {
        1
    };
    if scale == 1 {
        return (width, height, data.to_vec());
    }
    let pw = width.div_ceil(scale);
    let ph = height.div_ceil(scale);
    let mut out = vec![f32::NAN; pw * ph];
    for py in 0..ph {
        let y0 = py * scale;
        let y1 = (y0 + scale).min(height);
        for px in 0..pw {
            let x0 = px * scale;
            let x1 = (x0 + scale).min(width);
            let mut sum = 0.0f32;
            let mut n = 0usize;
            for y in y0..y1 {
                for x in x0..x1 {
                    let v = data[y * width + x];
                    if v.is_finite() {
                        sum += v;
                        n += 1;
                    }
                }
            }
            if n > 0 {
                out[py * pw + px] = sum / (n as f32);
            }
        }
    }
    (pw, ph, out)
}

/// Smooth periodic Twilight-shifted-inspired cyclic colormap for wrapped phase `[0, 1]`.
pub fn twilight_shifted_rgb(t: f32) -> [u8; 3] {
    const STOPS: [[f32; 3]; 9] = [
        [47.0, 20.0, 54.0],
        [98.0, 62.0, 146.0],
        [89.0, 134.0, 198.0],
        [152.0, 193.0, 217.0],
        [226.0, 217.0, 226.0],
        [216.0, 165.0, 128.0],
        [191.0, 92.0, 82.0],
        [123.0, 38.0, 74.0],
        [47.0, 20.0, 54.0],
    ];
    sample_stops_slice(&STOPS, t.rem_euclid(1.0))
}

/// Perceptually uniform Viridis colormap over `[0, 1]`.
pub fn viridis_rgb(t: f32) -> [u8; 3] {
    const STOPS: [[f32; 3]; 9] = [
        [68.0, 1.0, 84.0],
        [72.0, 40.0, 120.0],
        [62.0, 74.0, 137.0],
        [49.0, 104.0, 142.0],
        [38.0, 130.0, 142.0],
        [31.0, 158.0, 137.0],
        [53.0, 183.0, 121.0],
        [109.0, 205.0, 89.0],
        [253.0, 231.0, 37.0],
    ];
    sample_stops_slice(&STOPS, t.clamp(0.0, 1.0))
}

/// Exact 17-stop Google `turbo_r` colormap (reversed Turbo) for classic InSAR
/// LOS velocity / displacement rendering:
/// `0.0` (negative = subsidence / away) = deep red `#7a0403`,
/// `0.5` (zero = stable) = green `#a4fc3c`,
/// `1.0` (positive = uplift / toward) = deep blue `#30123b`.
pub fn turbo_r_rgb(t: f32) -> [u8; 3] {
    const STOPS: [[f32; 3]; 17] = [
        [122.0, 4.0, 3.0],    // #7a0403
        [163.0, 18.0, 1.0],   // #a31201
        [199.0, 39.0, 3.0],   // #c72703
        [226.0, 67.0, 10.0],  // #e2430a
        [244.0, 101.0, 22.0], // #f46516
        [251.0, 140.0, 39.0], // #fb8c27
        [249.0, 181.0, 56.0], // #f9b538
        [234.0, 217.0, 57.0], // #ead939
        [164.0, 252.0, 60.0], // #a4fc3c
        [109.0, 254.0, 98.0], // #6dfe62
        [50.0, 242.0, 152.0], // #32f298
        [24.0, 215.0, 203.0], // #18d7cb
        [30.0, 178.0, 236.0], // #1eb2ec
        [62.0, 134.0, 250.0], // #3e86fa
        [70.0, 90.0, 205.0],  // #465acd
        [62.0, 53.0, 142.0],  // #3e358e
        [48.0, 18.0, 59.0],   // #30123b
    ];
    sample_stops_slice(&STOPS, t.clamp(0.0, 1.0))
}

/// Exact 11-stop `RdBu_r` diverging colormap matching MintPy velocity preview:
/// `0.0` (negative = subsidence / away from radar) = `#053061` (deep blue),
/// `0.5` (zero) = `#f7f6f6` (white),
/// `1.0` (positive = uplift / toward radar) = `#67001f` (deep red).
pub fn rdbu_r_rgb(t: f32) -> [u8; 3] {
    const STOPS: [[f32; 3]; 11] = [
        [5.0, 48.0, 97.0],     // #053061
        [32.0, 101.0, 171.0],  // #2065ab
        [67.0, 147.0, 195.0],  // #4393c3
        [144.0, 196.0, 221.0], // #90c4dd
        [209.0, 229.0, 240.0], // #d1e5f0
        [247.0, 246.0, 246.0], // #f7f6f6
        [253.0, 219.0, 199.0], // #fddbc7
        [243.0, 164.0, 129.0], // #f3a481
        [214.0, 96.0, 77.0],   // #d6604d
        [177.0, 24.0, 43.0],   // #b1182b
        [103.0, 0.0, 31.0],    // #67001f
    ];
    sample_stops_slice(&STOPS, t.clamp(0.0, 1.0))
}

fn sample_stops_slice(stops: &[[f32; 3]], t: f32) -> [u8; 3] {
    let pos = t * ((stops.len() - 1) as f32);
    let i0 = (pos.floor() as usize).min(stops.len() - 2);
    let f = pos - (i0 as f32);
    let a = stops[i0];
    let b = stops[i0 + 1];
    [
        (a[0] + (b[0] - a[0]) * f).round().clamp(0.0, 255.0) as u8,
        (a[1] + (b[1] - a[1]) * f).round().clamp(0.0, 255.0) as u8,
        (a[2] + (b[2] - a[2]) * f).round().clamp(0.0, 255.0) as u8,
    ]
}

#[allow(clippy::too_many_arguments)]
fn draw_legend_bar(
    rgba: &mut [u8],
    width: usize,
    y_start: usize,
    bar_height: usize,
    cmap: fn(f32) -> [u8; 3],
    left_label: &str,
    mid_label: &str,
    right_label: &str,
    caption: &str,
) {
    // Dark slate legend background
    for y in y_start..y_start + bar_height {
        for x in 0..width {
            let idx = (y * width + x) * 4;
            rgba[idx] = 18;
            rgba[idx + 1] = 22;
            rgba[idx + 2] = 28;
            rgba[idx + 3] = 255;
        }
    }

    let pad = (width / 10).clamp(16, 64).min(width / 4);
    let bar_w = width.saturating_sub(pad * 2);
    if bar_w >= 8 {
        let strip_y0 = y_start + 10;
        let strip_y1 = y_start + 22;
        for x in 0..bar_w {
            let t = x as f32 / ((bar_w - 1).max(1) as f32);
            let [r, g, b] = cmap(t);
            for y in strip_y0..strip_y1 {
                let idx = (y * width + pad + x) * 4;
                rgba[idx] = r;
                rgba[idx + 1] = g;
                rgba[idx + 2] = b;
                rgba[idx + 3] = 255;
            }
        }
    }

    let label_y = y_start + 26;
    draw_text(rgba, width, y_start + bar_height, pad, label_y, left_label);
    let mid_x = width.saturating_sub(mid_label.len() * 6) / 2;
    draw_text(rgba, width, y_start + bar_height, mid_x, label_y, mid_label);
    let right_w = right_label.len() * 6;
    let right_x = width.saturating_sub(pad + right_w);
    draw_text(
        rgba,
        width,
        y_start + bar_height,
        right_x,
        label_y,
        right_label,
    );

    let cap_y = y_start + 38;
    let cap_w = caption.len() * 6;
    let cap_x = width.saturating_sub(cap_w) / 2;
    draw_text(rgba, width, y_start + bar_height, cap_x, cap_y, caption);
}

fn draw_text(rgba: &mut [u8], width: usize, height: usize, x0: usize, y0: usize, text: &str) {
    let mut cx = x0;
    for ch in text.bytes() {
        let glyph = glyph_5x7(ch.to_ascii_uppercase());
        for (ry, row_bits) in glyph.iter().enumerate() {
            let py = y0 + ry;
            if py >= height {
                continue;
            }
            for rx in 0..5 {
                if (row_bits >> (4 - rx)) & 1 == 1 {
                    let px = cx + rx;
                    if px < width {
                        let idx = (py * width + px) * 4;
                        rgba[idx] = 232;
                        rgba[idx + 1] = 236;
                        rgba[idx + 2] = 242;
                        rgba[idx + 3] = 255;
                    }
                }
            }
        }
        cx += 6;
    }
}

fn glyph_5x7(ch: u8) -> [u8; 7] {
    match ch {
        b'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        b'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        b'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        b'D' => [0x1C, 0x12, 0x11, 0x11, 0x11, 0x12, 0x1C],
        b'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        b'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        b'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        b'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        b'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        b'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        b'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        b'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        b'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        b'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        b'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        b'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        b'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        b'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        b'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
        b'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        b'0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        b'1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        b'2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
        b'3' => [0x1E, 0x01, 0x01, 0x0E, 0x01, 0x01, 0x1E],
        b'4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        b'5' => [0x1F, 0x10, 0x10, 0x1E, 0x01, 0x01, 0x1E],
        b'6' => [0x0E, 0x10, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        b'7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        b'8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        b'9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x01, 0x0E],
        b'-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        b'+' => [0x00, 0x04, 0x04, 0x1F, 0x04, 0x04, 0x00],
        b'=' => [0x00, 0x00, 0x1F, 0x00, 0x1F, 0x00, 0x00],
        b'.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
        b',' => [0x00, 0x00, 0x00, 0x00, 0x04, 0x04, 0x08],
        b'[' => [0x0E, 0x08, 0x08, 0x08, 0x08, 0x08, 0x0E],
        b']' => [0x0E, 0x02, 0x02, 0x02, 0x02, 0x02, 0x0E],
        b'(' => [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02],
        b')' => [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08],
        _ => [0x00; 7],
    }
}
