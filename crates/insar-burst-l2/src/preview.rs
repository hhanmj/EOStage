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

/// Renders a diverging Crameri `roma` LOS displacement preview PNG (`[-clip_mm, +clip_mm]`).
/// Sign convention (red-negative / blue-positive): negative (subsidence / away) = deep red,
/// zero = pale neutral green-cream at LUT midpoint 0.5, positive (uplift / toward) = deep blue.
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
        clip_abs_mm
    } else {
        2.0
    };
    let stretch = insar_colormap::ZeroAnchoredStretch::symmetric(bound);

    for y in 0..ph {
        for x in 0..pw {
            let v = down[y * pw + x];
            if !v.is_finite() {
                continue;
            }
            let u = stretch.normalize(f64::from(v));
            let [r, g, b] = insar_colormap::sample_rgb("roma", u);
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
            roma_rgb,
            &left,
            "0.0",
            &right,
            "LOS DISPLACEMENT [MM]  (RED = AWAY, BLUE = TOWARD)",
        );
    }

    encode_rgba_png(path, pw, total_h, &rgba)
}

/// Renders an unwrapped phase preview PNG (`[-clip_rad, +clip_rad]`) using Crameri `roma`.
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
        clip_abs_rad
    } else {
        f64::from(PI)
    };
    let stretch = insar_colormap::ZeroAnchoredStretch::symmetric(bound);

    for y in 0..ph {
        for x in 0..pw {
            let v = down[y * pw + x];
            if !v.is_finite() {
                continue;
            }
            let u = stretch.normalize(f64::from(v));
            let [r, g, b] = insar_colormap::sample_rgb("roma", u);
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
            roma_rgb,
            &left,
            "0.0",
            &right,
            "UNWRAPPED PHASE [RAD]",
        );
    }

    encode_rgba_png(path, pw, total_h, &rgba)
}

/// Renders a Crameri `oslo` `[0.0, 1.0]` coherence preview PNG with transparent NoData and legend.
pub fn write_coherence_preview(
    path: &Path,
    width: usize,
    height: usize,
    coherence: &[f32],
) -> Result<(), BurstL2Error> {
    write_coherence_preview_with_legend(path, width, height, coherence, true)
}

/// Renders a Crameri `oslo` `[0.0, 1.0]` coherence preview PNG with transparent NoData,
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
            let [r, g, b] = oslo_rgb(v.clamp(0.0, 1.0));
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
            oslo_rgb,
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

/// Crameri v8.0.1 `roma` diverging colormap (red-negative / blue-positive).
pub fn roma_rgb(t: f32) -> [u8; 3] {
    insar_colormap::sample_rgb("roma", f64::from(t.clamp(0.0, 1.0)))
}

/// Crameri v8.0.1 `oslo` sequential colormap for coherence `[0, 1]`.
pub fn oslo_rgb(t: f32) -> [u8; 3] {
    insar_colormap::sample_rgb("oslo", f64::from(t.clamp(0.0, 1.0)))
}

/// Cyclic wrapped-phase colormap `[0, 1]` backed by Crameri v8.0.1 `romaO`.
pub fn twilight_shifted_rgb(t: f32) -> [u8; 3] {
    insar_colormap::sample_rgb("romaO", f64::from(t.rem_euclid(1.0)))
}

/// Sequential colormap over `[0, 1]` backed by Crameri v8.0.1 `batlow`.
pub fn viridis_rgb(t: f32) -> [u8; 3] {
    insar_colormap::sample_rgb("batlow", f64::from(t.clamp(0.0, 1.0)))
}

/// Diverging InSAR LOS velocity/displacement colormap backed by Crameri v8.0.1 `roma`:
/// `0.0` (negative = subsidence / away) = deep red,
/// `0.5` (zero = stable) = pale green-cream,
/// `1.0` (positive = uplift / toward) = deep blue.
pub fn turbo_r_rgb(t: f32) -> [u8; 3] {
    insar_colormap::sample_rgb("roma", f64::from(t.clamp(0.0, 1.0)))
}

/// Diverging red-negative / blue-positive colormap backed by Crameri v8.0.1 `vik_r`.
pub fn rdbu_r_rgb(t: f32) -> [u8; 3] {
    insar_colormap::sample_rgb("vik_r", f64::from(t.clamp(0.0, 1.0)))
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
