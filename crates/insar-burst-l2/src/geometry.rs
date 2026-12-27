use rayon::prelude::*;

use crate::error::BurstL2Error;
use crate::orbit::OrbitInterpolator;
use crate::xml_meta::BurstPhysicsMeta;

/// Exact SI speed of light in vacuum (m/s).
pub const C_LIGHT: f64 = 299_792_458.0;

/// WGS84 ellipsoid semi-major axis (m).
pub const WGS84_A: f64 = 6_378_137.0;

/// WGS84 inverse flattening.
pub const WGS84_INV_F: f64 = 298.257_223_563;

/// WGS84 flattening.
pub const WGS84_F: f64 = 1.0 / WGS84_INV_F;

/// WGS84 semi-minor axis (m).
pub const WGS84_B: f64 = WGS84_A * (1.0 - WGS84_F);

/// WGS84 first eccentricity squared.
pub const WGS84_E2: f64 = 2.0 * WGS84_F - WGS84_F * WGS84_F;

/// WGS84 second eccentricity squared.
const WGS84_EP2: f64 = (WGS84_A * WGS84_A - WGS84_B * WGS84_B) / (WGS84_B * WGS84_B);

const LUT_STEP_AZ: usize = 16;
const LUT_STEP_RG: usize = 64;
const DEM_MAX_FIXED_POINT_ITERS: usize = 12;
const DEM_CONVERGENCE_M: f64 = 0.05;
const DEM_INITIAL_DAMPING: f64 = 0.7;
const DEM_MIN_DAMPING: f64 = 0.2;
const DEM_HEIGHT_CLAMP_MIN_M: f64 = -500.0;
const DEM_HEIGHT_CLAMP_MAX_M: f64 = 9_500.0;

/// Converts WGS84 geodetic coordinates `(lat_deg, lon_deg, height_m)` to ECEF `(x, y, z)` in meters.
pub fn llh_to_ecef(lat_deg: f64, lon_deg: f64, height_m: f64) -> [f64; 3] {
    let lat = lat_deg.to_radians();
    let lon = lon_deg.to_radians();
    let sin_lat = lat.sin();
    let cos_lat = lat.cos();
    let sin_lon = lon.sin();
    let cos_lon = lon.cos();
    let n = WGS84_A / (1.0 - WGS84_E2 * sin_lat * sin_lat).sqrt();
    let r = (n + height_m) * cos_lat;
    [
        r * cos_lon,
        r * sin_lon,
        (n * (1.0 - WGS84_E2) + height_m) * sin_lat,
    ]
}

/// Converts ECEF `(x, y, z)` in meters to WGS84 geodetic `(lat_deg, lon_deg, height_m)`.
/// Uses Bowring's formula refined with two exact iterations for sub-nanometer accuracy at all heights.
pub fn ecef_to_llh(x: [f64; 3]) -> (f64, f64, f64) {
    let p = (x[0] * x[0] + x[1] * x[1]).sqrt();
    let lon = x[1].atan2(x[0]);
    if p < 1e-12 {
        let lat = if x[2] >= 0.0 {
            std::f64::consts::FRAC_PI_2
        } else {
            -std::f64::consts::FRAC_PI_2
        };
        let h = x[2].abs() - WGS84_B;
        return (lat.to_degrees(), lon.to_degrees(), h);
    }

    let theta = (x[2] * WGS84_A).atan2(p * WGS84_B);
    let sin_t = theta.sin();
    let cos_t = theta.cos();
    let mut lat = (x[2] + WGS84_EP2 * WGS84_B * sin_t * sin_t * sin_t)
        .atan2(p - WGS84_E2 * WGS84_A * cos_t * cos_t * cos_t);

    for _ in 0..2 {
        let sin_lat = lat.sin();
        let n = WGS84_A / (1.0 - WGS84_E2 * sin_lat * sin_lat).sqrt();
        lat = (x[2] + WGS84_E2 * n * sin_lat).atan2(p);
    }

    let sin_lat = lat.sin();
    let cos_lat = lat.cos();
    let n = WGS84_A / (1.0 - WGS84_E2 * sin_lat * sin_lat).sqrt();
    let h = if cos_lat.abs() > 1e-6 {
        p / cos_lat - n
    } else {
        x[2] / sin_lat - n * (1.0 - WGS84_E2)
    };
    (lat.to_degrees(), lon.to_degrees(), h)
}

/// Forward Zero-Doppler Range-Doppler solver:
/// maps burst-local `(line, sample)` and exact WGS84 ellipsoidal height `height_m` to ground ECEF `X`.
pub fn radar_to_ground_ecef(
    meta: &BurstPhysicsMeta,
    orbit: &OrbitInterpolator,
    line: f64,
    sample: f64,
    height_m: f64,
    init_ecef: [f64; 3],
) -> Result<[f64; 3], BurstL2Error> {
    let eta = meta.azimuth_time_at_line(line);
    let r_target = meta.slant_range_m_at_sample(sample);
    let sv = orbit.evaluate_offset(meta.burst_start_time, eta)?;
    let p = sv.pos;
    let v = sv.vel;

    let mut x = init_ecef;
    for _ in 0..15 {
        let rx = x[0] - p[0];
        let ry = x[1] - p[1];
        let rz = x[2] - p[2];
        let r2 = rx * rx + ry * ry + rz * rz;
        let (lat_deg, lon_deg, h_cur) = ecef_to_llh(x);
        let lat = lat_deg.to_radians();
        let lon = lon_deg.to_radians();
        let n_hat = [lat.cos() * lon.cos(), lat.cos() * lon.sin(), lat.sin()];

        let f = [
            0.5 * (r2 - r_target * r_target),
            v[0] * rx + v[1] * ry + v[2] * rz,
            h_cur - height_m,
        ];
        let j = [[rx, ry, rz], v, n_hat];
        let dx = solve_3x3(j, [-f[0], -f[1], -f[2]]).ok_or_else(|| {
            BurstL2Error::GeometryDidNotConverge {
                reason: "singular Jacobian in forward Range-Doppler solver".to_string(),
            }
        })?;
        x[0] += dx[0];
        x[1] += dx[1];
        x[2] += dx[2];
        let step_norm = (dx[0] * dx[0] + dx[1] * dx[1] + dx[2] * dx[2]).sqrt();
        if !step_norm.is_finite() {
            return Err(BurstL2Error::GeometryDidNotConverge {
                reason: "non-finite step in forward Range-Doppler solver".to_string(),
            });
        }
        if step_norm < 1e-4 {
            return Ok(x);
        }
    }

    Err(BurstL2Error::GeometryDidNotConverge {
        reason: format!(
            "forward Range-Doppler failed to converge within 15 iterations at line={line:.2}, sample={sample:.2}, h={height_m:.2}"
        ),
    })
}

/// Inverse Zero-Doppler Range-Doppler solver:
/// maps ground ECEF point `x_ecef` to burst-local `(line, sample, slant_range_m)`.
pub fn ground_ecef_to_radar(
    meta: &BurstPhysicsMeta,
    orbit: &OrbitInterpolator,
    x_ecef: [f64; 3],
    eta_init_offset_s: f64,
) -> Result<(f64, f64, f64), BurstL2Error> {
    let t_min = orbit.start_time().seconds_since(meta.burst_start_time);
    let t_max = orbit.stop_time().seconds_since(meta.burst_start_time);
    let mut eta = eta_init_offset_s.clamp(t_min + 1e-6, t_max - 1e-6);

    for _ in 0..12 {
        let sv = orbit.evaluate_offset(meta.burst_start_time, eta)?;
        let rx = x_ecef[0] - sv.pos[0];
        let ry = x_ecef[1] - sv.pos[1];
        let rz = x_ecef[2] - sv.pos[2];
        let g = sv.vel[0] * rx + sv.vel[1] * ry + sv.vel[2] * rz;
        let v2 = sv.vel[0] * sv.vel[0] + sv.vel[1] * sv.vel[1] + sv.vel[2] * sv.vel[2];
        let a_dot_r = sv.acc[0] * rx + sv.acc[1] * ry + sv.acc[2] * rz;
        let gp = a_dot_r - v2;
        if !gp.is_finite() || gp.abs() < 1e-6 {
            return Err(BurstL2Error::GeometryDidNotConverge {
                reason: "degenerate derivative in inverse Range-Doppler solver".to_string(),
            });
        }
        let d_eta = -g / gp;
        eta = (eta + d_eta).clamp(t_min, t_max);
        if d_eta.abs() < 1e-11 {
            let sv_final = orbit.evaluate_offset(meta.burst_start_time, eta)?;
            let dx = x_ecef[0] - sv_final.pos[0];
            let dy = x_ecef[1] - sv_final.pos[1];
            let dz = x_ecef[2] - sv_final.pos[2];
            let r_m = (dx * dx + dy * dy + dz * dz).sqrt();
            let tau = 2.0 * r_m / C_LIGHT;
            let line = eta / meta.azimuth_time_interval;
            let sample = (tau - meta.slant_range_time) * meta.range_sampling_rate;
            return Ok((line, sample, r_m));
        }
    }

    Err(BurstL2Error::GeometryDidNotConverge {
        reason: "inverse Range-Doppler failed to converge within 12 iterations".to_string(),
    })
}

/// Coregistration and reference range difference result at one master pixel.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PixelGeometry {
    pub lat_deg: f64,
    pub lon_deg: f64,
    pub height_m: f64,
    pub slave_line: f64,
    pub slave_sample: f64,
    /// `R_secondary - R_master` in meters.
    pub delta_r_m: f64,
}

/// Interferometric baseline summary computed at the burst center.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BaselineSummary {
    pub temporal_baseline_days: f64,
    pub perp_baseline_m: f64,
    pub parallel_baseline_m: f64,
}

/// Computes signed temporal, perpendicular, and parallel baselines at the burst center.
pub fn compute_baselines(
    master_meta: &BurstPhysicsMeta,
    master_orbit: &OrbitInterpolator,
    secondary_meta: &BurstPhysicsMeta,
    secondary_orbit: &OrbitInterpolator,
) -> Result<BaselineSummary, BurstL2Error> {
    let center_line = 0.5 * (master_meta.lines_per_burst.saturating_sub(1) as f64);
    let center_sample = 0.5 * (master_meta.samples_per_burst.saturating_sub(1) as f64);
    let (lat0, lon0, h0, _) = master_meta.geogrid.interpolate(center_line, center_sample);
    let init_ecef = llh_to_ecef(lat0, lon0, h0);
    let x_c = radar_to_ground_ecef(
        master_meta,
        master_orbit,
        center_line,
        center_sample,
        h0,
        init_ecef,
    )?;

    let eta_m = master_meta.azimuth_time_at_line(center_line);
    let sv_m = master_orbit.evaluate_offset(master_meta.burst_start_time, eta_m)?;

    let eta_s_init = secondary_meta.burst_mid_time_offset_s();
    let (sl, _, _) = ground_ecef_to_radar(secondary_meta, secondary_orbit, x_c, eta_s_init)?;
    let eta_s = secondary_meta.azimuth_time_at_line(sl);
    let sv_s = secondary_orbit.evaluate_offset(secondary_meta.burst_start_time, eta_s)?;

    let b = [
        sv_s.pos[0] - sv_m.pos[0],
        sv_s.pos[1] - sv_m.pos[1],
        sv_s.pos[2] - sv_m.pos[2],
    ];
    let los = [
        x_c[0] - sv_m.pos[0],
        x_c[1] - sv_m.pos[1],
        x_c[2] - sv_m.pos[2],
    ];
    let u_los = normalize_checked(los, "line-of-sight vector")?;
    let u_v = normalize_checked(sv_m.vel, "velocity vector")?;
    let u_perp = normalize_checked(cross(u_v, u_los), "perpendicular baseline axis")?;

    let parallel_baseline_m = dot(b, u_los);
    let perp_baseline_m = dot(b, u_perp);
    let dt_s = secondary_meta
        .burst_start_time
        .seconds_since(master_meta.burst_start_time)
        + (eta_s - eta_m);
    let temporal_baseline_days = dt_s / 86_400.0;

    Ok(BaselineSummary {
        temporal_baseline_days,
        perp_baseline_m,
        parallel_baseline_m,
    })
}

/// Exact single-pixel Range-Doppler solution (used for `GeometryMode::ExactPerPixel` and tests).
#[allow(clippy::too_many_arguments)]
pub fn solve_pixel_exact<F>(
    master_meta: &BurstPhysicsMeta,
    master_orbit: &OrbitInterpolator,
    secondary_meta: &BurstPhysicsMeta,
    secondary_orbit: &OrbitInterpolator,
    line: f64,
    sample: f64,
    mut dem_sampler: F,
) -> Result<(PixelGeometry, bool), BurstL2Error>
where
    F: FnMut(f64, f64) -> Result<Option<f64>, BurstL2Error>,
{
    let (lat0, lon0, h_geogrid, _) = master_meta.geogrid.interpolate(line, sample);
    let mut h = h_geogrid.clamp(DEM_HEIGHT_CLAMP_MIN_M, DEM_HEIGHT_CLAMP_MAX_M);
    let mut x = llh_to_ecef(lat0, lon0, h);
    let mut used_dem = false;
    let r_m = master_meta.slant_range_m_at_sample(sample);
    let mut alpha = DEM_INITIAL_DAMPING;
    let mut prev_step = f64::INFINITY;

    for _ in 0..DEM_MAX_FIXED_POINT_ITERS {
        x = radar_to_ground_ecef(master_meta, master_orbit, line, sample, h, x)?;
        let (lat, lon, _) = ecef_to_llh(x);
        let h_target = if let Some(hd) = dem_sampler(lat, lon)? {
            used_dem = true;
            hd.clamp(DEM_HEIGHT_CLAMP_MIN_M, DEM_HEIGHT_CLAMP_MAX_M)
        } else {
            h_geogrid.clamp(DEM_HEIGHT_CLAMP_MIN_M, DEM_HEIGHT_CLAMP_MAX_M)
        };
        let raw_step = (h_target - h).abs();
        if raw_step > prev_step {
            alpha = (alpha * 0.5).max(DEM_MIN_DAMPING);
        }
        prev_step = raw_step;
        let h_next = (alpha * h_target + (1.0 - alpha) * h)
            .clamp(DEM_HEIGHT_CLAMP_MIN_M, DEM_HEIGHT_CLAMP_MAX_M);
        if (h_next - h).abs() < DEM_CONVERGENCE_M {
            h = h_next;
            break;
        }
        h = h_next;
    }

    x = radar_to_ground_ecef(master_meta, master_orbit, line, sample, h, x)?;
    let (lat_deg, lon_deg, height_m) = ecef_to_llh(x);
    let (slave_line, slave_sample, r_s) = ground_ecef_to_radar(
        secondary_meta,
        secondary_orbit,
        x,
        secondary_meta.burst_mid_time_offset_s(),
    )?;
    Ok((
        PixelGeometry {
            lat_deg,
            lon_deg,
            height_m,
            slave_line,
            slave_sample,
            delta_r_m: r_s - r_m,
        },
        used_dem,
    ))
}

#[derive(Debug, Clone, Copy)]
struct LutNode {
    lat_deg: f64,
    lon_deg: f64,
    slave_line: f64,
    slave_sample: f64,
    delta_r_m: f64,
}

/// Level-1 coarse 3-height quadratic Lagrange geometry LUT on `(step_az=16, step_rg=64)`.
#[derive(Debug, Clone)]
pub struct TwoStageGeometryLut {
    az_coords: Vec<f64>,
    rg_coords: Vec<f64>,
    heights: [f64; 3],
    /// 3 height layers, each row-major `az_coords.len() * rg_coords.len()`.
    layers: [Vec<LutNode>; 3],
}

impl TwoStageGeometryLut {
    /// Builds the 3-height coarse LUT covering `[h_min - 200, h_max + 200]` using Rayon.
    pub fn build(
        master_meta: &BurstPhysicsMeta,
        master_orbit: &OrbitInterpolator,
        secondary_meta: &BurstPhysicsMeta,
        secondary_orbit: &OrbitInterpolator,
        h_min: f64,
        h_max: f64,
    ) -> Result<Self, BurstL2Error> {
        let lo = h_min - 200.0;
        let hi = (h_max + 200.0).max(lo + 400.0);
        let heights = [lo, 0.5 * (lo + hi), hi];

        let az_coords = build_axis_coords(master_meta.lines_per_burst, LUT_STEP_AZ);
        let rg_coords = build_axis_coords(master_meta.samples_per_burst, LUT_STEP_RG);
        let n_az = az_coords.len();
        let n_rg = rg_coords.len();
        let eta_s_init = secondary_meta.burst_mid_time_offset_s();

        let build_layer = |h: f64| -> Result<Vec<LutNode>, BurstL2Error> {
            let rows: Result<Vec<Vec<LutNode>>, BurstL2Error> = az_coords
                .par_iter()
                .map(|&line| {
                    let mut row = Vec::with_capacity(n_rg);
                    for &sample in &rg_coords {
                        let (lat0, lon0, _, _) = master_meta.geogrid.interpolate(line, sample);
                        let init_ecef = llh_to_ecef(lat0, lon0, h);
                        let x = radar_to_ground_ecef(
                            master_meta,
                            master_orbit,
                            line,
                            sample,
                            h,
                            init_ecef,
                        )?;
                        let (lat_deg, lon_deg, _) = ecef_to_llh(x);
                        let (slave_line, slave_sample, r_s) =
                            ground_ecef_to_radar(secondary_meta, secondary_orbit, x, eta_s_init)?;
                        let r_m = master_meta.slant_range_m_at_sample(sample);
                        row.push(LutNode {
                            lat_deg,
                            lon_deg,
                            slave_line,
                            slave_sample,
                            delta_r_m: r_s - r_m,
                        });
                    }
                    Ok(row)
                })
                .collect();
            let mut flat = Vec::with_capacity(n_az * n_rg);
            for r in rows? {
                flat.extend(r);
            }
            Ok(flat)
        };

        let layer0 = build_layer(heights[0])?;
        let layer1 = build_layer(heights[1])?;
        let layer2 = build_layer(heights[2])?;

        Ok(Self {
            az_coords,
            rg_coords,
            heights,
            layers: [layer0, layer1, layer2],
        })
    }

    pub fn heights(&self) -> [f64; 3] {
        self.heights
    }

    /// Evaluates `(lat_deg, lon_deg, slave_line, slave_sample, delta_r_m)` at `(line, sample, h)`.
    pub fn evaluate(&self, line: f64, sample: f64, h: f64) -> PixelGeometry {
        let (i0, i1, tl) = bracket_axis(&self.az_coords, line);
        let (j0, j1, tp) = bracket_axis(&self.rg_coords, sample);
        let n_rg = self.rg_coords.len();

        let (q0, q1, q2) = quad_lagrange_weights(&self.heights, h);

        let sample_layer = |layer: &[LutNode]| -> (f64, f64, f64, f64, f64) {
            let n00 = layer[i0 * n_rg + j0];
            let n01 = layer[i0 * n_rg + j1];
            let n10 = layer[i1 * n_rg + j0];
            let n11 = layer[i1 * n_rg + j1];
            let w00 = (1.0 - tl) * (1.0 - tp);
            let w01 = (1.0 - tl) * tp;
            let w10 = tl * (1.0 - tp);
            let w11 = tl * tp;

            let lat = w00 * n00.lat_deg + w01 * n01.lat_deg + w10 * n10.lat_deg + w11 * n11.lat_deg;
            let lon0 = n00.lon_deg;
            let lon = lon0
                + w01 * wrap_dlon(n01.lon_deg - lon0)
                + w10 * wrap_dlon(n10.lon_deg - lon0)
                + w11 * wrap_dlon(n11.lon_deg - lon0);
            let sl = w00 * n00.slave_line
                + w01 * n01.slave_line
                + w10 * n10.slave_line
                + w11 * n11.slave_line;
            let ss = w00 * n00.slave_sample
                + w01 * n01.slave_sample
                + w10 * n10.slave_sample
                + w11 * n11.slave_sample;
            let dr = w00 * n00.delta_r_m
                + w01 * n01.delta_r_m
                + w10 * n10.delta_r_m
                + w11 * n11.delta_r_m;
            (lat, lon, sl, ss, dr)
        };

        let a = sample_layer(&self.layers[0]);
        let b = sample_layer(&self.layers[1]);
        let c = sample_layer(&self.layers[2]);

        let lon_ref = a.1;
        let lon = lon_ref + q1 * wrap_dlon(b.1 - lon_ref) + q2 * wrap_dlon(c.1 - lon_ref);

        PixelGeometry {
            lat_deg: q0 * a.0 + q1 * b.0 + q2 * c.0,
            lon_deg: lon,
            height_m: h,
            slave_line: q0 * a.2 + q1 * b.2 + q2 * c.2,
            slave_sample: q0 * a.3 + q1 * b.3 + q2 * c.3,
            delta_r_m: q0 * a.4 + q1 * b.4 + q2 * c.4,
        }
    }

    /// Evaluates only `(lat_deg, lon_deg)` at `(line, sample, h)` during DEM fixed-point iteration.
    #[inline]
    pub fn evaluate_lat_lon(&self, line: f64, sample: f64, h: f64) -> (f64, f64) {
        let g = self.evaluate(line, sample, h);
        (g.lat_deg, g.lon_deg)
    }

    /// Level-2 per-pixel DEM-coupled damped fixed-point solver.
    /// Propagates DEM decode/I/O errors immediately; returns `(PixelGeometry, used_external_dem)`.
    pub fn solve_pixel_with_dem<F>(
        &self,
        line: f64,
        sample: f64,
        h_geogrid: f64,
        dem_sampler: F,
    ) -> Result<(PixelGeometry, bool), BurstL2Error>
    where
        F: FnMut(f64, f64) -> Result<Option<f64>, BurstL2Error>,
    {
        self.solve_pixel_with_dem_init(line, sample, h_geogrid, h_geogrid, dem_sampler)
    }

    /// Warm-started variant accepting a neighbor's converged `h_init` to cut fixed-point
    /// iterations down to 1–2 while preserving `h_fallback` when the DEM has no coverage.
    pub fn solve_pixel_with_dem_init<F>(
        &self,
        line: f64,
        sample: f64,
        h_init: f64,
        h_fallback: f64,
        mut dem_sampler: F,
    ) -> Result<(PixelGeometry, bool), BurstL2Error>
    where
        F: FnMut(f64, f64) -> Result<Option<f64>, BurstL2Error>,
    {
        let h_min_clamp = self.heights[0].min(DEM_HEIGHT_CLAMP_MIN_M);
        let h_max_clamp = self.heights[2].max(DEM_HEIGHT_CLAMP_MAX_M);
        let mut h = h_init.clamp(h_min_clamp, h_max_clamp);
        let mut used_dem = false;
        let mut alpha = DEM_INITIAL_DAMPING;
        let mut prev_step = f64::INFINITY;
        for _ in 0..DEM_MAX_FIXED_POINT_ITERS {
            let (lat, lon) = self.evaluate_lat_lon(line, sample, h);
            let h_target = if let Some(hd) = dem_sampler(lat, lon)? {
                used_dem = true;
                hd.clamp(h_min_clamp, h_max_clamp)
            } else {
                h_fallback.clamp(h_min_clamp, h_max_clamp)
            };
            let raw_step = (h_target - h).abs();
            if raw_step > prev_step {
                alpha = (alpha * 0.5).max(DEM_MIN_DAMPING);
            }
            prev_step = raw_step;
            let h_next = (alpha * h_target + (1.0 - alpha) * h).clamp(h_min_clamp, h_max_clamp);
            if (h_next - h).abs() < DEM_CONVERGENCE_M {
                h = h_next;
                break;
            }
            h = h_next;
        }
        Ok((self.evaluate(line, sample, h), used_dem))
    }
}

fn build_axis_coords(length: usize, step: usize) -> Vec<f64> {
    let last = length.saturating_sub(1);
    let mut coords = Vec::new();
    let mut pos = 0usize;
    while pos < last {
        coords.push(pos as f64);
        pos += step;
    }
    coords.push(last as f64);
    coords
}

fn bracket_axis(axis: &[f64], x: f64) -> (usize, usize, f64) {
    let n = axis.len();
    if x <= axis[0] {
        return (0, 1.min(n - 1), 0.0);
    }
    if x >= axis[n - 1] {
        return (n.saturating_sub(2), n - 1, 1.0);
    }
    let hi = axis.partition_point(|&v| v < x);
    let lo = hi - 1;
    let span = axis[hi] - axis[lo];
    let t = if span > 0.0 {
        (x - axis[lo]) / span
    } else {
        0.0
    };
    (lo, hi, t)
}

#[inline]
fn quad_lagrange_weights(h: &[f64; 3], x: f64) -> (f64, f64, f64) {
    let w0 = ((x - h[1]) * (x - h[2])) / ((h[0] - h[1]) * (h[0] - h[2]));
    let w1 = ((x - h[0]) * (x - h[2])) / ((h[1] - h[0]) * (h[1] - h[2]));
    let w2 = ((x - h[0]) * (x - h[1])) / ((h[2] - h[0]) * (h[2] - h[1]));
    (w0, w1, w2)
}

#[inline]
fn wrap_dlon(d: f64) -> f64 {
    if d > 180.0 {
        d - 360.0
    } else if d < -180.0 {
        d + 360.0
    } else {
        d
    }
}

#[inline]
fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
fn normalize_checked(v: [f64; 3], label: &str) -> Result<[f64; 3], BurstL2Error> {
    let n = dot(v, v).sqrt();
    if !n.is_finite() || n < 1e-12 {
        return Err(BurstL2Error::GeometryDidNotConverge {
            reason: format!("degenerate {label} norm ({n}) in baseline calculation"),
        });
    }
    Ok([v[0] / n, v[1] / n, v[2] / n])
}

fn solve_3x3(m: [[f64; 3]; 3], b: [f64; 3]) -> Option<[f64; 3]> {
    let det = m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
        - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
        + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
    if !det.is_finite() || det.abs() < 1e-18 {
        return None;
    }
    let inv = 1.0 / det;
    let x0 = (b[0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
        - m[0][1] * (b[1] * m[2][2] - m[1][2] * b[2])
        + m[0][2] * (b[1] * m[2][1] - m[1][1] * b[2]))
        * inv;
    let x1 = (m[0][0] * (b[1] * m[2][2] - m[1][2] * b[2])
        - b[0] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
        + m[0][2] * (m[1][0] * b[2] - b[1] * m[2][0]))
        * inv;
    let x2 = (m[0][0] * (m[1][1] * b[2] - b[1] * m[2][1])
        - m[0][1] * (m[1][0] * b[2] - b[1] * m[2][0])
        + b[0] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]))
        * inv;
    Some([x0, x1, x2])
}
