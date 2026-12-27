// SPDX-License-Identifier: GPL-3.0-or-later
//! Clean-room Mark (1992) Multi-Directional Oblique Weighted Hillshade (MDOW) engine
//! and pixel-level Multiply deformation blender.

use std::fs::{self, File};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use crc32fast::Hasher as Crc32Hasher;
use flate2::write::ZlibEncoder;
use flate2::Compression;
use insar_burst_l2::{write_wgs84_u8_geotiff, GeoTiffDem};
use serde::{Deserialize, Serialize};
use tauri::WebviewWindow;

use crate::commands::validate_application_window;
use crate::error::ShellError;
use crate::hyp3::shell_err;
use crate::insar_burst_l2_cmd::validate_input_file_path;

pub const MDOW_AZIMUTHS_DEG: [f64; 4] = [225.0, 270.0, 315.0, 360.0];
pub const MDOW_ALTITUDE_DEG: f64 = 35.0;
pub const MDOW_DEFAULT_Z_FACTOR: f64 = 1.5;
const DEFAULT_MAX_DIM_PX: usize = 2048;
const MIN_DIM_PX: usize = 16;
const MAX_DIM_PX: usize = 4096;
const MAX_MERCATOR_LAT_DEG: f64 = 85.051_128_78;
const FLAT_SLOPE_EPS: f64 = 1e-12;
static TMP_NONCE: AtomicU64 = AtomicU64::new(0);

fn err(code: &'static str, msg: impl std::fmt::Display) -> ShellError {
    shell_err(code, &msg.to_string())
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct MdowHillshadeRequest {
    pub dem_path: String,
    pub output_dir: String,
    #[serde(default)]
    pub target_wgs84_bbox: Option<[f64; 4]>,
    #[serde(default)]
    pub max_dim_px: Option<usize>,
    #[serde(default)]
    pub z_factor: Option<f64>,
    #[serde(default)]
    pub write_geotiff: Option<bool>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct MdowHillshadeResponse {
    pub png_path: String,
    pub png_data_url: String,
    pub geotiff_path: Option<String>,
    pub wgs84_bbox: [f64; 4],
    pub width: usize,
    pub height: usize,
    pub azimuths_deg: [f64; 4],
    pub altitude_deg: f64,
    pub z_factor: f64,
}

pub fn mdow_flat_neutral_gray() -> u8 {
    (MDOW_ALTITUDE_DEG.to_radians().sin() * 255.0)
        .round()
        .clamp(0.0, 255.0) as u8
}

/// Computes Mark (1992) MDOW 8-bit grayscale hillshade over a north-up elevation grid.
pub fn compute_mdow_grid(
    elev: &[f32],
    width: usize,
    height: usize,
    dx_m: f64,
    dy_m: f64,
    z_factor: f64,
) -> Result<Vec<u8>, String> {
    let expected = width
        .checked_mul(height)
        .filter(|&n| n > 0)
        .ok_or_else(|| "MDOW grid dimensions must be non-zero without overflow.".to_owned())?;
    if elev.len() != expected {
        return Err(format!(
            "MDOW buffer length {} != {width}x{height}.",
            elev.len()
        ));
    }
    if !dx_m.is_finite()
        || !dy_m.is_finite()
        || dx_m <= 0.0
        || dy_m <= 0.0
        || !z_factor.is_finite()
        || z_factor <= 0.0
    {
        return Err("MDOW dx_m, dy_m, and z_factor must be finite and positive.".to_owned());
    }

    let z_rad = (90.0 - MDOW_ALTITUDE_DEG).to_radians();
    let (cos_z, sin_z) = (z_rad.cos(), z_rad.sin());
    let az_rads = MDOW_AZIMUTHS_DEG.map(f64::to_radians);
    let mut out = vec![mdow_flat_neutral_gray(); expected];

    let sample = |r: isize, c: isize, ctr: f64| -> f64 {
        let rr = r.clamp(0, (height - 1) as isize) as usize;
        let cc = c.clamp(0, (width - 1) as isize) as usize;
        let v = elev[rr * width + cc] as f64;
        if v.is_finite() {
            v
        } else {
            ctr
        }
    };

    for r in 0..height {
        let ri = r as isize;
        for c in 0..width {
            let ctr = elev[r * width + c] as f64;
            if !ctr.is_finite() {
                continue;
            }
            let ci = c as isize;
            let a = sample(ri - 1, ci - 1, ctr);
            let b = sample(ri - 1, ci, ctr);
            let c_ne = sample(ri - 1, ci + 1, ctr);
            let d = sample(ri, ci - 1, ctr);
            let f = sample(ri, ci + 1, ctr);
            let g = sample(ri + 1, ci - 1, ctr);
            let h = sample(ri + 1, ci, ctr);
            let i = sample(ri + 1, ci + 1, ctr);

            let dz_dx = ((c_ne + 2.0 * f + i) - (a + 2.0 * d + g)) / (8.0 * dx_m);
            let dz_dy_s = ((g + 2.0 * h + i) - (a + 2.0 * b + c_ne)) / (8.0 * dy_m);
            let grad = dz_dx.hypot(dz_dy_s);
            if !grad.is_finite() || grad < FLAT_SLOPE_EPS {
                continue;
            }
            let slope = (z_factor * grad).atan();
            let (cos_s, sin_s) = (slope.cos(), slope.sin());
            let aspect = (-dz_dx).atan2(dz_dy_s).rem_euclid(std::f64::consts::TAU);

            let (mut ws, mut wt, mut raw) = (0.0, 0.0, 0.0);
            for az in az_rads {
                let hk = (cos_z * cos_s + sin_z * sin_s * (az - aspect).cos()).clamp(0.0, 1.0);
                let wk = (aspect - az).sin().powi(2);
                ws += wk * hk;
                wt += wk;
                raw += hk;
            }
            let mdow = if wt > FLAT_SLOPE_EPS {
                ws / wt
            } else {
                raw / 4.0
            };
            out[r * width + c] = (mdow.clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    }
    Ok(out)
}

/// Pixel-level Multiply blend (`out_rgb = (def_rgb * mdow_gray) / 255`, preserving alpha).
pub fn blend_deformation_with_mdow(def_rgba: &[u8], mdow_gray: &[u8]) -> Result<Vec<u8>, String> {
    let expected = mdow_gray
        .len()
        .checked_mul(4)
        .ok_or_else(|| "Multiply blend overflow.".to_owned())?;
    if def_rgba.len() != expected {
        return Err(format!("RGBA length {} != {expected}.", def_rgba.len()));
    }
    let mut out = vec![0u8; def_rgba.len()];
    for (idx, &gray) in mdow_gray.iter().enumerate() {
        let (g, b) = (gray as u16, idx * 4);
        out[b] = ((def_rgba[b] as u16 * g) / 255) as u8;
        out[b + 1] = ((def_rgba[b + 1] as u16 * g) / 255) as u8;
        out[b + 2] = ((def_rgba[b + 2] as u16 * g) / 255) as u8;
        out[b + 3] = def_rgba[b + 3];
    }
    Ok(out)
}

#[cfg(target_os = "macos")]
fn is_macos_root_symlink(path: &Path) -> bool {
    let exp = match path.to_str() {
        Some("/var") => "private/var",
        Some("/tmp") => "private/tmp",
        Some("/etc") => "private/etc",
        _ => return false,
    };
    fs::read_link(path)
        .is_ok_and(|t| t.to_string_lossy() == exp || t.to_string_lossy() == format!("/{exp}"))
}

#[cfg(not(target_os = "macos"))]
fn is_macos_root_symlink(_path: &Path) -> bool {
    false
}

/// Validates an output directory path (absolute, no control chars, no UNC, no `..`, no symlinks).
pub(crate) fn validate_output_dir_path(label: &str, raw: &str) -> Result<PathBuf, ShellError> {
    let trimmed = raw.trim();
    if raw.chars().any(char::is_control) || trimmed.is_empty() {
        return Err(err(
            "TERRAIN_SHADING_INVALID_PATH",
            format!("{label} is invalid."),
        ));
    }
    let path = PathBuf::from(trimmed);
    if trimmed.starts_with("\\\\")
        || trimmed.starts_with("//")
        || !path.is_absolute()
        || path.components().any(|c| matches!(c, Component::ParentDir))
    {
        return Err(err(
            "TERRAIN_SHADING_UNSAFE_PATH",
            format!("{label} path is unsafe."),
        ));
    }
    let mut accum = PathBuf::new();
    for comp in path.components() {
        accum.push(comp.as_os_str());
        if let Ok(md) = fs::symlink_metadata(&accum) {
            if md.file_type().is_symlink() && !is_macos_root_symlink(&accum) {
                return Err(err(
                    "TERRAIN_SHADING_UNSAFE_PATH",
                    format!("{label} uses a symlink."),
                ));
            }
            if accum == path && !md.is_dir() {
                return Err(err(
                    "TERRAIN_SHADING_UNSAFE_PATH",
                    format!("{label} is not a directory."),
                ));
            }
        }
    }
    Ok(path)
}

fn lat_to_merc_y(lat_deg: f64) -> f64 {
    let rad = lat_deg
        .clamp(-MAX_MERCATOR_LAT_DEG, MAX_MERCATOR_LAT_DEG)
        .to_radians();
    (std::f64::consts::FRAC_PI_4 + rad * 0.5).tan().ln()
}

fn merc_y_to_lat(y: f64) -> f64 {
    (2.0 * y.exp().atan() - std::f64::consts::FRAC_PI_2).to_degrees()
}

fn sample_dem_grid(
    dem: &GeoTiffDem,
    w: usize,
    h: usize,
    bbox: [f64; 4],
    merc: bool,
) -> Result<Vec<f32>, ShellError> {
    let [west, south, east, north] = bbox;
    let (lon_span, lat_span) = (east - west, north - south);
    let (ys, yn) = (lat_to_merc_y(south), lat_to_merc_y(north));
    let mut elev = vec![f32::NAN; w * h];
    for r in 0..h {
        let fy = (r as f64 + 0.5) / h as f64;
        let lat = if merc {
            merc_y_to_lat(yn - fy * (yn - ys))
        } else {
            north - fy * lat_span
        };
        for c in 0..w {
            let lon = west + ((c as f64 + 0.5) / w as f64) * lon_span;
            if let Some(v) = dem
                .sample_bilinear(lat, lon)
                .map_err(|e| err("MDOW_DEM_READ_FAILED", e))?
            {
                elev[r * w + c] = v as f32;
            }
        }
    }
    Ok(elev)
}

fn encode_grayscale_png(width: usize, height: usize, gray: &[u8]) -> Result<Vec<u8>, ShellError> {
    let mut scanlines = Vec::with_capacity(height * (width + 1));
    for row in gray.chunks_exact(width) {
        scanlines.push(0u8);
        scanlines.extend_from_slice(row);
    }
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    enc.write_all(&scanlines)
        .map_err(|e| err("MDOW_PNG_ENCODE_ERROR", e))?;
    let idat = enc.finish().map_err(|e| err("MDOW_PNG_ENCODE_ERROR", e))?;

    let mut png = Vec::with_capacity(64 + idat.len());
    png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&(width as u32).to_be_bytes());
    ihdr.extend_from_slice(&(height as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, 0, 0, 0, 0]);
    for (kind, data) in [
        (b"IHDR", ihdr.as_slice()),
        (b"IDAT", idat.as_slice()),
        (b"IEND", &[][..]),
    ] {
        png.extend_from_slice(&(data.len() as u32).to_be_bytes());
        png.extend_from_slice(kind);
        png.extend_from_slice(data);
        let mut h = Crc32Hasher::new();
        h.update(kind);
        h.update(data);
        png.extend_from_slice(&h.finalize().to_be_bytes());
    }
    Ok(png)
}

fn atomic_tmp_path(dir: &Path, ext: &str) -> PathBuf {
    let n = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
        ^ (TMP_NONCE.fetch_add(1, Ordering::Relaxed) as u128);
    dir.join(format!(".tmp_mdow_{}_{n:x}{ext}", std::process::id()))
}

fn ensure_writable_target(target: &Path) -> Result<(), ShellError> {
    if let Ok(md) = fs::symlink_metadata(target) {
        if md.file_type().is_symlink() || md.is_dir() {
            return Err(err(
                "TERRAIN_SHADING_UNSAFE_PATH",
                "Target must not be symlink/dir.",
            ));
        }
    }
    Ok(())
}

fn write_file_atomic(target: &Path, bytes: &[u8]) -> Result<(), ShellError> {
    ensure_writable_target(target)?;
    let parent = target
        .parent()
        .ok_or_else(|| err("TERRAIN_SHADING_UNSAFE_PATH", "No parent."))?;
    let tmp = atomic_tmp_path(parent, "");
    if let Err(e) = File::create(&tmp).and_then(|mut f| {
        f.write_all(bytes)?;
        f.sync_all()
    }) {
        let _ = fs::remove_file(&tmp);
        return Err(err("MDOW_IO_ERROR", e));
    }
    fs::rename(&tmp, target).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        err("MDOW_IO_ERROR", e)
    })
}

pub fn generate_mdow_hillshade_sync(
    req: &MdowHillshadeRequest,
) -> Result<MdowHillshadeResponse, ShellError> {
    let dem_path = validate_input_file_path("dem_path", &req.dem_path)?;
    let out_dir = validate_output_dir_path("output_dir", &req.output_dir)?;
    let z_factor = req.z_factor.unwrap_or(MDOW_DEFAULT_Z_FACTOR);
    if !z_factor.is_finite() || z_factor <= 0.0 || z_factor > 50.0 {
        return Err(err(
            "MDOW_INVALID_PARAM",
            "z_factor must be in (0.0, 50.0].",
        ));
    }
    let max_dim = req
        .max_dim_px
        .unwrap_or(DEFAULT_MAX_DIM_PX)
        .clamp(MIN_DIM_PX, MAX_DIM_PX);

    let dem = GeoTiffDem::open(&dem_path).map_err(|e| err("MDOW_DEM_READ_FAILED", e))?;
    let b = req.target_wgs84_bbox.unwrap_or_else(|| dem.bbox_wgs84());
    if !b.iter().all(|v| v.is_finite())
        || b[0] < -180.0
        || b[2] > 180.0
        || b[1] < -90.0
        || b[3] > 90.0
        || b[0] >= b[2]
        || b[1] >= b[3]
    {
        return Err(err("MDOW_INVALID_BBOX", "target_wgs84_bbox is invalid."));
    }
    let [west, south, east, north] = b;
    let (lon_span, lat_span) = (east - west, north - south);
    let my_span = (lat_to_merc_y(north) - lat_to_merc_y(south)).max(1e-9);
    let mx_span = lon_span.to_radians().max(1e-9);
    let (width, height) = if mx_span >= my_span {
        let w = max_dim.min(dem.width().max(MIN_DIM_PX)).max(2);
        (
            w,
            ((w as f64 * (my_span / mx_span)).round() as usize).clamp(2, max_dim),
        )
    } else {
        let h = max_dim.min(dem.height().max(MIN_DIM_PX)).max(2);
        (
            ((h as f64 * (mx_span / my_span)).round() as usize).clamp(2, max_dim),
            h,
        )
    };

    let cos_lat = (0.5 * (south + north)).to_radians().cos().abs().max(0.05);
    let dx_m = ((lon_span / width as f64) * 111_320.0 * cos_lat).max(1e-3);
    let dy_m = ((lat_span / height as f64) * 110_574.0).max(1e-3);

    let mdow_gray = compute_mdow_grid(
        &sample_dem_grid(&dem, width, height, b, true)?,
        width,
        height,
        dx_m,
        dy_m,
        z_factor,
    )
    .map_err(|e| err("MDOW_COMPUTE_FAILED", e))?;

    fs::create_dir_all(&out_dir).map_err(|e| err("MDOW_IO_ERROR", e))?;
    let png_bytes = encode_grayscale_png(width, height, &mdow_gray)?;
    let png_path = out_dir.join("mdow_hillshade_3857.png");
    write_file_atomic(&png_path, &png_bytes)?;

    let geotiff_path = if req.write_geotiff.unwrap_or(false) {
        let mdow_wgs = compute_mdow_grid(
            &sample_dem_grid(&dem, width, height, b, false)?,
            width,
            height,
            dx_m,
            dy_m,
            z_factor,
        )
        .map_err(|e| err("MDOW_COMPUTE_FAILED", e))?;
        let target = out_dir.join("mdow_hillshade.tif");
        ensure_writable_target(&target)?;
        let tmp = atomic_tmp_path(&out_dir, ".tif");
        write_wgs84_u8_geotiff(
            &tmp,
            width,
            height,
            &mdow_wgs,
            west,
            north,
            lon_span / width as f64,
            lat_span / height as f64,
        )
        .map_err(|e| {
            let _ = fs::remove_file(&tmp);
            err("MDOW_TIFF_ENCODE_FAILED", e)
        })?;
        fs::rename(&tmp, &target).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            err("MDOW_IO_ERROR", e)
        })?;
        Some(target.to_string_lossy().into_owned())
    } else {
        None
    };

    Ok(MdowHillshadeResponse {
        png_path: png_path.to_string_lossy().into_owned(),
        png_data_url: format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&png_bytes)
        ),
        geotiff_path,
        wgs84_bbox: b,
        width,
        height,
        azimuths_deg: MDOW_AZIMUTHS_DEG,
        altitude_deg: MDOW_ALTITUDE_DEG,
        z_factor,
    })
}

#[tauri::command]
pub async fn generate_mdow_hillshade(
    window: WebviewWindow,
    request: MdowHillshadeRequest,
) -> Result<MdowHillshadeResponse, ShellError> {
    validate_application_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || generate_mdow_hillshade_sync(&request))
        .await
        .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use insar_burst_l2::write_wgs84_float32_geotiff;

    fn tmp_dir(tag: &str) -> PathBuf {
        let d = atomic_tmp_path(&std::env::temp_dir(), &format!("_{tag}"));
        fs::create_dir_all(&d).expect("mkdir");
        d
    }

    #[test]
    fn flat_terrain_produces_uniform_neutral_gray() {
        let g = compute_mdow_grid(&[1250.0_f32; 1024], 32, 32, 30.0, 30.0, 1.5).expect("ok");
        assert!(g.iter().all(|&v| v == mdow_flat_neutral_gray()));
    }

    #[test]
    fn sloped_terrain_shows_directional_shading_symmetry_and_bounds() {
        let (w, h) = (33usize, 33usize);
        let mut elev = vec![0.0_f32; w * h];
        for r in 0..h {
            for c in 0..w {
                let d = ((c as f64 - 16.0) * 30.0).hypot((r as f64 - 16.0) * 30.0);
                elev[r * w + c] = (500.0 - 0.5 * d).max(0.0) as f32;
            }
        }
        let g = compute_mdow_grid(&elev, w, h, 30.0, 30.0, 1.0).expect("cone");
        assert!(g[10 * w + 10] > g[22 * w + 22]);
        assert!((g[16 * w + 10] as i16 - g[10 * w + 10] as i16).abs() <= 1);
        assert!((g[22 * w + 10] as i16 - g[10 * w + 16] as i16).abs() <= 1);
    }

    #[test]
    fn nan_dem_pixels_do_not_panic_or_corrupt_neighbors() {
        let mut elev = [100.0_f32; 81];
        (elev[40], elev[0], elev[80]) = (f32::NAN, f32::INFINITY, f32::NEG_INFINITY);
        let g = compute_mdow_grid(&elev, 9, 9, 30.0, 30.0, 1.5).expect("nan");
        let n = mdow_flat_neutral_gray();
        assert_eq!([g[40], g[0], g[80], g[41]], [n, n, n, n]);
    }

    #[test]
    fn multiply_blend_exactness_and_alpha_preservation() {
        let rgba = [255, 128, 0, 200, 100, 200, 50, 0, 255, 255, 255, 255];
        let gray = [128, 255, 146];
        assert_eq!(
            blend_deformation_with_mdow(&rgba, &gray).expect("b"),
            vec![128, 64, 0, 200, 100, 200, 50, 0, 146, 146, 146, 255]
        );
        assert!(blend_deformation_with_mdow(&rgba[..8], &gray).is_err());
    }

    #[test]
    fn end_to_end_geotiff_dem_writes_valid_png_and_optional_geotiff() {
        let dir = tmp_dir("e2e");
        let dem = dir.join("dem.tif");
        let elev: Vec<f32> = (0..576)
            .map(|i| 500.0 + (i / 24) as f32 * 15.0 + (i % 24) as f32 * 10.0)
            .collect();
        write_wgs84_float32_geotiff(&dem, 24, 24, &elev, 100.0, 31.0, 0.001, 0.001).expect("dem");
        let resp = generate_mdow_hillshade_sync(&MdowHillshadeRequest {
            dem_path: dem.to_string_lossy().into_owned(),
            output_dir: dir.join("out").to_string_lossy().into_owned(),
            max_dim_px: Some(64),
            z_factor: Some(1.5),
            write_geotiff: Some(true),
            ..Default::default()
        })
        .expect("mdow");
        assert_eq!(
            &fs::read(&resp.png_path).expect("png")[0..8],
            b"\x89PNG\r\n\x1a\n"
        );
        assert!(resp.png_data_url.starts_with("data:image/png;base64,"));
        assert_eq!(
            &fs::read(resp.geotiff_path.expect("tif")).expect("read")[0..2],
            b"II"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn rejects_traversal_unc_and_symlinks() {
        use std::os::unix::fs::symlink;
        let dir = tmp_dir("sec");
        let real = dir.join("r.tif");
        write_wgs84_float32_geotiff(&real, 8, 8, &[100.0_f32; 64], 100.0, 31.0, 0.01, 0.01)
            .expect("dem");
        let (ldem, rout, lout) = (dir.join("l.tif"), dir.join("out"), dir.join("lout"));
        fs::create_dir_all(&rout).expect("mkdir");
        symlink(&real, &ldem).expect("s1");
        symlink(&rout, &lout).expect("s2");
        for (d, o) in [(&ldem, &rout), (&real, &lout)] {
            assert!(generate_mdow_hillshade_sync(&MdowHillshadeRequest {
                dem_path: d.to_string_lossy().into_owned(),
                output_dir: o.to_string_lossy().into_owned(),
                max_dim_px: Some(32),
                ..Default::default()
            })
            .is_err());
        }
        for bad in [
            "/tmp/../etc",
            "\\\\srv\\share\\out",
            "//srv/share/out",
            "rel/dir",
        ] {
            assert!(validate_output_dir_path("output_dir", bad).is_err());
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
