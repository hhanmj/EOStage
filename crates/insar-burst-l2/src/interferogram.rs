use std::f64::consts::PI;
use std::path::Path;

use insar_s1_safe::tiff_io::{TiffReader, MAX_TIFF_BUFFER_BYTES};
use num_complex::{Complex32, Complex64};
use rayon::prelude::*;

use crate::dem::{DemSubgrid, GeoTiffDem};
use crate::error::BurstL2Error;
use crate::geometry::{solve_pixel_exact, PixelGeometry, TwoStageGeometryLut, C_LIGHT};
use crate::orbit::OrbitInterpolator;
use crate::resample::{compute_cint16_scale, quantize_cint16, SincKernelLut, CINT16_NODATA};
use crate::tops_ramp::TopsRampParams;
use crate::types::{GeometryMode, SincWindow};
use crate::xml_meta::BurstPhysicsMeta;

/// Multilooked interferometric output arrays and summary statistics.
pub struct InterferogramProduct {
    pub width: usize,
    pub height: usize,
    /// SNR-weighted normalized multilook complex interferogram (`I / sqrt(sum|M|^2 * sum|S|^2)`).
    pub multilook_complex: Vec<Complex32>,
    pub wrapped_phase: Vec<f32>,
    pub coherence: Vec<f32>,
    pub amplitude_db: Vec<f32>,
    pub valid_pixel_ratio: f64,
    pub mean_coherence: f64,
    pub median_coherence: f64,
    pub p90_coherence: f64,
    pub mean_range_offset_px: f64,
    pub mean_azimuth_offset_px: f64,
    pub dem_coverage_ratio: f64,
    pub dem_used_pixels: u64,
    pub dem_checked_pixels: u64,
    pub coreg_lut_max_residual_px: f64,
    /// Optional full-resolution flattened coregistered secondary RSLC (`m_lines * m_samples`).
    pub rslc_flat: Option<Vec<Complex32>>,
    pub rslc_amplitude_scale: f64,
}

/// Configuration for the coregistration, flattening, and multilooking kernel.
#[derive(Debug, Clone, Copy)]
pub struct IfgKernelConfig {
    pub multilook_range: usize,
    pub multilook_azimuth: usize,
    pub coherence_window_range: usize,
    pub coherence_window_azimuth: usize,
    pub geometry_mode: GeometryMode,
    pub sinc_window: SincWindow,
    pub capture_rslc: bool,
    /// Optional residual azimuth shift (pixels) estimated by multi-burst ESD.
    pub azimuth_offset_correction_px: f64,
}

/// Reads a single-burst CInt16 TIFF strictly within the bounded strip buffer budget.
pub fn read_cint16_burst_tiff(
    path: &Path,
    expected_lines: usize,
    expected_samples: usize,
) -> Result<Vec<[i16; 2]>, BurstL2Error> {
    let mut reader = TiffReader::open_with_budget(path, MAX_TIFF_BUFFER_BYTES)?;
    let meta = reader.metadata();
    let width = meta.width as usize;
    let height = meta.height as usize;
    if width != expected_samples || height != expected_lines {
        return Err(BurstL2Error::IncompatiblePair {
            field: "tiff_dimensions".to_string(),
            master: format!("xml={expected_lines}x{expected_samples}"),
            secondary: format!("tiff={height}x{width} ({})", path.display()),
        });
    }
    let row_bytes = reader.row_byte_len();
    let mut row_buf = vec![0u8; row_bytes];
    let mut data = Vec::with_capacity(height * width);
    let mut rows_read = 0usize;
    while reader.read_next_row(&mut row_buf)? {
        for chunk in row_buf.as_chunks::<4>().0 {
            let re = i16::from_le_bytes([chunk[0], chunk[1]]);
            let im = i16::from_le_bytes([chunk[2], chunk[3]]);
            data.push([re, im]);
        }
        rows_read += 1;
    }
    if rows_read != height {
        return Err(BurstL2Error::InvalidRequest(format!(
            "short read on '{}': expected {height} rows, got {rows_read}",
            path.display()
        )));
    }
    Ok(data)
}

#[derive(Clone, Copy)]
pub(crate) enum DemSource<'a> {
    None,
    Subgrid(&'a DemSubgrid),
    Full(&'a GeoTiffDem),
}

impl DemSource<'_> {
    #[inline]
    pub(crate) fn sample(&self, lat: f64, lon: f64) -> Result<Option<f64>, BurstL2Error> {
        match *self {
            Self::None => Ok(None),
            Self::Subgrid(sg) => Ok(sg.sample_bilinear(lat, lon)),
            Self::Full(d) => d.sample_bilinear(lat, lon),
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn resolve_pixel_geometry(
    master_meta: &BurstPhysicsMeta,
    master_orbit: &OrbitInterpolator,
    secondary_meta: &BurstPhysicsMeta,
    secondary_orbit: &OrbitInterpolator,
    lut: &TwoStageGeometryLut,
    dem_src: DemSource<'_>,
    mode: GeometryMode,
    line: usize,
    sample: usize,
    h_init_hint: f64,
) -> Result<(PixelGeometry, bool), BurstL2Error> {
    let sampler =
        |lat: f64, lon: f64| -> Result<Option<f64>, BurstL2Error> { dem_src.sample(lat, lon) };
    match mode {
        GeometryMode::TwoStageLut => {
            let (_, _, h_gg, _) = master_meta.geogrid.interpolate(line as f64, sample as f64);
            let h_init = if h_init_hint.is_finite() {
                h_init_hint
            } else {
                h_gg
            };
            lut.solve_pixel_with_dem_init(line as f64, sample as f64, h_init, h_gg, sampler)
        }
        GeometryMode::ExactPerPixel => solve_pixel_exact(
            master_meta,
            master_orbit,
            secondary_meta,
            secondary_orbit,
            line as f64,
            sample as f64,
            sampler,
        ),
    }
}

/// Full-resolution flattened complex interferogram and power maps for one burst
/// (used by multi-burst ESD and midline-cut stitching prior to multilooking).
pub struct BurstFullResIfg {
    pub lines: usize,
    pub samples: usize,
    /// `M * conj(S_flat)`, NaN where invalid.
    pub ifg_complex: Vec<Complex32>,
    /// `|M|^2`, 0 where invalid.
    pub master_power: Vec<f32>,
    /// `|S_flat|^2`, 0 where invalid.
    pub secondary_power: Vec<f32>,
    pub rg_off_sum: f64,
    pub az_off_sum: f64,
    pub off_count: u64,
    pub dem_used: u64,
    pub dem_checked: u64,
    pub coreg_lut_max_residual_px: f64,
}

/// Deramps the entire secondary burst in parallel.
pub(crate) fn deramp_secondary_burst(
    secondary_slc: &[[i16; 2]],
    secondary_meta: &BurstPhysicsMeta,
    s_ramp: &TopsRampParams,
) -> Vec<Complex32> {
    let s_lines = secondary_meta.lines_per_burst;
    let s_samples = secondary_meta.samples_per_burst;
    let mut s_deramped = vec![Complex32::new(f32::NAN, f32::NAN); s_lines * s_samples];
    s_deramped
        .par_chunks_mut(s_samples)
        .enumerate()
        .for_each(|(l, out_row)| {
            let fv = secondary_meta.first_valid_sample[l];
            let lv = secondary_meta.last_valid_sample[l];
            if fv < 0 || lv < fv {
                return;
            }
            let src_row = &secondary_slc[l * s_samples..(l + 1) * s_samples];
            let c_start = (fv as usize).min(s_samples);
            let c_end = ((lv as usize) + 1).min(s_samples);
            for c in c_start..c_end {
                let [re, im] = src_row[c];
                if (re == 0 && im == 0) || (re == CINT16_NODATA.0 && im == CINT16_NODATA.1) {
                    continue;
                }
                let z = Complex32::new(re as f32, im as f32);
                out_row[c] = s_ramp.deramp_sample(z, l, c);
            }
        });
    s_deramped
}

/// Computes full-resolution flattened complex interferogram for a single burst
/// (with lock-free `DemSubgrid` and row-wise `h_init` warm-starting).
#[allow(clippy::too_many_arguments)]
pub fn compute_full_res_burst_ifg(
    master_slc: &[[i16; 2]],
    secondary_slc: &[[i16; 2]],
    master_meta: &BurstPhysicsMeta,
    master_orbit: &OrbitInterpolator,
    secondary_meta: &BurstPhysicsMeta,
    secondary_orbit: &OrbitInterpolator,
    lut: &TwoStageGeometryLut,
    dem: Option<&GeoTiffDem>,
    geometry_mode: GeometryMode,
    sinc_window: SincWindow,
    azimuth_offset_correction_px: f64,
    line_range: Option<(usize, usize)>,
) -> Result<BurstFullResIfg, BurstL2Error> {
    let m_lines = master_meta.lines_per_burst;
    let m_samples = master_meta.samples_per_burst;
    let s_lines = secondary_meta.lines_per_burst;
    let s_samples = secondary_meta.samples_per_burst;
    let lambda = C_LIGHT / master_meta.radar_frequency;
    let k_phase = 4.0 * PI / lambda;

    let (m_bbox, _) = master_meta.geogrid.burst_bounds(m_lines, m_samples);
    let subgrid = match dem {
        Some(d) => d.extract_subgrid(m_bbox, 0.05)?,
        None => None,
    };
    let dem_src = match (&subgrid, dem) {
        (Some(sg), _) => DemSource::Subgrid(sg),
        (None, Some(d)) => DemSource::Full(d),
        (None, None) => DemSource::None,
    };

    let s_ramp = TopsRampParams::from_meta(secondary_meta, secondary_orbit)?;
    let s_deramped = deramp_secondary_burst(secondary_slc, secondary_meta, &s_ramp);
    let kernel = SincKernelLut::new(sinc_window);
    let coreg_lut_max_residual_px = if line_range.is_none() {
        measure_lut_max_residual(
            master_meta,
            master_orbit,
            secondary_meta,
            secondary_orbit,
            lut,
            dem_src,
        )?
    } else {
        0.0
    };

    let (l_start, l_end) = match line_range {
        Some((a, b)) => (a.min(m_lines), b.min(m_lines)),
        None => (0, m_lines),
    };
    let out_lines = l_end.saturating_sub(l_start);

    struct FullRow {
        ifg: Vec<Complex32>,
        mp: Vec<f32>,
        sp: Vec<f32>,
        rg_off: f64,
        az_off: f64,
        off_n: u64,
        dem_u: u64,
        dem_c: u64,
    }

    let rows: Result<Vec<FullRow>, BurstL2Error> = (l_start..l_end)
        .into_par_iter()
        .map(|l| {
            let mut ifg = vec![Complex32::new(f32::NAN, f32::NAN); m_samples];
            let mut mp = vec![0.0f32; m_samples];
            let mut sp = vec![0.0f32; m_samples];
            let mut rg_off = 0.0f64;
            let mut az_off = 0.0f64;
            let mut off_n = 0u64;
            let mut dem_u = 0u64;
            let mut dem_c = 0u64;

            let fv = master_meta.first_valid_sample[l];
            let lv = master_meta.last_valid_sample[l];
            if fv < 0 || lv < fv {
                return Ok(FullRow {
                    ifg,
                    mp,
                    sp,
                    rg_off,
                    az_off,
                    off_n,
                    dem_u,
                    dem_c,
                });
            }
            let c_start = (fv as usize).min(m_samples);
            let c_end = ((lv as usize) + 1).min(m_samples);
            let mut prev_h = f64::NAN;

            for s in c_start..c_end {
                let [mr, mi] = master_slc[l * m_samples + s];
                if (mr == 0 && mi == 0) || (mr == CINT16_NODATA.0 && mi == CINT16_NODATA.1) {
                    continue;
                }
                let (geom, used_dem) = resolve_pixel_geometry(
                    master_meta,
                    master_orbit,
                    secondary_meta,
                    secondary_orbit,
                    lut,
                    dem_src,
                    geometry_mode,
                    l,
                    s,
                    prev_h,
                )?;
                prev_h = geom.height_m;
                dem_c += 1;
                if used_dem {
                    dem_u += 1;
                }
                let sl_corr = geom.slave_line + azimuth_offset_correction_px;
                let Some(s_deramp_interp) = kernel.interpolate_2d(
                    &s_deramped,
                    s_samples,
                    s_lines,
                    &secondary_meta.first_valid_sample,
                    &secondary_meta.last_valid_sample,
                    sl_corr,
                    geom.slave_sample,
                ) else {
                    continue;
                };
                let s_coreg = s_ramp.reramp_sample(s_deramp_interp, sl_corr, geom.slave_sample)?;
                let phi_ref = k_phase * geom.delta_r_m;
                let (sin_r, cos_r) = phi_ref.sin_cos();
                let s_flat = s_coreg * Complex32::new(cos_r as f32, sin_r as f32);
                let m_c = Complex32::new(mr as f32, mi as f32);
                ifg[s] = m_c * s_flat.conj();
                mp[s] = m_c.norm_sqr();
                sp[s] = s_flat.norm_sqr();
                rg_off += geom.slave_sample - (s as f64);
                az_off += sl_corr - (l as f64);
                off_n += 1;
            }
            Ok(FullRow {
                ifg,
                mp,
                sp,
                rg_off,
                az_off,
                off_n,
                dem_u,
                dem_c,
            })
        })
        .collect();

    let rows = rows?;
    let total = out_lines * m_samples;
    let mut ifg_complex = Vec::with_capacity(total);
    let mut master_power = Vec::with_capacity(total);
    let mut secondary_power = Vec::with_capacity(total);
    let mut rg_off_sum = 0.0f64;
    let mut az_off_sum = 0.0f64;
    let mut off_count = 0u64;
    let mut dem_used = 0u64;
    let mut dem_checked = 0u64;
    for r in rows {
        ifg_complex.extend(r.ifg);
        master_power.extend(r.mp);
        secondary_power.extend(r.sp);
        rg_off_sum += r.rg_off;
        az_off_sum += r.az_off;
        off_count += r.off_n;
        dem_used += r.dem_u;
        dem_checked += r.dem_c;
    }

    Ok(BurstFullResIfg {
        lines: out_lines,
        samples: m_samples,
        ifg_complex,
        master_power,
        secondary_power,
        rg_off_sum,
        az_off_sum,
        off_count,
        dem_used,
        dem_checked,
        coreg_lut_max_residual_px,
    })
}

/// Runs TOPS deramp -> 2D sinc coregistration -> reramp -> reference flattening -> multilook.
#[allow(clippy::too_many_arguments)]
pub fn compute_interferogram(
    master_slc: &[[i16; 2]],
    secondary_slc: &[[i16; 2]],
    master_meta: &BurstPhysicsMeta,
    master_orbit: &OrbitInterpolator,
    secondary_meta: &BurstPhysicsMeta,
    secondary_orbit: &OrbitInterpolator,
    lut: &TwoStageGeometryLut,
    dem: Option<&GeoTiffDem>,
    cfg: IfgKernelConfig,
) -> Result<InterferogramProduct, BurstL2Error> {
    let m_lines = master_meta.lines_per_burst;
    let m_samples = master_meta.samples_per_burst;
    let s_lines = secondary_meta.lines_per_burst;
    let s_samples = secondary_meta.samples_per_burst;
    let lambda = C_LIGHT / master_meta.radar_frequency;
    let k_phase = 4.0 * PI / lambda;

    // 0. Pre-load lock-free DemSubgrid once for the burst WGS84 bounding box (+0.05 deg margin).
    let (m_bbox, _) = master_meta.geogrid.burst_bounds(m_lines, m_samples);
    let subgrid = match dem {
        Some(d) => d.extract_subgrid(m_bbox, 0.05)?,
        None => None,
    };
    let dem_src = match (&subgrid, dem) {
        (Some(sg), _) => DemSource::Subgrid(sg),
        (None, Some(d)) => DemSource::Full(d),
        (None, None) => DemSource::None,
    };

    // 1. Precompute secondary TOPS ramp & deramp entire secondary burst in parallel.
    let s_ramp = TopsRampParams::from_meta(secondary_meta, secondary_orbit)?;
    let s_deramped = deramp_secondary_burst(secondary_slc, secondary_meta, &s_ramp);

    let kernel = SincKernelLut::new(cfg.sinc_window);

    // 2. Measure max LUT vs ExactPerPixel residual across a deterministic 5x5 grid.
    let coreg_lut_max_residual_px = measure_lut_max_residual(
        master_meta,
        master_orbit,
        secondary_meta,
        secondary_orbit,
        lut,
        dem_src,
    )?;

    // 3. When full-resolution RSLC output is requested, compute EVERY master pixel
    // (including trailing border rows/columns outside integer multilook blocks).
    let (rslc_flat, rslc_amplitude_scale) = if cfg.capture_rslc {
        let rows: Result<Vec<Vec<Complex32>>, BurstL2Error> = (0..m_lines)
            .into_par_iter()
            .map(|l| {
                let mut row = vec![Complex32::new(f32::NAN, f32::NAN); m_samples];
                let fv = master_meta.first_valid_sample[l];
                let lv = master_meta.last_valid_sample[l];
                if fv < 0 || lv < fv {
                    return Ok(row);
                }
                let c_start = (fv as usize).min(m_samples);
                let c_end = ((lv as usize) + 1).min(m_samples);
                let mut prev_h = f64::NAN;
                for s in c_start..c_end {
                    let [mr, mi] = master_slc[l * m_samples + s];
                    if (mr == 0 && mi == 0) || (mr == CINT16_NODATA.0 && mi == CINT16_NODATA.1) {
                        continue;
                    }
                    let (geom, _) = resolve_pixel_geometry(
                        master_meta,
                        master_orbit,
                        secondary_meta,
                        secondary_orbit,
                        lut,
                        dem_src,
                        cfg.geometry_mode,
                        l,
                        s,
                        prev_h,
                    )?;
                    prev_h = geom.height_m;
                    let sl_corr = geom.slave_line + cfg.azimuth_offset_correction_px;
                    let Some(s_deramp_interp) = kernel.interpolate_2d(
                        &s_deramped,
                        s_samples,
                        s_lines,
                        &secondary_meta.first_valid_sample,
                        &secondary_meta.last_valid_sample,
                        sl_corr,
                        geom.slave_sample,
                    ) else {
                        continue;
                    };
                    let s_coreg =
                        s_ramp.reramp_sample(s_deramp_interp, sl_corr, geom.slave_sample)?;
                    let phi_ref = k_phase * geom.delta_r_m;
                    let (sin_r, cos_r) = phi_ref.sin_cos();
                    row[s] = s_coreg * Complex32::new(cos_r as f32, sin_r as f32);
                }
                Ok(row)
            })
            .collect();
        let rows = rows?;
        let mut full = Vec::with_capacity(m_lines * m_samples);
        let mut max_abs_comp = 0.0f32;
        for row in rows {
            for v in &row {
                if v.re.is_finite() {
                    max_abs_comp = max_abs_comp.max(v.re.abs());
                }
                if v.im.is_finite() {
                    max_abs_comp = max_abs_comp.max(v.im.abs());
                }
            }
            full.extend(row);
        }
        (Some(full), compute_cint16_scale(max_abs_comp))
    } else {
        (None, 1.0)
    };

    // 4. Process output multilook rows in parallel.
    let ml_az = cfg.multilook_azimuth;
    let ml_rg = cfg.multilook_range;
    let out_h = m_lines / ml_az;
    let out_w = m_samples / ml_rg;
    let block_total = ml_az * ml_rg;
    let same_coh_win = cfg.coherence_window_azimuth == ml_az && cfg.coherence_window_range == ml_rg;
    let coh_az = cfg.coherence_window_azimuth;
    let coh_rg = cfg.coherence_window_range;

    struct RowOut {
        complex: Vec<Complex32>,
        phase: Vec<f32>,
        coh: Vec<f32>,
        amp_db: Vec<f32>,
        rg_off_sum: f64,
        az_off_sum: f64,
        off_count: u64,
        dem_used: u64,
        dem_checked: u64,
    }

    let row_results: Result<Vec<RowOut>, BurstL2Error> = (0..out_h)
        .into_par_iter()
        .map(|ol| {
            let l0 = ol * ml_az;
            let mut complex = vec![Complex32::new(0.0, 0.0); out_w];
            let mut phase = vec![f32::NAN; out_w];
            let mut coh = vec![f32::NAN; out_w];
            let mut amp_db = vec![f32::NAN; out_w];
            let mut rg_off_sum = 0.0f64;
            let mut az_off_sum = 0.0f64;
            let mut off_count = 0u64;
            let mut dem_used = 0u64;
            let mut dem_checked = 0u64;

            for os in 0..out_w {
                let s0 = os * ml_rg;
                let mut sum_ifg = Complex64::new(0.0, 0.0);
                let mut sum_m2 = 0.0f64;
                let mut sum_s2 = 0.0f64;
                let mut valid_n = 0usize;

                let mut prev_h = f64::NAN;
                for dl in 0..ml_az {
                    let l = l0 + dl;
                    let fv = master_meta.first_valid_sample[l];
                    let lv = master_meta.last_valid_sample[l];
                    if fv < 0 || lv < fv {
                        continue;
                    }
                    for ds in 0..ml_rg {
                        let s = s0 + ds;
                        let s_i = s as i32;
                        if s_i < fv || s_i > lv {
                            continue;
                        }
                        let [mr, mi] = master_slc[l * m_samples + s];
                        if (mr == 0 && mi == 0) || (mr == CINT16_NODATA.0 && mi == CINT16_NODATA.1)
                        {
                            continue;
                        }

                        let (geom, used_dem) = resolve_pixel_geometry(
                            master_meta,
                            master_orbit,
                            secondary_meta,
                            secondary_orbit,
                            lut,
                            dem_src,
                            cfg.geometry_mode,
                            l,
                            s,
                            prev_h,
                        )?;
                        prev_h = geom.height_m;
                        dem_checked += 1;
                        if used_dem {
                            dem_used += 1;
                        }
                        let sl_corr = geom.slave_line + cfg.azimuth_offset_correction_px;

                        let s_flat = if let Some(ref full_rslc) = rslc_flat {
                            let v = full_rslc[l * m_samples + s];
                            if !v.re.is_finite() || !v.im.is_finite() {
                                continue;
                            }
                            v
                        } else {
                            let Some(s_deramp_interp) = kernel.interpolate_2d(
                                &s_deramped,
                                s_samples,
                                s_lines,
                                &secondary_meta.first_valid_sample,
                                &secondary_meta.last_valid_sample,
                                sl_corr,
                                geom.slave_sample,
                            ) else {
                                continue;
                            };
                            let s_coreg = s_ramp.reramp_sample(
                                s_deramp_interp,
                                sl_corr,
                                geom.slave_sample,
                            )?;
                            let phi_ref = k_phase * geom.delta_r_m;
                            let (sin_r, cos_r) = phi_ref.sin_cos();
                            s_coreg * Complex32::new(cos_r as f32, sin_r as f32)
                        };

                        let m_c = Complex64::new(mr as f64, mi as f64);
                        let sf_c = Complex64::new(s_flat.re as f64, s_flat.im as f64);
                        sum_ifg += m_c * sf_c.conj();
                        sum_m2 += m_c.norm_sqr();
                        sum_s2 += sf_c.norm_sqr();
                        valid_n += 1;

                        rg_off_sum += geom.slave_sample - (s as f64);
                        az_off_sum += sl_corr - (l as f64);
                        off_count += 1;
                    }
                }

                // Require >= 50% valid pixels in the multilook block.
                if valid_n * 2 >= block_total && sum_m2 > 0.0 && sum_s2 > 0.0 {
                    let denom = (sum_m2 * sum_s2).sqrt();
                    let norm_ifg = sum_ifg / denom;
                    complex[os] = Complex32::new(norm_ifg.re as f32, norm_ifg.im as f32);
                    phase[os] = sum_ifg.im.atan2(sum_ifg.re) as f32;
                    amp_db[os] = (10.0 * (sum_m2 / (valid_n as f64) + 1e-12).log10()) as f32;
                    if same_coh_win {
                        coh[os] = (sum_ifg.norm() / denom).clamp(0.0, 1.0) as f32;
                    } else {
                        // Independent coherence window honoring cfg.geometry_mode.
                        let lc = (l0 + ml_az / 2) as isize;
                        let sc = (s0 + ml_rg / 2) as isize;
                        let half_az = (coh_az / 2) as isize;
                        let half_rg = (coh_rg / 2) as isize;
                        let mut c_ifg = Complex64::new(0.0, 0.0);
                        let mut c_m2 = 0.0f64;
                        let mut c_s2 = 0.0f64;
                        let mut c_valid = 0usize;
                        let mut c_total = 0usize;
                        for rr in (lc - half_az)..(lc - half_az + coh_az as isize) {
                            if rr < 0 || (rr as usize) >= m_lines {
                                continue;
                            }
                            let ru = rr as usize;
                            let fv = master_meta.first_valid_sample[ru];
                            let lv = master_meta.last_valid_sample[ru];
                            for cc in (sc - half_rg)..(sc - half_rg + coh_rg as isize) {
                                if cc < 0 || (cc as usize) >= m_samples {
                                    continue;
                                }
                                c_total += 1;
                                let cu = cc as usize;
                                if fv < 0 || (cu as i32) < fv || (cu as i32) > lv {
                                    continue;
                                }
                                let [mr, mi] = master_slc[ru * m_samples + cu];
                                if (mr == 0 && mi == 0)
                                    || (mr == CINT16_NODATA.0 && mi == CINT16_NODATA.1)
                                {
                                    continue;
                                }
                                let sf = if let Some(ref full_rslc) = rslc_flat {
                                    let v = full_rslc[ru * m_samples + cu];
                                    if !v.re.is_finite() || !v.im.is_finite() {
                                        continue;
                                    }
                                    v
                                } else {
                                    let (g, _) = resolve_pixel_geometry(
                                        master_meta,
                                        master_orbit,
                                        secondary_meta,
                                        secondary_orbit,
                                        lut,
                                        dem_src,
                                        cfg.geometry_mode,
                                        ru,
                                        cu,
                                        prev_h,
                                    )?;
                                    prev_h = g.height_m;
                                    let sl_corr = g.slave_line + cfg.azimuth_offset_correction_px;
                                    let Some(sd) = kernel.interpolate_2d(
                                        &s_deramped,
                                        s_samples,
                                        s_lines,
                                        &secondary_meta.first_valid_sample,
                                        &secondary_meta.last_valid_sample,
                                        sl_corr,
                                        g.slave_sample,
                                    ) else {
                                        continue;
                                    };
                                    let sc_z = s_ramp.reramp_sample(sd, sl_corr, g.slave_sample)?;
                                    let phi_r = k_phase * g.delta_r_m;
                                    let (sr, cr) = phi_r.sin_cos();
                                    sc_z * Complex32::new(cr as f32, sr as f32)
                                };
                                let mc = Complex64::new(mr as f64, mi as f64);
                                let sfc = Complex64::new(sf.re as f64, sf.im as f64);
                                c_ifg += mc * sfc.conj();
                                c_m2 += mc.norm_sqr();
                                c_s2 += sfc.norm_sqr();
                                c_valid += 1;
                            }
                        }
                        if c_total > 0 && c_valid * 2 >= c_total && c_m2 > 0.0 && c_s2 > 0.0 {
                            coh[os] = (c_ifg.norm() / (c_m2 * c_s2).sqrt()).clamp(0.0, 1.0) as f32;
                        }
                    }
                }
            }

            Ok(RowOut {
                complex,
                phase,
                coh,
                amp_db,
                rg_off_sum,
                az_off_sum,
                off_count,
                dem_used,
                dem_checked,
            })
        })
        .collect();

    let rows = row_results?;
    let total_out = out_h * out_w;
    let mut multilook_complex = Vec::with_capacity(total_out);
    let mut wrapped_phase = Vec::with_capacity(total_out);
    let mut coherence = Vec::with_capacity(total_out);
    let mut amplitude_db = Vec::with_capacity(total_out);
    let mut rg_off_sum = 0.0f64;
    let mut az_off_sum = 0.0f64;
    let mut off_count = 0u64;
    let mut dem_used = 0u64;
    let mut dem_checked = 0u64;

    for r in rows {
        multilook_complex.extend(r.complex);
        wrapped_phase.extend(r.phase);
        coherence.extend(r.coh);
        amplitude_db.extend(r.amp_db);
        rg_off_sum += r.rg_off_sum;
        az_off_sum += r.az_off_sum;
        off_count += r.off_count;
        dem_used += r.dem_used;
        dem_checked += r.dem_checked;
    }

    let mut coh_valid: Vec<f32> = coherence
        .iter()
        .copied()
        .filter(|v| v.is_finite())
        .collect();
    coh_valid.sort_by(|a, b| a.total_cmp(b));
    let valid_pixel_ratio = if total_out > 0 {
        coh_valid.len() as f64 / total_out as f64
    } else {
        0.0
    };
    let mean_coherence = if coh_valid.is_empty() {
        0.0
    } else {
        coh_valid.iter().map(|&v| v as f64).sum::<f64>() / (coh_valid.len() as f64)
    };
    let median_coherence = percentile(&coh_valid, 0.50);
    let p90_coherence = percentile(&coh_valid, 0.90);

    let mean_range_offset_px = if off_count > 0 {
        rg_off_sum / (off_count as f64)
    } else {
        0.0
    };
    let mean_azimuth_offset_px = if off_count > 0 {
        az_off_sum / (off_count as f64)
    } else {
        0.0
    };
    let dem_coverage_ratio = if dem_checked > 0 {
        dem_used as f64 / (dem_checked as f64)
    } else {
        0.0
    };

    Ok(InterferogramProduct {
        width: out_w,
        height: out_h,
        multilook_complex,
        wrapped_phase,
        coherence,
        amplitude_db,
        valid_pixel_ratio,
        mean_coherence,
        median_coherence,
        p90_coherence,
        mean_range_offset_px,
        mean_azimuth_offset_px,
        dem_coverage_ratio,
        dem_used_pixels: dem_used,
        dem_checked_pixels: dem_checked,
        coreg_lut_max_residual_px,
        rslc_flat,
        rslc_amplitude_scale,
    })
}

/// Converts a row of optional complex samples into little-endian CInt16 bytes using `scale`.
pub fn encode_rslc_row_cint16(row: &[Complex32], scale: f64, out: &mut Vec<u8>) {
    out.clear();
    out.reserve(row.len() * 4);
    for &v in row {
        let opt = if v.re.is_finite() && v.im.is_finite() {
            Some(v)
        } else {
            None
        };
        let (re, im) = quantize_cint16(opt, scale);
        out.extend_from_slice(&re.to_le_bytes());
        out.extend_from_slice(&im.to_le_bytes());
    }
}

fn measure_lut_max_residual(
    master_meta: &BurstPhysicsMeta,
    master_orbit: &OrbitInterpolator,
    secondary_meta: &BurstPhysicsMeta,
    secondary_orbit: &OrbitInterpolator,
    lut: &TwoStageGeometryLut,
    dem_src: DemSource<'_>,
) -> Result<f64, BurstL2Error> {
    let sampler =
        |lat: f64, lon: f64| -> Result<Option<f64>, BurstL2Error> { dem_src.sample(lat, lon) };
    let mut max_err = 0.0f64;
    let l_max = master_meta.lines_per_burst.saturating_sub(1) as f64;
    let s_max = master_meta.samples_per_burst.saturating_sub(1) as f64;
    for il in 1..=5 {
        let l = l_max * (il as f64 / 6.0);
        let li = l.round() as usize;
        let fv = master_meta.first_valid_sample[li];
        let lv = master_meta.last_valid_sample[li];
        if fv < 0 || lv <= fv {
            continue;
        }
        for is in 1..=5 {
            let s = (fv as f64) + ((lv - fv) as f64) * (is as f64 / 6.0);
            if s < 0.0 || s > s_max {
                continue;
            }
            let (_, _, h_gg, _) = master_meta.geogrid.interpolate(l, s);
            let (g_lut, _) = lut.solve_pixel_with_dem(l, s, h_gg, sampler)?;
            if let Ok((g_ex, _)) = solve_pixel_exact(
                master_meta,
                master_orbit,
                secondary_meta,
                secondary_orbit,
                l,
                s,
                sampler,
            ) {
                let dl = (g_lut.slave_line - g_ex.slave_line).abs();
                let ds = (g_lut.slave_sample - g_ex.slave_sample).abs();
                max_err = max_err.max(dl).max(ds);
            }
        }
    }
    Ok(max_err)
}

fn percentile(sorted: &[f32], q: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * q.clamp(0.0, 1.0)).round() as usize;
    sorted[idx.min(sorted.len() - 1)] as f64
}
