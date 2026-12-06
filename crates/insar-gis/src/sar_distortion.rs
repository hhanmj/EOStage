//! Pure-Rust SAR geometric distortion analyzer (Foreshortening, Layover, Shadow).
//!
//! Computes physically grounded radar imaging distortion from a gridded DEM and
//! SAR acquisition geometry along rotated slant-range profiles:
//! - Shadow: terrain falling below the grazing elevation line cast by a nearer crest
//! - Layover (active & passive): terrain whose slant-range distance folds over nearer terrain
//! - Foreshortening: illuminated slopes tilted toward the radar above `foreshortening_slope_deg`
//! - Normal: illuminated terrain with nominal range sampling

use serde::{Deserialize, Serialize};
use std::io::Cursor;

const METERS_PER_DEG_LAT: f64 = 111_194.926_644_558_73;
const DEFAULT_SUN_SYNC_INCLINATION_DEG: f64 = 98.18;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SarOrbitDirection {
    Ascending,
    Descending,
}

impl SarOrbitDirection {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ascending => "ascending",
            Self::Descending => "descending",
        }
    }

    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Ascending => "升轨",
            Self::Descending => "降轨",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SarLookSide {
    #[default]
    Right,
    Left,
}

impl SarLookSide {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Right => "right",
            Self::Left => "left",
        }
    }
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SarDistortionClass {
    Normal = 0,
    Foreshortening = 1,
    Layover = 2,
    Shadow = 3,
    NoData = 255,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SarDistortionParams {
    pub orbit_direction: SarOrbitDirection,
    #[serde(default)]
    pub look_side: SarLookSide,
    #[serde(default)]
    pub heading_deg: Option<f64>,
    #[serde(default = "default_incidence_angle_deg")]
    pub incidence_angle_deg: f64,
    #[serde(default = "default_foreshortening_slope_deg")]
    pub foreshortening_slope_deg: f64,
}

const fn default_incidence_angle_deg() -> f64 {
    39.0
}

const fn default_foreshortening_slope_deg() -> f64 {
    12.0
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SarDistortionStats {
    pub orbit_direction: SarOrbitDirection,
    pub look_side: SarLookSide,
    pub heading_deg: f64,
    pub look_azimuth_deg: f64,
    pub incidence_angle_deg: f64,
    pub normal_pct: f64,
    pub foreshortening_pct: f64,
    pub layover_pct: f64,
    pub shadow_pct: f64,
    pub usable_pct: f64,
    pub valid_pixels: usize,
    pub total_pixels: usize,
    pub dem_min_m: f64,
    pub dem_max_m: f64,
}

#[derive(Clone, Debug)]
pub struct SarDistortionOutput {
    pub width: u32,
    pub height: u32,
    pub bbox: [f64; 4],
    pub classes: Vec<u8>,
    pub stats: SarDistortionStats,
    pub overlay_png: Vec<u8>,
}

/// Computes nominal sun-synchronous satellite flight heading (deg clockwise from north)
/// at the given latitude for ascending or descending passes.
pub fn default_sun_sync_heading_deg(lat_deg: f64, orbit_direction: SarOrbitDirection) -> f64 {
    let cos_lat = lat_deg.to_radians().cos().abs().max(0.15);
    let cos_inc = DEFAULT_SUN_SYNC_INCLINATION_DEG.to_radians().cos();
    let sin_beta = (cos_inc / cos_lat).clamp(-0.98, 0.98);
    let beta_deg = sin_beta.asin().to_degrees(); // negative for retrograde sun-sync
    match orbit_direction {
        SarOrbitDirection::Ascending => (360.0 + beta_deg).rem_euclid(360.0),
        SarOrbitDirection::Descending => (180.0 - beta_deg).rem_euclid(360.0),
    }
}

/// Decodes a Mapzen/AWS Terrarium RGB/RGBA PNG tile into elevation values in meters:
/// `elevation_m = (R * 256 + G + B / 256) - 32768`.
pub fn decode_terrarium_png(bytes: &[u8]) -> Result<(u32, u32, Vec<f32>), String> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder
        .read_info()
        .map_err(|e| format!("terrarium PNG header decode failed: {e}"))?;
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|e| format!("terrarium PNG frame decode failed: {e}"))?;
    let channels = match info.color_type {
        png::ColorType::Rgb => 3usize,
        png::ColorType::Rgba => 4usize,
        other => return Err(format!("unsupported terrarium PNG color type: {other:?}")),
    };
    let pixel_count = (info.width as usize)
        .checked_mul(info.height as usize)
        .ok_or_else(|| "terrarium PNG dimensions overflow".to_owned())?;
    if buf.len() < pixel_count * channels {
        return Err("terrarium PNG buffer shorter than expected".to_owned());
    }
    let mut elevations = Vec::with_capacity(pixel_count);
    for px in buf[..pixel_count * channels].chunks_exact(channels) {
        if channels == 4 && px[3] == 0 {
            elevations.push(f32::NAN);
        } else {
            let h =
                (f32::from(px[0]) * 256.0 + f32::from(px[1]) + f32::from(px[2]) / 256.0) - 32768.0;
            elevations.push(h);
        }
    }
    Ok((info.width, info.height, elevations))
}

/// Encodes elevation meters into an RGB Terrarium PNG (primarily for tests/fixtures).
pub fn encode_terrarium_png(
    width: u32,
    height: u32,
    elevations: &[f32],
) -> Result<Vec<u8>, String> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .ok_or_else(|| "dimensions overflow".to_owned())?;
    if elevations.len() != expected {
        return Err("elevation buffer length does not match width * height".to_owned());
    }
    let mut rgb = Vec::with_capacity(expected * 3);
    for &h in elevations {
        let clamped = if h.is_finite() {
            (h + 32768.0).clamp(0.0, 65535.996)
        } else {
            32768.0
        };
        let total = (clamped * 256.0).round() as u32;
        let r = ((total >> 16) & 0xff) as u8;
        let g = ((total >> 8) & 0xff) as u8;
        let b = (total & 0xff) as u8;
        rgb.push(r);
        rgb.push(g);
        rgb.push(b);
    }
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|e| format!("PNG write header failed: {e}"))?;
        writer
            .write_image_data(&rgb)
            .map_err(|e| format!("PNG write data failed: {e}"))?;
    }
    Ok(out)
}

/// Encodes classification codes into a translucent RGBA PNG suitable for 2D/3D map draping.
pub fn encode_distortion_rgba_png(
    width: u32,
    height: u32,
    classes: &[u8],
) -> Result<Vec<u8>, String> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .ok_or_else(|| "dimensions overflow".to_owned())?;
    if classes.len() != expected {
        return Err("class buffer length does not match width * height".to_owned());
    }
    let mut rgba = Vec::with_capacity(expected * 4);
    for &c in classes {
        let color: [u8; 4] = match c {
            0 => [16, 185, 129, 44],  // Normal: subtle emerald tint
            1 => [245, 158, 11, 158], // Foreshortening: amber
            2 => [239, 68, 68, 214],  // Layover: vermilion red
            3 => [91, 33, 182, 214],  // Shadow: deep violet
            _ => [0, 0, 0, 0],        // NoData: transparent
        };
        rgba.extend_from_slice(&color);
    }
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|e| format!("PNG write header failed: {e}"))?;
        writer
            .write_image_data(&rgba)
            .map_err(|e| format!("PNG write data failed: {e}"))?;
    }
    Ok(out)
}

fn sample_bilinear(
    dem: &[f32],
    width: usize,
    height: usize,
    col_f: f64,
    row_f: f64,
) -> Option<f64> {
    if col_f < -0.5 || row_f < -0.5 || col_f > (width as f64) - 0.5 || row_f > (height as f64) - 0.5
    {
        return None;
    }
    let cf = col_f.clamp(0.0, (width - 1) as f64);
    let rf = row_f.clamp(0.0, (height - 1) as f64);
    let c0 = cf.floor() as usize;
    let r0 = rf.floor() as usize;
    let c1 = (c0 + 1).min(width - 1);
    let r1 = (r0 + 1).min(height - 1);
    let tx = cf - c0 as f64;
    let ty = rf - r0 as f64;

    let z00 = f64::from(dem[r0 * width + c0]);
    let z10 = f64::from(dem[r0 * width + c1]);
    let z01 = f64::from(dem[r1 * width + c0]);
    let z11 = f64::from(dem[r1 * width + c1]);

    if !(z00.is_finite() && z10.is_finite() && z01.is_finite() && z11.is_finite()) {
        let nearest = f64::from(dem[rf.round() as usize * width + cf.round() as usize]);
        return nearest.is_finite().then_some(nearest);
    }

    let top = z00 * (1.0 - tx) + z10 * tx;
    let bot = z01 * (1.0 - tx) + z11 * tx;
    Some(top * (1.0 - ty) + bot * ty)
}

/// Computes SAR geometric distortion over a north-up geographic DEM grid (`[west, south, east, north]`).
pub fn compute_sar_distortion(
    dem: &[f32],
    width: u32,
    height: u32,
    bbox: [f64; 4],
    params: &SarDistortionParams,
) -> Result<SarDistortionOutput, String> {
    let w = width as usize;
    let h = height as usize;
    if w < 2 || h < 2 {
        return Err("DEM grid must be at least 2x2".to_owned());
    }
    if dem.len() != w * h {
        return Err("DEM slice length does not match width * height".to_owned());
    }
    let [west, south, east, north] = bbox;
    if !(west.is_finite()
        && south.is_finite()
        && east.is_finite()
        && north.is_finite()
        && west < east
        && south < north
        && west >= -180.0
        && east <= 180.0
        && south >= -90.0
        && north <= 90.0)
    {
        return Err("invalid geographic bbox".to_owned());
    }

    let incidence_deg = params.incidence_angle_deg.clamp(15.0, 65.0);
    let foreshorten_deg = params.foreshortening_slope_deg.clamp(2.0, 45.0);
    let mid_lat = 0.5 * (south + north);
    let cos_lat = mid_lat.to_radians().cos().abs().max(0.05);

    let heading_deg = params
        .heading_deg
        .filter(|v| v.is_finite())
        .map(|v| v.rem_euclid(360.0))
        .unwrap_or_else(|| default_sun_sync_heading_deg(mid_lat, params.orbit_direction));
    let look_az_deg = match params.look_side {
        SarLookSide::Right => (heading_deg + 90.0).rem_euclid(360.0),
        SarLookSide::Left => (heading_deg - 90.0).rem_euclid(360.0),
    };

    let width_m = (east - west) * METERS_PER_DEG_LAT * cos_lat;
    let height_m = (north - south) * METERS_PER_DEG_LAT;
    let dx_m = width_m / (w as f64);
    let dy_m = height_m / (h as f64);
    let step_m = dx_m.min(dy_m).max(10.0);

    // Radar look direction unit vector (near-range -> far-range) in East-North meters
    let look_rad = look_az_deg.to_radians();
    let ux = look_rad.sin();
    let uy = look_rad.cos();
    let vx = -uy;
    let vy = ux;

    let half_w = 0.5 * width_m;
    let half_h = 0.5 * height_m;

    let mut s_min = f64::INFINITY;
    let mut s_max = f64::NEG_INFINITY;
    let mut t_min = f64::INFINITY;
    let mut t_max = f64::NEG_INFINITY;
    for &(cx, cy) in &[
        (-half_w, -half_h),
        (half_w, -half_h),
        (half_w, half_h),
        (-half_w, half_h),
    ] {
        let s = cx * ux + cy * uy;
        let t = cx * vx + cy * vy;
        s_min = s_min.min(s);
        s_max = s_max.max(s);
        t_min = t_min.min(t);
        t_max = t_max.max(t);
    }
    // Pad slightly so boundary pixels never clip
    s_min -= step_m;
    s_max += step_m;
    t_min -= step_m;
    t_max += step_m;

    let n_s = (((s_max - s_min) / step_m).ceil() as usize + 1).clamp(4, 2048);
    let n_t = (((t_max - t_min) / step_m).ceil() as usize + 1).clamp(4, 2048);

    let theta = incidence_deg.to_radians();
    let sin_theta = theta.sin();
    let cos_theta = theta.cos();
    let cot_theta = cos_theta / sin_theta.max(1e-6);
    let tan_foreshortening = foreshorten_deg.to_radians().tan();

    let mut ray_classes = vec![SarDistortionClass::NoData as u8; n_t * n_s];
    let mut elevations_line = vec![None::<f64>; n_s];
    let mut slant_line = vec![0.0_f64; n_s];

    for it in 0..n_t {
        let t = t_min + (it as f64) * step_m;
        for is in 0..n_s {
            let s = s_min + (is as f64) * step_m;
            let x = s * ux + t * vx;
            let y = s * uy + t * vy;
            let col_f = (x + half_w) / dx_m - 0.5;
            let row_f = (half_h - y) / dy_m - 0.5;
            elevations_line[is] = sample_bilinear(dem, w, h, col_f, row_f);
            if let Some(elev) = elevations_line[is] {
                slant_line[is] = s * sin_theta - elev * cos_theta;
            }
        }

        // 1. Exact Shadow (O(N) forward sweep along look direction s)
        let mut p_max = f64::NEG_INFINITY;
        let mut shadow_flags = vec![false; n_s];
        for is in 0..n_s {
            if let Some(elev) = elevations_line[is] {
                let s = s_min + (is as f64) * step_m;
                let p = elev + s * cot_theta;
                if p < p_max - 0.5 {
                    shadow_flags[is] = true;
                } else {
                    p_max = p_max.max(p);
                }
            }
        }

        // 2. Exact Active + Passive Layover (two-pass slant-range monotonicity sweep)
        let mut layover_flags = vec![false; n_s];
        let mut r_max_forward = f64::NEG_INFINITY;
        let mut seen_forward = false;
        for is in 0..n_s {
            if elevations_line[is].is_some() {
                let r = slant_line[is];
                if seen_forward && r <= r_max_forward + 0.05 {
                    layover_flags[is] = true;
                }
                if r > r_max_forward {
                    r_max_forward = r;
                }
                seen_forward = true;
            }
        }

        let mut r_min_backward = f64::INFINITY;
        let mut seen_backward = false;
        for is in (0..n_s).rev() {
            if elevations_line[is].is_some() {
                let r = slant_line[is];
                if seen_backward && r >= r_min_backward - 0.05 {
                    layover_flags[is] = true;
                }
                if r < r_min_backward {
                    r_min_backward = r;
                }
                seen_backward = true;
            }
        }

        // 3. Classify each sample along the profile
        let row_offset = it * n_s;
        for is in 0..n_s {
            let Some(elev_curr) = elevations_line[is] else {
                ray_classes[row_offset + is] = SarDistortionClass::NoData as u8;
                continue;
            };
            if shadow_flags[is] {
                ray_classes[row_offset + is] = SarDistortionClass::Shadow as u8;
            } else if layover_flags[is] {
                ray_classes[row_offset + is] = SarDistortionClass::Layover as u8;
            } else {
                let slope = match (
                    is.checked_sub(1).and_then(|idx| elevations_line[idx]),
                    elevations_line.get(is + 1).copied().flatten(),
                ) {
                    (Some(z_prev), Some(z_next)) => (z_next - z_prev) / (2.0 * step_m),
                    (None, Some(z_next)) => (z_next - elev_curr) / step_m,
                    (Some(z_prev), None) => (elev_curr - z_prev) / step_m,
                    (None, None) => 0.0,
                };
                ray_classes[row_offset + is] = if slope >= tan_foreshortening {
                    SarDistortionClass::Foreshortening as u8
                } else {
                    SarDistortionClass::Normal as u8
                };
            }
        }
    }

    // Resample rotated classification grid back to the output north-up raster
    let mut classes = vec![SarDistortionClass::NoData as u8; w * h];
    let mut counts = [0usize; 4]; // normal, foreshortening, layover, shadow
    let mut valid_pixels = 0usize;
    let mut dem_min_m = f64::INFINITY;
    let mut dem_max_m = f64::NEG_INFINITY;

    for row in 0..h {
        let y = half_h - ((row as f64) + 0.5) * dy_m;
        for col in 0..w {
            let idx = row * w + col;
            let raw_z = f64::from(dem[idx]);
            if !raw_z.is_finite() {
                classes[idx] = SarDistortionClass::NoData as u8;
                continue;
            }
            dem_min_m = dem_min_m.min(raw_z);
            dem_max_m = dem_max_m.max(raw_z);

            let x = -half_w + ((col as f64) + 0.5) * dx_m;
            let s = x * ux + y * uy;
            let t = x * vx + y * vy;
            let is =
                (((s - s_min) / step_m).round() as isize).clamp(0, (n_s - 1) as isize) as usize;
            let it =
                (((t - t_min) / step_m).round() as isize).clamp(0, (n_t - 1) as isize) as usize;
            let cls = ray_classes[it * n_s + is];
            classes[idx] = cls;
            if (cls as usize) < 4 {
                counts[cls as usize] += 1;
                valid_pixels += 1;
            }
        }
    }

    let denom = valid_pixels.max(1) as f64;
    let round1 = |count: usize| -> f64 { ((count as f64 / denom) * 1000.0).round() / 10.0 };
    let normal_pct = round1(counts[0]);
    let foreshortening_pct = round1(counts[1]);
    let layover_pct = round1(counts[2]);
    let shadow_pct = round1(counts[3]);
    let usable_pct = ((100.0 - layover_pct - shadow_pct) * 10.0).round() / 10.0;

    let overlay_png = encode_distortion_rgba_png(width, height, &classes)?;

    Ok(SarDistortionOutput {
        width,
        height,
        bbox,
        classes,
        stats: SarDistortionStats {
            orbit_direction: params.orbit_direction,
            look_side: params.look_side,
            heading_deg: (heading_deg * 10.0).round() / 10.0,
            look_azimuth_deg: (look_az_deg * 10.0).round() / 10.0,
            incidence_angle_deg: (incidence_deg * 10.0).round() / 10.0,
            normal_pct,
            foreshortening_pct,
            layover_pct,
            shadow_pct,
            usable_pct: usable_pct.clamp(0.0, 100.0),
            valid_pixels,
            total_pixels: w * h,
            dem_min_m: if dem_min_m.is_finite() {
                (dem_min_m * 10.0).round() / 10.0
            } else {
                0.0
            },
            dem_max_m: if dem_max_m.is_finite() {
                (dem_max_m * 10.0).round() / 10.0
            } else {
                0.0
            },
        },
        overlay_png,
    })
}

/// Evaluates both ascending and descending passes and recommends the orbit with higher usable coverage.
pub fn recommend_orbit<'a>(
    ascending: Option<&'a SarDistortionStats>,
    descending: Option<&'a SarDistortionStats>,
) -> (Option<SarOrbitDirection>, String) {
    match (ascending, descending) {
        (Some(asc), Some(desc)) => {
            let asc_score = asc.usable_pct * 1000.0 + asc.normal_pct;
            let desc_score = desc.usable_pct * 1000.0 + desc.normal_pct;
            let rec = if asc_score >= desc_score {
                SarOrbitDirection::Ascending
            } else {
                SarOrbitDirection::Descending
            };
            let summary = format!(
                "升轨有效观测率 {:.1}%（叠掩 {:.1}% / 阴影 {:.1}% / 透视收缩 {:.1}%）；\
                 降轨有效观测率 {:.1}%（叠掩 {:.1}% / 阴影 {:.1}% / 透视收缩 {:.1}%）。\
                 推荐优先选用{}（入射角 {:.1}°，地形高程 {:.0}–{:.0} m）。",
                asc.usable_pct,
                asc.layover_pct,
                asc.shadow_pct,
                asc.foreshortening_pct,
                desc.usable_pct,
                desc.layover_pct,
                desc.shadow_pct,
                desc.foreshortening_pct,
                rec.label_zh(),
                asc.incidence_angle_deg,
                asc.dem_min_m,
                asc.dem_max_m
            );
            (Some(rec), summary)
        }
        (Some(only), None) | (None, Some(only)) => {
            let summary = format!(
                "{}有效观测率 {:.1}%（正常 {:.1}% / 透视收缩 {:.1}% / 叠掩 {:.1}% / 阴影 {:.1}%，入射角 {:.1}°，地形 {:.0}–{:.0} m）。",
                only.orbit_direction.label_zh(),
                only.usable_pct,
                only.normal_pct,
                only.foreshortening_pct,
                only.layover_pct,
                only.shadow_pct,
                only.incidence_angle_deg,
                only.dem_min_m,
                only.dem_max_m
            );
            (Some(only.orbit_direction), summary)
        }
        (None, None) => (None, "未提供有效的轨道参数".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_dem_produces_zero_layover_and_shadow() {
        let dem = vec![120.0_f32; 64 * 64];
        let params = SarDistortionParams {
            orbit_direction: SarOrbitDirection::Ascending,
            look_side: SarLookSide::Right,
            heading_deg: Some(0.0),
            incidence_angle_deg: 39.0,
            foreshortening_slope_deg: 12.0,
        };
        let out = compute_sar_distortion(&dem, 64, 64, [100.0, 30.0, 100.05, 30.05], &params)
            .expect("flat DEM should succeed");
        assert_eq!(out.stats.layover_pct, 0.0);
        assert_eq!(out.stats.shadow_pct, 0.0);
        assert_eq!(out.stats.foreshortening_pct, 0.0);
        assert_eq!(out.stats.normal_pct, 100.0);
        assert_eq!(out.stats.usable_pct, 100.0);
        assert!(out.overlay_png.starts_with(b"\x89PNG\r\n\x1a\n"));
    }

    #[test]
    fn steep_ridge_produces_layover_on_near_flank_and_shadow_behind_crest() {
        // Synthetic N-S symmetric steep ridge centered at x = 0.5, height 1200 m, width ~11 km.
        let width = 128u32;
        let height = 64u32;
        let mut dem = vec![0.0_f32; (width * height) as usize];
        for r in 0..height as usize {
            for c in 0..width as usize {
                let x = (c as f64) / ((width - 1) as f64); // 0..1 west->east
                let d = (x - 0.45).abs();
                let h = if d < 0.06 {
                    ((0.06 - d) / 0.06) * 1400.0
                } else {
                    0.0
                };
                dem[r * (width as usize) + c] = h as f32;
            }
        }
        // Radar flying due North (heading 0 deg), looking East (Right = 90 deg)
        let asc_params = SarDistortionParams {
            orbit_direction: SarOrbitDirection::Ascending,
            look_side: SarLookSide::Right,
            heading_deg: Some(0.0),
            incidence_angle_deg: 35.0,
            foreshortening_slope_deg: 12.0,
        };
        let out = compute_sar_distortion(
            &dem,
            width,
            height,
            [102.0, 30.0, 102.1, 30.05],
            &asc_params,
        )
        .expect("ridge DEM should succeed");

        assert!(
            out.stats.layover_pct > 2.0,
            "expected layover on west-facing flank, got {:?}",
            out.stats
        );
        assert!(
            out.stats.shadow_pct > 5.0,
            "expected shadow behind ridge crest, got {:?}",
            out.stats
        );
        // Sample center row: west of crest should contain layover (2), east of crest should contain shadow (3)
        let mid_row = (height as usize / 2) * (width as usize);
        let west_has_layover = (0..57).any(|c| out.classes[mid_row + c] == 2);
        let east_has_shadow = (58..100).any(|c| out.classes[mid_row + c] == 3);
        assert!(west_has_layover, "expected layover west of crest");
        assert!(east_has_shadow, "expected shadow east of crest");
    }

    #[test]
    fn asymmetric_east_facing_scarp_favors_descending_over_ascending() {
        // Gentle west slope (~12 deg), near-vertical cliff on east side -> Ascending (looking East)
        // suffers heavy shadow on east cliff, while Descending (looking West) illuminates the east scarp directly.
        let width = 128u32;
        let height = 64u32;
        let mut dem = vec![0.0_f32; (width * height) as usize];
        for r in 0..height as usize {
            for c in 0..width as usize {
                let x = (c as f64) / ((width - 1) as f64);
                let h = if (0.25..=0.65).contains(&x) {
                    ((x - 0.25) / 0.40) * 1400.0
                } else if x > 0.65 && x <= 0.68 {
                    ((0.68 - x) / 0.03) * 1400.0
                } else {
                    0.0
                };
                dem[r * (width as usize) + c] = h as f32;
            }
        }
        let bbox = [102.0, 30.0, 102.1, 30.05];
        let asc = compute_sar_distortion(
            &dem,
            width,
            height,
            bbox,
            &SarDistortionParams {
                orbit_direction: SarOrbitDirection::Ascending,
                look_side: SarLookSide::Right,
                heading_deg: Some(0.0),
                incidence_angle_deg: 40.0,
                foreshortening_slope_deg: 12.0,
            },
        )
        .unwrap();
        let desc = compute_sar_distortion(
            &dem,
            width,
            height,
            bbox,
            &SarDistortionParams {
                orbit_direction: SarOrbitDirection::Descending,
                look_side: SarLookSide::Right,
                heading_deg: Some(180.0),
                incidence_angle_deg: 40.0,
                foreshortening_slope_deg: 12.0,
            },
        )
        .unwrap();
        assert!(
            asc.stats.shadow_pct > desc.stats.shadow_pct,
            "ascending ({:.1}%) should cast more shadow on east scarp than descending ({:.1}%)",
            asc.stats.shadow_pct,
            desc.stats.shadow_pct
        );
    }

    #[test]
    fn terrarium_png_round_trip_decodes_accurate_elevations() {
        let elevations = vec![-12.5_f32, 0.0, 512.25, 3456.75];
        let png_bytes = encode_terrarium_png(2, 2, &elevations).expect("encode terrarium");
        let (w, h, decoded) = decode_terrarium_png(&png_bytes).expect("decode terrarium");
        assert_eq!((w, h), (2, 2));
        for (a, b) in elevations.iter().zip(decoded.iter()) {
            assert!((a - b).abs() < 0.02, "mismatch: {a} vs {b}");
        }
    }
}
