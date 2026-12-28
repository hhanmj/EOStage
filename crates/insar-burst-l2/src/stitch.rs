//! Seamless multi-burst TOPS stitching with midline seam cuts and unified
//! post-stitch multilooking, Goldstein filtering, unwrapping, and WGS84 geocoding.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Instant;

use num_complex::{Complex32, Complex64};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::atomic_io;
use crate::dem::{DemSubgrid, GeoTiffDem};
use crate::error::BurstL2Error;
use crate::esd::{
    accumulate_overlap_esd, detect_burst_overlap, finalize_esd_estimate, BurstOverlapWindow,
    EsdConfig, EsdQcReport, ESD_CONVERGENCE_PX,
};
use crate::geocode::{
    geocode_to_wgs84, geocode_to_wgs84_cropped_congruent, write_geocoded_geotiffs,
    write_mercator_overlay_pngs, CroppedGeocodedProduct, GeocodeConfig, RadarLayers,
};
use crate::geometry::{compute_baselines, TwoStageGeometryLut};
use crate::goldstein::{apply_goldstein_filter, GoldsteinConfig};
use crate::interferogram::{
    compute_full_res_burst_ifg, compute_interferogram, read_cint16_burst_tiff, BurstFullResIfg,
    IfgKernelConfig,
};
use crate::orbit::OrbitInterpolator;
use crate::preview::{
    write_coherence_preview_with_legend, write_los_displacement_preview_with_legend,
    write_unwrapped_phase_preview_with_legend, write_wrapped_phase_preview_with_legend,
};
use crate::tiff_out::{write_float32_geotiff, GeoGcp};
use crate::tops_ramp::TopsRampParams;
use crate::types::{
    BurstIfgQcReport, BurstIfgRequest, BurstIfgResult, BurstSelector, GeometryMode, PreflightPlan,
    SincWindow, StageProgress,
};
use crate::unwrap::{unwrap_phase_2d, UnwrapConfig, UnwrapMethod, UnwrapQcReport};
use crate::xml_meta::{BurstPhysicsMeta, GeoGridPoint, GeoGridTable};

/// File paths for one consecutive master/secondary burst pair inside a multi-burst stack.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BurstPairPaths {
    pub master_tiff: PathBuf,
    pub master_xml: PathBuf,
    pub secondary_tiff: PathBuf,
    pub secondary_xml: PathBuf,
    #[serde(default)]
    pub master_burst_selector: Option<BurstSelector>,
    #[serde(default)]
    pub secondary_burst_selector: Option<BurstSelector>,
}

fn default_true() -> bool {
    true
}

/// Request specification for consecutive multi-burst TOPS D-InSAR with ESD and stitching.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MultiBurstIfgRequest {
    pub pairs: Vec<BurstPairPaths>,
    pub master_eof: Option<PathBuf>,
    pub secondary_eof: Option<PathBuf>,
    pub dem_path: Option<PathBuf>,
    pub output_dir: PathBuf,
    pub rslc_output_dir: Option<PathBuf>,
    pub multilook_range: usize,
    pub multilook_azimuth: usize,
    pub coherence_window_range: Option<usize>,
    pub coherence_window_azimuth: Option<usize>,
    pub geometry_mode: GeometryMode,
    pub sinc_window: SincWindow,
    pub allow_zero_temporal_baseline: bool,
    pub overwrite: bool,
    pub write_rslc: bool,
    #[serde(default = "default_true")]
    pub include_preview_legend: bool,
    #[serde(default)]
    pub goldstein: GoldsteinConfig,
    #[serde(default)]
    pub unwrap: UnwrapConfig,
    #[serde(default)]
    pub geocode: GeocodeConfig,
    #[serde(default = "default_true")]
    pub run_unwrap: bool,
    #[serde(default)]
    pub esd: EsdConfig,
}

/// Output of full-resolution midline-cut stitching across `K` consecutive bursts.
pub struct StitchedFullResIfg {
    pub lines: usize,
    pub samples: usize,
    pub ifg_complex: Vec<Complex32>,
    pub master_power: Vec<f32>,
    pub secondary_power: Vec<f32>,
    pub first_valid_sample: Vec<i32>,
    pub last_valid_sample: Vec<i32>,
}

/// Performs deterministic midline seam-cut stitching across consecutive bursts on a
/// global continuous azimuth grid, with valid-sample fallback across overlapping sides.
pub fn stitch_midline_seam(
    samples: usize,
    row_offsets: &[usize],
    burst_lines: &[usize],
    burst_ifgs: &[&[Complex32]],
    burst_mp: &[&[f32]],
    burst_sp: &[&[f32]],
) -> Result<StitchedFullResIfg, BurstL2Error> {
    let k_count = row_offsets.len();
    if k_count == 0
        || burst_lines.len() != k_count
        || burst_ifgs.len() != k_count
        || burst_mp.len() != k_count
        || burst_sp.len() != k_count
    {
        return Err(BurstL2Error::InvalidRequest(
            "stitch_midline_seam buffer counts must match row_offsets length".to_string(),
        ));
    }

    let mut total_lines = 0usize;
    for k in 0..k_count {
        let end = row_offsets[k]
            .checked_add(burst_lines[k])
            .ok_or_else(|| BurstL2Error::ArithmeticOverflow("stitched total_lines".to_string()))?;
        total_lines = total_lines.max(end);
    }
    let total = total_lines
        .checked_mul(samples)
        .ok_or_else(|| BurstL2Error::ArithmeticOverflow("stitched grid size".to_string()))?;

    // Midline cut between burst k and burst k+1.
    let mut cuts = Vec::with_capacity(k_count.saturating_sub(1));
    for k in 0..(k_count - 1) {
        let ovl_start = row_offsets[k + 1];
        let ovl_end = (row_offsets[k] + burst_lines[k]).saturating_sub(1);
        let cut = if ovl_end >= ovl_start {
            (ovl_start + ovl_end) / 2
        } else {
            ovl_start
        };
        cuts.push(cut);
    }

    let mut ifg_complex = vec![Complex32::new(f32::NAN, f32::NAN); total];
    let mut master_power = vec![0.0f32; total];
    let mut secondary_power = vec![0.0f32; total];
    let mut first_valid_sample = vec![-1i32; total_lines];
    let mut last_valid_sample = vec![-1i32; total_lines];

    for gr in 0..total_lines {
        // Choose primary burst according to midline seam cuts.
        let mut primary = k_count - 1;
        for (k, &cut) in cuts.iter().enumerate() {
            if gr < cut {
                primary = k;
                break;
            }
        }
        // Build candidate order starting with primary burst, then any other covering bursts.
        let mut candidates: Vec<usize> = Vec::with_capacity(2);
        if gr >= row_offsets[primary] && gr < row_offsets[primary] + burst_lines[primary] {
            candidates.push(primary);
        }
        for (k, (&off, &len)) in row_offsets.iter().zip(burst_lines.iter()).enumerate() {
            if k != primary && gr >= off && gr < off + len {
                candidates.push(k);
            }
        }
        if candidates.is_empty() {
            continue;
        }

        let dst_row = gr * samples;
        let mut row_fv: i32 = -1;
        let mut row_lv: i32 = -1;
        for s in 0..samples {
            for &bk in &candidates {
                let local_r = gr - row_offsets[bk];
                let src_idx = local_r * samples + s;
                let z = burst_ifgs[bk][src_idx];
                if z.re.is_finite() && z.im.is_finite() {
                    ifg_complex[dst_row + s] = z;
                    master_power[dst_row + s] = burst_mp[bk][src_idx];
                    secondary_power[dst_row + s] = burst_sp[bk][src_idx];
                    if row_fv < 0 {
                        row_fv = s as i32;
                    }
                    row_lv = s as i32;
                    break;
                }
            }
        }
        first_valid_sample[gr] = row_fv;
        last_valid_sample[gr] = row_lv;
    }

    Ok(StitchedFullResIfg {
        lines: total_lines,
        samples,
        ifg_complex,
        master_power,
        secondary_power,
        first_valid_sample,
        last_valid_sample,
    })
}

/// Computes global `t0`-referenced integer azimuth row offsets to eliminate cumulative drift.
fn compute_global_row_offsets(
    metas: &[&BurstPhysicsMeta],
) -> Result<(Vec<usize>, usize), BurstL2Error> {
    if metas.is_empty() {
        return Err(BurstL2Error::InvalidRequest(
            "multi-burst metadata list is empty".to_string(),
        ));
    }
    let t0 = metas[0].burst_start_time;
    let dt_az = metas[0].azimuth_time_interval;
    if !dt_az.is_finite() || dt_az <= 0.0 {
        return Err(BurstL2Error::InvalidRequest(
            "invalid azimuth_time_interval for multi-burst stitching".to_string(),
        ));
    }
    let mut offsets = Vec::with_capacity(metas.len());
    offsets.push(0usize);
    let mut total_lines = metas[0].lines_per_burst;
    for k in 1..metas.len() {
        let dt = metas[k].burst_start_time.seconds_since(t0);
        if !dt.is_finite() || dt <= 0.0 {
            return Err(BurstL2Error::InvalidRequest(format!(
                "burst {k} start time does not advance monotonically from burst 0 (dt={dt:.6} s)"
            )));
        }
        let off = (dt / dt_az).round() as usize;
        if off <= offsets[k - 1] {
            return Err(BurstL2Error::InvalidRequest(format!(
                "burst {k} global row offset ({off}) is not strictly greater than previous ({})",
                offsets[k - 1]
            )));
        }
        offsets.push(off);
        let end = off.checked_add(metas[k].lines_per_burst).ok_or_else(|| {
            BurstL2Error::ArithmeticOverflow("multi-burst total_lines".to_string())
        })?;
        total_lines = total_lines.max(end);
    }
    Ok((offsets, total_lines))
}

/// Validates a multi-burst request strictly read-only with zero disk side effects.
pub fn preflight_multi_burst_pair(
    req: &MultiBurstIfgRequest,
) -> Result<PreflightPlan, BurstL2Error> {
    if req.pairs.is_empty() {
        return Err(BurstL2Error::InvalidRequest(
            "multi-burst request must contain at least 1 burst pair".to_string(),
        ));
    }
    req.goldstein.validate()?;
    req.unwrap.validate()?;
    req.geocode.validate()?;
    req.esd.validate()?;
    let mut plans = Vec::with_capacity(req.pairs.len());
    let mut m_metas = Vec::with_capacity(req.pairs.len());
    let mut s_metas = Vec::with_capacity(req.pairs.len());
    for pair in &req.pairs {
        let single = single_req_from_pair(req, pair);
        let validated = atomic_io::validate_inputs(&single)?;
        plans.push(validated.plan);
        m_metas.push(validated.master_meta);
        s_metas.push(validated.secondary_meta);
    }
    let mut order: Vec<usize> = (0..m_metas.len()).collect();
    order.sort_by_key(|&i| m_metas[i].burst_start_time);

    let ordered_m: Vec<&BurstPhysicsMeta> = order.iter().map(|&i| &m_metas[i]).collect();
    let mut merged_bbox = [
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    ];
    for m in &ordered_m {
        let (bb, _) = m
            .geogrid
            .burst_bounds(m.lines_per_burst, m.samples_per_burst);
        merged_bbox[0] = merged_bbox[0].min(bb[0]);
        merged_bbox[1] = merged_bbox[1].min(bb[1]);
        merged_bbox[2] = merged_bbox[2].max(bb[2]);
        merged_bbox[3] = merged_bbox[3].max(bb[3]);
    }
    for w in order.windows(2) {
        let _ = detect_burst_overlap(&m_metas[w[0]], &m_metas[w[1]])?;
        let _ = detect_burst_overlap(&s_metas[w[0]], &s_metas[w[1]])?;
    }
    let (_, total_lines) = compute_global_row_offsets(&ordered_m)?;
    if req.geocode.enabled {
        let _ = req.geocode.validate_grid_bounds(merged_bbox)?;
    }

    let mut summary = plans[order[0]].clone();
    summary.master_lines = total_lines;
    summary.output_height = total_lines / req.multilook_azimuth;
    if summary.output_height == 0 || summary.output_width == 0 {
        return Err(BurstL2Error::InvalidRequest(
            "multilook exceeds stitched burst dimensions".to_string(),
        ));
    }
    let mut merged_warnings = Vec::new();
    for i in &order {
        for w in &plans[*i].warnings {
            if !merged_warnings.contains(w) {
                merged_warnings.push(w.clone());
            }
        }
    }
    summary.warnings = merged_warnings;
    Ok(summary)
}

/// Runs consecutive multi-burst TOPS D-InSAR with ESD azimuth compensation,
/// midline seamless stitching, unified multilooking, Goldstein filtering,
/// quality-guided unwrapping, and WGS84 geocoding.
pub fn run_multi_burst_dinsar(
    req: &MultiBurstIfgRequest,
    progress: Option<&dyn Fn(StageProgress)>,
) -> Result<BurstIfgResult, BurstL2Error> {
    if req.pairs.is_empty() {
        return Err(BurstL2Error::InvalidRequest(
            "multi-burst request must contain at least 1 burst pair".to_string(),
        ));
    }
    if req.pairs.len() == 1 {
        let single = single_req_from_pair(req, &req.pairs[0]);
        return crate::run_single_burst_dinsar(&single, progress);
    }

    let t_total = Instant::now();
    let mut stage_ms: BTreeMap<String, u64> = BTreeMap::new();
    let emit = |stage: &str, fraction: f64, message: &str| {
        if let Some(cb) = progress {
            cb(StageProgress {
                stage: stage.to_string(),
                fraction,
                message: message.to_string(),
            });
        }
    };

    emit(
        "preflight",
        0.0,
        "Validating multi-burst pairs, overlaps, orbits, and DEM",
    );
    let t0 = Instant::now();
    req.goldstein.validate()?;
    req.unwrap.validate()?;
    req.geocode.validate()?;
    req.esd.validate()?;

    let mut validated_pairs = Vec::with_capacity(req.pairs.len());
    for pair in &req.pairs {
        let single = single_req_from_pair(req, pair);
        validated_pairs.push((pair, atomic_io::validate_inputs(&single)?));
    }
    validated_pairs.sort_by_key(|(_, v)| v.master_meta.burst_start_time);

    let k_count = validated_pairs.len();
    let mut overlaps: Vec<BurstOverlapWindow> = Vec::with_capacity(k_count - 1);
    let ordered_m_refs: Vec<&BurstPhysicsMeta> = validated_pairs
        .iter()
        .map(|(_, v)| &v.master_meta)
        .collect();
    let (row_offsets, total_lines) = compute_global_row_offsets(&ordered_m_refs)?;
    for k in 0..(k_count - 1) {
        let ovl = detect_burst_overlap(
            &validated_pairs[k].1.master_meta,
            &validated_pairs[k + 1].1.master_meta,
        )?;
        // Validate secondary burst ordering, swath/pol/sampling consistency, and positive overlap.
        let _ = detect_burst_overlap(
            &validated_pairs[k].1.secondary_meta,
            &validated_pairs[k + 1].1.secondary_meta,
        )?;
        overlaps.push(ovl);
    }
    let _ = total_lines;
    let samples = validated_pairs[0].1.master_meta.samples_per_burst;
    let mut warnings = Vec::new();
    for (_, v) in &validated_pairs {
        for w in &v.plan.warnings {
            if !warnings.contains(w) {
                warnings.push(w.clone());
            }
        }
    }
    let dem: Option<GeoTiffDem> = validated_pairs[0].1.dem.take();
    let coh_win_rg = validated_pairs[0].1.coh_win_rg;
    let coh_win_az = validated_pairs[0].1.coh_win_az;
    let dem_source = validated_pairs[0].1.plan.dem_source.clone();
    stage_ms.insert("preflight".to_string(), t0.elapsed().as_millis() as u64);

    // Build orbits, TOPS ramps, LUTs (with 24x24 external DEM extrema scan), and load SLC rasters.
    emit("geometry_lut", 0.12, "Building multi-burst geometry LUTs");
    let t_lut = Instant::now();
    let mut m_orbits = Vec::with_capacity(k_count);
    let mut s_orbits = Vec::with_capacity(k_count);
    let mut m_ramps = Vec::with_capacity(k_count);
    let mut luts = Vec::with_capacity(k_count);
    let mut master_slcs = Vec::with_capacity(k_count);
    let mut secondary_slcs = Vec::with_capacity(k_count);

    let center_k = k_count / 2;
    for (pair, v) in &validated_pairs {
        let mo = v.master_meta.build_orbit_interpolator()?;
        let so = v.secondary_meta.build_orbit_interpolator()?;
        let (_, [gg_hmin, gg_hmax]) = v.master_meta.geogrid.burst_bounds(
            v.master_meta.lines_per_burst,
            v.master_meta.samples_per_burst,
        );
        let (h_min, h_max) = if let Some(ref d) = dem {
            let mut lo = gg_hmin;
            let mut hi = gg_hmax;
            let l_max = v.master_meta.lines_per_burst.saturating_sub(1) as f64;
            let s_max = v.master_meta.samples_per_burst.saturating_sub(1) as f64;
            for il in 0..=24 {
                let l = l_max * (il as f64 / 24.0);
                for is in 0..=24 {
                    let s = s_max * (is as f64 / 24.0);
                    let (lat, lon, _, _) = v.master_meta.geogrid.interpolate(l, s);
                    if let Some(h) = d.sample_bilinear(lat, lon)? {
                        lo = lo.min(h);
                        hi = hi.max(h);
                    }
                }
            }
            (lo, hi)
        } else {
            (gg_hmin, gg_hmax)
        };
        let lut =
            TwoStageGeometryLut::build(&v.master_meta, &mo, &v.secondary_meta, &so, h_min, h_max)?;
        let mr = TopsRampParams::from_meta(&v.master_meta, &mo)?;
        m_orbits.push(mo);
        s_orbits.push(so);
        m_ramps.push(mr);
        luts.push(lut);
        master_slcs.push(read_cint16_burst_tiff(
            &pair.master_tiff,
            v.master_meta.lines_per_burst,
            v.master_meta.samples_per_burst,
        )?);
        secondary_slcs.push(read_cint16_burst_tiff(
            &pair.secondary_tiff,
            v.secondary_meta.lines_per_burst,
            v.secondary_meta.samples_per_burst,
        )?);
    }
    stage_ms.insert(
        "geometry_lut".to_string(),
        t_lut.elapsed().as_millis() as u64,
    );

    let baselines = compute_baselines(
        &validated_pairs[center_k].1.master_meta,
        &m_orbits[center_k],
        &validated_pairs[center_k].1.secondary_meta,
        &s_orbits[center_k],
    )?;

    // Optional iterative overlap-only ESD refinement.
    let mut esd_total_px = 0.0f64;
    let mut esd_applied = false;
    let mut esd_coh = 0.0f64;
    let mut esd_pixels = 0usize;
    let mut esd_iters = 0usize;
    let mut esd_warnings = Vec::new();
    if req.esd.enabled {
        emit(
            "esd",
            0.30,
            "Estimating residual azimuth shift via multi-burst ESD",
        );
        let t_esd = Instant::now();
        for iter in 0..req.esd.max_iters {
            let mut z_sum = Complex64::new(0.0, 0.0);
            let mut w_mag_sum = 0.0f64;
            let mut w_df_sum = 0.0f64;
            let mut n_px = 0usize;
            for (k, ovl) in overlaps.iter().enumerate() {
                let n_ovl = ovl.k_line_end.saturating_sub(ovl.k_line_start);
                if n_ovl == 0 {
                    continue;
                }
                let ok = compute_full_res_burst_ifg(
                    &master_slcs[k],
                    &secondary_slcs[k],
                    &validated_pairs[k].1.master_meta,
                    &m_orbits[k],
                    &validated_pairs[k].1.secondary_meta,
                    &s_orbits[k],
                    &luts[k],
                    dem.as_ref(),
                    req.geometry_mode,
                    req.sinc_window,
                    esd_total_px,
                    Some((ovl.k_line_start, ovl.k_line_end)),
                )?;
                let next_lines = validated_pairs[k + 1].1.master_meta.lines_per_burst;
                let n_ovl_next = n_ovl.saturating_add(1).min(next_lines);
                let on = compute_full_res_burst_ifg(
                    &master_slcs[k + 1],
                    &secondary_slcs[k + 1],
                    &validated_pairs[k + 1].1.master_meta,
                    &m_orbits[k + 1],
                    &validated_pairs[k + 1].1.secondary_meta,
                    &s_orbits[k + 1],
                    &luts[k + 1],
                    dem.as_ref(),
                    req.geometry_mode,
                    req.sinc_window,
                    esd_total_px,
                    Some((0, n_ovl_next)),
                )?;
                accumulate_overlap_esd(
                    ovl,
                    &m_ramps[k],
                    &m_ramps[k + 1],
                    &ok,
                    &on,
                    req.esd.min_coherence,
                    &mut z_sum,
                    &mut w_mag_sum,
                    &mut w_df_sum,
                    &mut n_px,
                );
            }
            let dt_az = validated_pairs[0].1.master_meta.azimuth_time_interval;
            let Some(est) = finalize_esd_estimate(z_sum, w_mag_sum, w_df_sum, n_px, dt_az) else {
                esd_warnings.push("ESD_LOW_CONFIDENCE_SKIPPED".to_string());
                break;
            };
            esd_coh = est.weighted_coherence;
            esd_pixels = est.valid_pixels;
            if est.valid_pixels < req.esd.min_pixels
                || est.weighted_coherence < req.esd.min_weighted_coh
            {
                esd_warnings.push("ESD_LOW_CONFIDENCE_SKIPPED".to_string());
                break;
            }
            let step = est
                .delta_l_px
                .clamp(-req.esd.max_iter_shift_px, req.esd.max_iter_shift_px);
            let next_total = (esd_total_px + step)
                .clamp(-req.esd.max_total_shift_px, req.esd.max_total_shift_px);
            let applied_step = next_total - esd_total_px;
            esd_total_px = next_total;
            esd_applied = true;
            esd_iters = iter + 1;
            if applied_step.abs() < ESD_CONVERGENCE_PX {
                break;
            }
        }
        for w in &esd_warnings {
            if !warnings.contains(w) {
                warnings.push(w.clone());
            }
        }
        stage_ms.insert("esd".to_string(), t_esd.elapsed().as_millis() as u64);
    }

    // Full-resolution interferogram generation per burst with converged ESD shift.
    emit(
        "interferogram",
        0.45,
        "Computing full-resolution burst interferograms and stitching",
    );
    let t_ifg = Instant::now();
    let mut full_ifgs: Vec<BurstFullResIfg> = Vec::with_capacity(k_count);
    for k in 0..k_count {
        full_ifgs.push(compute_full_res_burst_ifg(
            &master_slcs[k],
            &secondary_slcs[k],
            &validated_pairs[k].1.master_meta,
            &m_orbits[k],
            &validated_pairs[k].1.secondary_meta,
            &s_orbits[k],
            &luts[k],
            dem.as_ref(),
            req.geometry_mode,
            req.sinc_window,
            esd_total_px,
            None,
        )?);
    }

    let burst_lines: Vec<usize> = full_ifgs.iter().map(|b| b.lines).collect();
    let burst_ifg_refs: Vec<&[Complex32]> =
        full_ifgs.iter().map(|b| b.ifg_complex.as_slice()).collect();
    let burst_mp_refs: Vec<&[f32]> = full_ifgs
        .iter()
        .map(|b| b.master_power.as_slice())
        .collect();
    let burst_sp_refs: Vec<&[f32]> = full_ifgs
        .iter()
        .map(|b| b.secondary_power.as_slice())
        .collect();

    let stitched = stitch_midline_seam(
        samples,
        &row_offsets,
        &burst_lines,
        &burst_ifg_refs,
        &burst_mp_refs,
        &burst_sp_refs,
    )?;

    let mut rg_off_sum = 0.0f64;
    let mut az_off_sum = 0.0f64;
    let mut off_count = 0u64;
    let mut dem_used = 0u64;
    let mut dem_checked = 0u64;
    let mut max_lut_res = 0.0f64;
    for b in &full_ifgs {
        rg_off_sum += b.rg_off_sum;
        az_off_sum += b.az_off_sum;
        off_count += b.off_count;
        dem_used += b.dem_used;
        dem_checked += b.dem_checked;
        max_lut_res = max_lut_res.max(b.coreg_lut_max_residual_px);
    }

    let dem_coverage_ratio = if dem.is_some() && dem_checked > 0 {
        dem_used as f64 / dem_checked as f64
    } else {
        0.0
    };
    if dem.is_some() {
        warnings.retain(|w| w != "PARTIAL_DEM_COVERAGE");
        if dem_coverage_ratio < 0.01 {
            return Err(BurstL2Error::DemNoOverlap {
                coverage_ratio: dem_coverage_ratio,
            });
        }
        if dem_coverage_ratio < 0.99 {
            warnings.push("PARTIAL_DEM_COVERAGE".to_string());
        }
    }

    let ml_az = req.multilook_azimuth;
    let ml_rg = req.multilook_range;
    let out_h = stitched.lines / ml_az;
    let out_w = stitched.samples / ml_rg;
    let block_total = ml_az * ml_rg;
    let total_out = out_h * out_w;
    let same_coh_win = coh_win_az == ml_az && coh_win_rg == ml_rg;
    let mut multilook_complex = vec![Complex32::new(0.0, 0.0); total_out];
    let mut wrapped_phase = vec![f32::NAN; total_out];
    let mut coherence = vec![f32::NAN; total_out];
    let mut amplitude_db = vec![f32::NAN; total_out];

    // Parallel multilook + optional independent sliding coherence window matching single-burst mode.
    multilook_complex
        .par_chunks_mut(out_w)
        .zip(wrapped_phase.par_chunks_mut(out_w))
        .zip(coherence.par_chunks_mut(out_w))
        .zip(amplitude_db.par_chunks_mut(out_w))
        .enumerate()
        .for_each(|(ol, (((ml_row, ph_row), coh_row), amp_row))| {
            let l0 = ol * ml_az;
            let lc = (l0 + ml_az / 2) as isize;
            let half_az = (coh_win_az / 2) as isize;
            let half_rg = (coh_win_rg / 2) as isize;
            for os in 0..out_w {
                let s0 = os * ml_rg;
                let mut sum_ifg = Complex64::new(0.0, 0.0);
                let mut sum_m2 = 0.0f64;
                let mut sum_s2 = 0.0f64;
                let mut valid_n = 0usize;
                for dl in 0..ml_az {
                    let row = (l0 + dl) * stitched.samples;
                    for ds in 0..ml_rg {
                        let idx = row + s0 + ds;
                        let z = stitched.ifg_complex[idx];
                        if z.re.is_finite() && z.im.is_finite() {
                            sum_ifg += Complex64::new(z.re as f64, z.im as f64);
                            sum_m2 += stitched.master_power[idx] as f64;
                            sum_s2 += stitched.secondary_power[idx] as f64;
                            valid_n += 1;
                        }
                    }
                }
                if valid_n * 2 >= block_total && sum_m2 > 0.0 && sum_s2 > 0.0 {
                    let denom = (sum_m2 * sum_s2).sqrt();
                    let norm = sum_ifg / denom;
                    ml_row[os] = Complex32::new(norm.re as f32, norm.im as f32);
                    ph_row[os] = sum_ifg.im.atan2(sum_ifg.re) as f32;
                    amp_row[os] = (10.0 * (sum_m2 / (valid_n as f64) + 1e-12).log10()) as f32;
                    if same_coh_win {
                        coh_row[os] = (sum_ifg.norm() / denom).clamp(0.0, 1.0) as f32;
                    } else {
                        let sc = (s0 + ml_rg / 2) as isize;
                        let mut c_ifg = Complex64::new(0.0, 0.0);
                        let mut c_m2 = 0.0f64;
                        let mut c_s2 = 0.0f64;
                        let mut c_valid = 0usize;
                        let mut c_total = 0usize;
                        for rr in (lc - half_az)..(lc - half_az + coh_win_az as isize) {
                            if rr < 0 || (rr as usize) >= stitched.lines {
                                continue;
                            }
                            let row = (rr as usize) * stitched.samples;
                            for cc in (sc - half_rg)..(sc - half_rg + coh_win_rg as isize) {
                                if cc < 0 || (cc as usize) >= stitched.samples {
                                    continue;
                                }
                                c_total += 1;
                                let idx = row + (cc as usize);
                                let z = stitched.ifg_complex[idx];
                                if z.re.is_finite() && z.im.is_finite() {
                                    c_ifg += Complex64::new(z.re as f64, z.im as f64);
                                    c_m2 += stitched.master_power[idx] as f64;
                                    c_s2 += stitched.secondary_power[idx] as f64;
                                    c_valid += 1;
                                }
                            }
                        }
                        if c_total > 0 && c_valid * 2 >= c_total && c_m2 > 0.0 && c_s2 > 0.0 {
                            coh_row[os] =
                                (c_ifg.norm() / (c_m2 * c_s2).sqrt()).clamp(0.0, 1.0) as f32;
                        }
                    }
                }
            }
        });
    stage_ms.insert(
        "interferogram".to_string(),
        t_ifg.elapsed().as_millis() as u64,
    );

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
        coh_valid.iter().map(|&v| v as f64).sum::<f64>() / coh_valid.len() as f64
    };
    let median_coherence = percentile(&coh_valid, 0.50);
    let p90_coherence = percentile(&coh_valid, 0.90);

    // Build unified stitched BurstPhysicsMeta for geocoding & GCPs.
    let stitched_meta = build_stitched_meta(&validated_pairs, &row_offsets, &stitched)?;
    let stitched_orbit = stitched_meta.build_orbit_interpolator()?;
    let wavelength_m = stitched_meta.wavelength_m();
    let (footprint_bbox, _) = stitched_meta.geogrid.burst_bounds(
        stitched_meta.lines_per_burst,
        stitched_meta.samples_per_burst,
    );

    // Goldstein filter.
    let valid_mask: Vec<bool> = wrapped_phase.iter().map(|v| v.is_finite()).collect();
    let t_gold = Instant::now();
    let (filtered_phase, goldstein_mean_alpha) = if req.goldstein.enabled {
        emit(
            "goldstein",
            0.60,
            "Applying coherence-adaptive Goldstein phase filter",
        );
        let g = apply_goldstein_filter(
            out_w,
            out_h,
            &multilook_complex,
            &coherence,
            &valid_mask,
            &req.goldstein,
        )?;
        stage_ms.insert("goldstein".to_string(), t_gold.elapsed().as_millis() as u64);
        (Some(g.filtered_phase), g.mean_alpha)
    } else {
        (None, 0.0)
    };
    let phase_for_unwrap = filtered_phase.as_deref().unwrap_or(&wrapped_phase);

    // Unwrap.
    let (unwrap_prod, unwrap_qc) = if req.run_unwrap {
        emit(
            "unwrap",
            0.70,
            match req.unwrap.method {
                UnwrapMethod::Mcf => "Unwrapping stitched phase with Costantini MCF",
                UnwrapMethod::QualityGuided => {
                    "Unwrapping stitched phase with quality-guided flood-fill"
                }
            },
        );
        let t_unw = Instant::now();
        let (prod, unwrapper_name, warn_opt) = unwrap_phase_2d(
            out_w,
            out_h,
            phase_for_unwrap,
            &coherence,
            wavelength_m,
            &req.unwrap,
        )?;
        let effective_method = if warn_opt.is_some() {
            UnwrapMethod::QualityGuided
        } else {
            req.unwrap.method
        };
        if let Some(w) = warn_opt {
            warnings.push(w);
        }
        let ref_src_l = (prod.reference_pixel[0] as f64 + 0.5) * (ml_az as f64) - 0.5;
        let ref_src_s = (prod.reference_pixel[1] as f64 + 0.5) * (ml_rg as f64) - 0.5;
        let (ref_lat, ref_lon, _, _) = stitched_meta.geogrid.interpolate(ref_src_l, ref_src_s);
        let qc = UnwrapQcReport {
            unwrapper: unwrapper_name.to_string(),
            unwrap_method: effective_method,
            unwrapped_valid_ratio: prod.unwrapped_valid_ratio,
            residue_count: prod.residue_count,
            residue_density: prod.residue_density,
            connected_components: prod.connected_components,
            main_component_ratio: prod.main_component_ratio,
            re_wrapped_rmse_rad: prod.re_wrapped_rmse_rad,
            reference_pixel: prod.reference_pixel,
            reference_latlon: [ref_lat, ref_lon],
            reference_wrapped_phase_rad: prod.reference_wrapped_phase_rad,
            los_min_mm: prod.los_min_mm,
            los_max_mm: prod.los_max_mm,
            los_mean_mm: prod.los_mean_mm,
            los_p98_abs_mm: prod.los_p98_abs_mm,
            los_robust_clip_abs_mm: prod.los_robust_clip_abs_mm,
        };
        stage_ms.insert("unwrap".to_string(), t_unw.elapsed().as_millis() as u64);
        (Some(prod), Some(qc))
    } else {
        (None, None)
    };

    // Geocode.
    let (geo_prod, geocode_qc) = if req.geocode.enabled {
        emit(
            "geocode",
            0.80,
            "Geocoding stitched interferometric products to WGS84",
        );
        let t_geo = Instant::now();
        let empty_f32 = vec![f32::NAN; total_out];
        let (los_slice, unw_slice) = if let Some(ref up) = unwrap_prod {
            (
                up.los_displacement_mm.as_slice(),
                up.unwrapped_phase.as_slice(),
            )
        } else {
            (empty_f32.as_slice(), empty_f32.as_slice())
        };
        let gp = geocode_to_wgs84(
            &stitched_meta,
            &stitched_orbit,
            dem.as_ref(),
            &RadarLayers {
                width: out_w,
                height: out_h,
                multilook_range: ml_rg,
                multilook_azimuth: ml_az,
                los_displacement_mm: los_slice,
                unwrapped_phase: unw_slice,
                wrapped_phase: phase_for_unwrap,
                coherence: &coherence,
            },
            &req.geocode,
        )?;
        let gqc = gp.qc_report();
        stage_ms.insert("geocode".to_string(), t_geo.elapsed().as_millis() as u64);
        (Some(gp), Some(gqc))
    } else {
        (None, None)
    };

    // Stage outputs atomically.
    emit(
        "write_outputs",
        0.90,
        "Staging stitched GeoTIFFs, previews, overlays, and QC manifest",
    );
    let t_write = Instant::now();
    let staging = atomic_io::StagingDir::create_sibling(&req.output_dir, "multiburst")?;
    let sdir = staging.path();

    let mut gcps = Vec::with_capacity(25);
    for il in 0..=4 {
        let out_l = (out_h.saturating_sub(1) as f64) * (il as f64 / 4.0);
        let src_l = (out_l + 0.5) * (ml_az as f64) - 0.5;
        for is in 0..=4 {
            let out_s = (out_w.saturating_sub(1) as f64) * (is as f64 / 4.0);
            let src_s = (out_s + 0.5) * (ml_rg as f64) - 0.5;
            let (lat_deg, lon_deg, height_m, _) = stitched_meta.geogrid.interpolate(src_l, src_s);
            gcps.push(GeoGcp {
                pixel: out_s,
                line: out_l,
                lon_deg,
                lat_deg,
                height_m,
            });
        }
    }

    let wrapped_name = "wrapped_phase.tif";
    let coh_name = "coherence.tif";
    let amp_name = "amplitude_db.tif";
    let phase_png_name = "wrapped_phase_preview.png";
    let coh_png_name = "coherence_preview.png";
    let filt_png_name = "filtered_phase_preview.png";
    let unw_tif_name = "unwrapped_phase.tif";
    let los_tif_name = "los_displacement_mm.tif";
    let conncomp_tif_name = "conncomp.tif";
    let unw_png_name = "unwrapped_phase_preview.png";
    let los_png_name = "los_displacement_preview.png";
    let los_wgs84_name = "los_displacement_wgs84.tif";
    let unw_wgs84_name = "unwrapped_phase_wgs84.tif";
    let wrap_wgs84_name = "wrapped_phase_wgs84.tif";
    let coh_wgs84_name = "coherence_wgs84.tif";
    let los_3857_name = "los_displacement_map_3857.png";
    let phase_3857_name = "wrapped_phase_map_3857.png";
    let coh_3857_name = "coherence_map_3857.png";
    let qc_name = "burst_ifg_qc.json";

    let mut artifact_names = vec![
        wrapped_name,
        coh_name,
        amp_name,
        phase_png_name,
        coh_png_name,
    ];
    write_float32_geotiff(
        &sdir.join(wrapped_name),
        out_w,
        out_h,
        &wrapped_phase,
        Some(&gcps),
    )?;
    write_float32_geotiff(&sdir.join(coh_name), out_w, out_h, &coherence, Some(&gcps))?;
    write_float32_geotiff(
        &sdir.join(amp_name),
        out_w,
        out_h,
        &amplitude_db,
        Some(&gcps),
    )?;
    write_wrapped_phase_preview_with_legend(
        &sdir.join(phase_png_name),
        out_w,
        out_h,
        &wrapped_phase,
        wavelength_m,
        req.include_preview_legend,
    )?;
    write_coherence_preview_with_legend(
        &sdir.join(coh_png_name),
        out_w,
        out_h,
        &coherence,
        req.include_preview_legend,
    )?;

    let filtered_phase_preview_png = if let Some(ref fphase) = filtered_phase {
        write_wrapped_phase_preview_with_legend(
            &sdir.join(filt_png_name),
            out_w,
            out_h,
            fphase,
            wavelength_m,
            req.include_preview_legend,
        )?;
        artifact_names.push(filt_png_name);
        Some(req.output_dir.join(filt_png_name))
    } else {
        None
    };

    let (unwrapped_phase_preview_png, los_displacement_preview_png, los_clip_mm) =
        if let Some(ref up) = unwrap_prod {
            write_float32_geotiff(
                &sdir.join(unw_tif_name),
                out_w,
                out_h,
                &up.unwrapped_phase,
                Some(&gcps),
            )?;
            write_float32_geotiff(
                &sdir.join(los_tif_name),
                out_w,
                out_h,
                &up.los_displacement_mm,
                Some(&gcps),
            )?;
            let cc_f32: Vec<f32> = up
                .conn_comp
                .iter()
                .map(|&v| if v == 0 { f32::NAN } else { v as f32 })
                .collect();
            write_float32_geotiff(
                &sdir.join(conncomp_tif_name),
                out_w,
                out_h,
                &cc_f32,
                Some(&gcps),
            )?;
            let clip_mm = up.los_robust_clip_abs_mm;
            let clip_rad =
                (clip_mm * (4.0 * std::f64::consts::PI) / (1000.0 * wavelength_m)).max(1.0);
            write_unwrapped_phase_preview_with_legend(
                &sdir.join(unw_png_name),
                out_w,
                out_h,
                &up.unwrapped_phase,
                clip_rad,
                req.include_preview_legend,
            )?;
            write_los_displacement_preview_with_legend(
                &sdir.join(los_png_name),
                out_w,
                out_h,
                &up.los_displacement_mm,
                clip_mm,
                req.include_preview_legend,
            )?;
            artifact_names.extend([
                unw_tif_name,
                los_tif_name,
                conncomp_tif_name,
                unw_png_name,
                los_png_name,
            ]);
            (
                Some(req.output_dir.join(unw_png_name)),
                Some(req.output_dir.join(los_png_name)),
                clip_mm,
            )
        } else {
            (None, None, 20.0)
        };

    let (
        los_displacement_map_3857_png,
        wrapped_phase_map_3857_png,
        coherence_map_3857_png,
        los_displacement_wgs84_tif,
        unwrapped_phase_wgs84_tif,
        wrapped_phase_wgs84_tif,
        coherence_wgs84_tif,
    ) = if let Some(ref gp) = geo_prod {
        write_geocoded_geotiffs(sdir, gp)?;
        write_mercator_overlay_pngs(sdir, gp, los_clip_mm)?;
        artifact_names.extend([
            los_wgs84_name,
            unw_wgs84_name,
            wrap_wgs84_name,
            coh_wgs84_name,
            los_3857_name,
            phase_3857_name,
            coh_3857_name,
        ]);
        (
            Some(req.output_dir.join(los_3857_name)),
            Some(req.output_dir.join(phase_3857_name)),
            Some(req.output_dir.join(coh_3857_name)),
            Some(req.output_dir.join(los_wgs84_name)),
            Some(req.output_dir.join(unw_wgs84_name)),
            Some(req.output_dir.join(wrap_wgs84_name)),
            Some(req.output_dir.join(coh_wgs84_name)),
        )
    } else {
        (None, None, None, None, None, None, None)
    };

    stage_ms.insert(
        "write_outputs".to_string(),
        t_write.elapsed().as_millis() as u64,
    );

    let mut artifacts = Vec::with_capacity(artifact_names.len());
    for rel in artifact_names {
        artifacts.push(atomic_io::compute_file_artifact(&sdir.join(rel), rel)?);
    }

    let first_m = &validated_pairs[0].1.master_meta;
    let first_s = &validated_pairs[0].1.secondary_meta;
    let qc_report = BurstIfgQcReport {
        schema_version: 2,
        master_burst_id: format!("{} ({} bursts)", first_m.burst_id, k_count),
        secondary_burst_id: format!("{} ({} bursts)", first_s.burst_id, k_count),
        platform: first_m.platform.as_str().to_string(),
        subswath: first_m.subswath.as_str().to_string(),
        polarization: first_m.polarization.as_str().to_string(),
        pass_direction: first_m.pass_direction.as_str().to_string(),
        master_date: first_m.acquisition_date_compact(),
        secondary_date: first_s.acquisition_date_compact(),
        radar_wavelength_m: wavelength_m,
        multilook: [ml_rg, ml_az],
        coherence_window: [coh_win_rg, coh_win_az],
        output_shape: [out_h, out_w],
        footprint_wgs84_bbox: footprint_bbox,
        temporal_baseline_days: baselines.temporal_baseline_days,
        perp_baseline_m: baselines.perp_baseline_m,
        parallel_baseline_m: baselines.parallel_baseline_m,
        master_orbit_source: first_m.orbit_source.clone(),
        secondary_orbit_source: first_s.orbit_source.clone(),
        dem_source,
        dem_coverage_ratio: if dem.is_some() && dem_checked > 0 {
            dem_used as f64 / dem_checked as f64
        } else {
            0.0
        },
        mean_range_offset_px: if off_count > 0 {
            rg_off_sum / off_count as f64
        } else {
            0.0
        },
        mean_azimuth_offset_px: if off_count > 0 {
            az_off_sum / off_count as f64
        } else {
            0.0
        },
        coreg_lut_max_residual_px: max_lut_res,
        warnings,
        valid_pixel_ratio,
        mean_coherence,
        median_coherence,
        p90_coherence,
        goldstein_enabled: req.goldstein.enabled,
        goldstein_mean_alpha,
        unwrap_qc,
        geocode_qc,
        esd_qc: Some(EsdQcReport {
            burst_count: k_count,
            esd_applied,
            esd_azimuth_offset_px: esd_total_px,
            esd_coherence: esd_coh,
            esd_overlap_pixels: esd_pixels,
            esd_iterations: esd_iters,
            warnings: esd_warnings,
        }),
        subswath_merge_qc: None,
        elapsed_ms_by_stage: stage_ms,
        total_elapsed_ms: t_total.elapsed().as_millis() as u64,
        artifacts,
    };

    let qc_bytes = serde_json::to_vec_pretty(&qc_report)
        .map_err(|e| BurstL2Error::InvalidRequest(e.to_string()))?;
    atomic_io::write_synced_file(&sdir.join(qc_name), &qc_bytes)?;
    staging.commit_to(&req.output_dir, req.overwrite)?;
    emit("done", 1.0, "Multi-burst stitched D-InSAR complete");

    Ok(BurstIfgResult {
        output_dir: req.output_dir.clone(),
        qc_report,
        wrapped_phase_tif: req.output_dir.join(wrapped_name),
        coherence_tif: req.output_dir.join(coh_name),
        amplitude_db_tif: req.output_dir.join(amp_name),
        wrapped_phase_preview_png: req.output_dir.join(phase_png_name),
        coherence_preview_png: req.output_dir.join(coh_png_name),
        filtered_phase_preview_png,
        unwrapped_phase_preview_png,
        los_displacement_preview_png,
        los_displacement_map_3857_png,
        wrapped_phase_map_3857_png,
        coherence_map_3857_png,
        los_displacement_wgs84_tif,
        unwrapped_phase_wgs84_tif,
        wrapped_phase_wgs84_tif,
        coherence_wgs84_tif,
        qc_json_path: req.output_dir.join(qc_name),
        rslc_tif: None,
        rslc_meta_json: None,
    })
}

fn single_req_from_pair(req: &MultiBurstIfgRequest, pair: &BurstPairPaths) -> BurstIfgRequest {
    let mut r = BurstIfgRequest::new(
        pair.master_tiff.clone(),
        pair.master_xml.clone(),
        pair.secondary_tiff.clone(),
        pair.secondary_xml.clone(),
        req.output_dir.clone(),
    );
    r.master_eof = req.master_eof.clone();
    r.secondary_eof = req.secondary_eof.clone();
    r.dem_path = req.dem_path.clone();
    r.rslc_output_dir = req.rslc_output_dir.clone();
    r.master_burst_selector = pair.master_burst_selector.clone();
    r.secondary_burst_selector = pair.secondary_burst_selector.clone();
    r.multilook_range = req.multilook_range;
    r.multilook_azimuth = req.multilook_azimuth;
    r.coherence_window_range = req.coherence_window_range;
    r.coherence_window_azimuth = req.coherence_window_azimuth;
    r.geometry_mode = req.geometry_mode;
    r.sinc_window = req.sinc_window;
    r.allow_zero_temporal_baseline = req.allow_zero_temporal_baseline;
    r.overwrite = req.overwrite;
    r.write_rslc = false;
    r.include_preview_legend = req.include_preview_legend;
    r.goldstein = req.goldstein;
    r.unwrap = req.unwrap;
    r.geocode = req.geocode;
    r.run_unwrap = req.run_unwrap;
    r
}

fn build_stitched_meta(
    pairs: &[(&BurstPairPaths, atomic_io::ValidatedInputs)],
    row_offsets: &[usize],
    stitched: &StitchedFullResIfg,
) -> Result<BurstPhysicsMeta, BurstL2Error> {
    let base = &pairs[0].1.master_meta;
    let last = &pairs[pairs.len() - 1].1.master_meta;
    let n_az_samples = 9usize;
    let n_rg_samples = 11usize;
    let mut pts = Vec::with_capacity(n_az_samples * n_rg_samples);
    let max_l = stitched.lines.saturating_sub(1) as f64;
    let max_s = stitched.samples.saturating_sub(1) as f64;
    for il in 0..n_az_samples {
        let gl = max_l * (il as f64 / (n_az_samples - 1) as f64);
        let gr = gl.round() as usize;
        // Pick the covering burst whose center is closest to `gr`.
        let mut best_k = 0usize;
        let mut best_dist = usize::MAX;
        for (k, (_, v)) in pairs.iter().enumerate() {
            let off = row_offsets[k];
            let len = v.master_meta.lines_per_burst;
            if gr >= off && gr < off + len {
                let mid = off + len / 2;
                let dist = gr.abs_diff(mid);
                if dist < best_dist {
                    best_dist = dist;
                    best_k = k;
                }
            }
        }
        let m = &pairs[best_k].1.master_meta;
        let local_l = gl - (row_offsets[best_k] as f64);
        let az_time = base
            .burst_start_time
            .add_seconds(gl * base.azimuth_time_interval)?;
        for is in 0..n_rg_samples {
            let s = max_s * (is as f64 / (n_rg_samples - 1) as f64);
            let (lat_deg, lon_deg, height_m, incidence_angle_deg) =
                m.geogrid.interpolate(local_l, s);
            pts.push(GeoGridPoint {
                product_line: gl,
                local_line: gl,
                pixel: s,
                azimuth_time: az_time,
                slant_range_time: base.slant_range_time_at_sample(s),
                lat_deg,
                lon_deg,
                height_m,
                incidence_angle_deg,
            });
        }
    }
    let geogrid = GeoGridTable::from_points(pts)?;
    let mut stitched_meta = base.clone();
    stitched_meta.burst_id = format!("{}..{}", base.burst_id, last.burst_id);
    stitched_meta.lines_per_burst = stitched.lines;
    stitched_meta.samples_per_burst = stitched.samples;
    stitched_meta.first_valid_sample = stitched.first_valid_sample.clone();
    stitched_meta.last_valid_sample = stitched.last_valid_sample.clone();
    stitched_meta.geogrid = geogrid;
    Ok(stitched_meta)
}

fn percentile(sorted: &[f32], q: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * q.clamp(0.0, 1.0)).round() as usize;
    sorted[idx.min(sorted.len() - 1)] as f64
}

/// In-memory solved & geocoded output for a single subswath (single- or multi-burst),
/// used by `subswath_merge::run_multi_subswath_dinsar` to drop full-res SLC arrays
/// between subswaths and reuse a single loaded `DemSubgrid`.
pub(crate) struct SubswathGeocodedOutput {
    pub master_meta: BurstPhysicsMeta,
    pub secondary_meta: BurstPhysicsMeta,
    pub master_orbit: OrbitInterpolator,
    pub secondary_orbit: OrbitInterpolator,
    pub cropped: CroppedGeocodedProduct,
    pub unwrap_qc: Option<UnwrapQcReport>,
    pub esd_qc: Option<EsdQcReport>,
    pub dem_source: String,
    pub dem_used_pixels: u64,
    pub dem_checked_pixels: u64,
    pub mean_range_offset_px: f64,
    pub mean_azimuth_offset_px: f64,
    pub offset_count: u64,
    pub coreg_lut_max_residual_px: f64,
    pub goldstein_mean_alpha: f64,
    pub coherence_window: [usize; 2],
    pub valid_radar_pixels: usize,
    pub reference_wrapped_phase_rad: f64,
    pub warnings: Vec<String>,
}

/// Runs one subswath (1 burst or K consecutive bursts with ESD) completely in memory
/// and projects it onto `req.geocode.target_grid` using the caller's shared DEM.
pub(crate) fn compute_subswath_geocoded(
    req: &MultiBurstIfgRequest,
    shared_dem: Option<&GeoTiffDem>,
    shared_subgrid: Option<&DemSubgrid>,
    progress: Option<&dyn Fn(StageProgress)>,
) -> Result<SubswathGeocodedOutput, BurstL2Error> {
    let emit = |stage: &str, fraction: f64, message: &str| {
        if let Some(cb) = progress {
            cb(StageProgress {
                stage: stage.to_string(),
                fraction,
                message: message.to_string(),
            });
        }
    };
    if req.pairs.is_empty() {
        return Err(BurstL2Error::InvalidRequest(
            "subswath request must contain at least 1 burst pair".to_string(),
        ));
    }

    // Validate burst inputs WITHOUT re-opening the external DEM file.
    let mut no_dem_req = req.clone();
    no_dem_req.dem_path = None;
    let mut validated_pairs = Vec::with_capacity(req.pairs.len());
    for pair in &req.pairs {
        let single = single_req_from_pair(&no_dem_req, pair);
        validated_pairs.push((pair, atomic_io::validate_inputs(&single)?));
    }
    validated_pairs.sort_by_key(|(_, v)| v.master_meta.burst_start_time);

    let dem_source = if shared_dem.is_some() {
        "external_geotiff".to_string()
    } else {
        "none".to_string()
    };
    let mut warnings: Vec<String> = Vec::new();
    for (_, v) in &validated_pairs {
        for w in &v.plan.warnings {
            if w != "NO_EXTERNAL_DEM_TOPO_PHASE_UNREMOVED" && !warnings.contains(w) {
                warnings.push(w.clone());
            }
        }
    }
    if shared_dem.is_none()
        && !warnings
            .iter()
            .any(|w| w == "NO_EXTERNAL_DEM_TOPO_PHASE_UNREMOVED")
    {
        warnings.push("NO_EXTERNAL_DEM_TOPO_PHASE_UNREMOVED".to_string());
    }

    let k_count = validated_pairs.len();
    let ml_rg = req.multilook_range;
    let ml_az = req.multilook_azimuth;
    let coh_win_rg = validated_pairs[0].1.coh_win_rg;
    let coh_win_az = validated_pairs[0].1.coh_win_az;

    // Fast path for single-burst subswath.
    if k_count == 1 {
        let (pair, v) = validated_pairs.pop().ok_or_else(|| {
            BurstL2Error::InvalidRequest("missing single burst in subswath".to_string())
        })?;
        let m_meta = v.master_meta;
        let s_meta = v.secondary_meta;
        let m_orbit = m_meta.build_orbit_interpolator()?;
        let s_orbit = s_meta.build_orbit_interpolator()?;
        let (_, [gg_hmin, gg_hmax]) = m_meta
            .geogrid
            .burst_bounds(m_meta.lines_per_burst, m_meta.samples_per_burst);
        let (h_min, h_max) = if let Some(d) = shared_dem {
            let mut lo = gg_hmin;
            let mut hi = gg_hmax;
            let l_max = m_meta.lines_per_burst.saturating_sub(1) as f64;
            let s_max = m_meta.samples_per_burst.saturating_sub(1) as f64;
            for il in 0..=24 {
                let l = l_max * (il as f64 / 24.0);
                for is in 0..=24 {
                    let s = s_max * (is as f64 / 24.0);
                    let (lat, lon, _, _) = m_meta.geogrid.interpolate(l, s);
                    if let Some(h) = d.sample_bilinear(lat, lon)? {
                        lo = lo.min(h);
                        hi = hi.max(h);
                    }
                }
            }
            (lo, hi)
        } else {
            (gg_hmin, gg_hmax)
        };
        emit("geometry_lut", 0.1, "Building Range-Doppler LUT");
        let lut = TwoStageGeometryLut::build(&m_meta, &m_orbit, &s_meta, &s_orbit, h_min, h_max)?;
        emit("read_slc", 0.25, "Reading CInt16 SLC burst");
        let master_slc = read_cint16_burst_tiff(
            &pair.master_tiff,
            m_meta.lines_per_burst,
            m_meta.samples_per_burst,
        )?;
        let secondary_slc = read_cint16_burst_tiff(
            &pair.secondary_tiff,
            s_meta.lines_per_burst,
            s_meta.samples_per_burst,
        )?;
        emit("interferogram", 0.45, "Computing burst interferogram");
        let ifg = compute_interferogram(
            &master_slc,
            &secondary_slc,
            &m_meta,
            &m_orbit,
            &s_meta,
            &s_orbit,
            &lut,
            shared_dem,
            IfgKernelConfig {
                multilook_range: ml_rg,
                multilook_azimuth: ml_az,
                coherence_window_range: coh_win_rg,
                coherence_window_azimuth: coh_win_az,
                geometry_mode: req.geometry_mode,
                sinc_window: req.sinc_window,
                capture_rslc: false,
                azimuth_offset_correction_px: 0.0,
            },
        )?;
        drop(master_slc);
        drop(secondary_slc);
        if shared_dem.is_some() {
            if ifg.dem_coverage_ratio < 0.01 {
                return Err(BurstL2Error::DemNoOverlap {
                    coverage_ratio: ifg.dem_coverage_ratio,
                });
            }
            if ifg.dem_coverage_ratio < 0.99
                && !warnings.iter().any(|w| w == "PARTIAL_DEM_COVERAGE")
            {
                warnings.push("PARTIAL_DEM_COVERAGE".to_string());
            }
        }
        let wavelength_m = m_meta.wavelength_m();
        let valid_mask: Vec<bool> = ifg.wrapped_phase.iter().map(|z| z.is_finite()).collect();
        let (filtered_phase, goldstein_mean_alpha) = if req.goldstein.enabled {
            emit("goldstein", 0.62, "Applying Goldstein filter");
            let g = apply_goldstein_filter(
                ifg.width,
                ifg.height,
                &ifg.multilook_complex,
                &ifg.coherence,
                &valid_mask,
                &req.goldstein,
            )?;
            (Some(g.filtered_phase), g.mean_alpha)
        } else {
            (None, 0.0)
        };
        let phase_for_unwrap = filtered_phase.as_deref().unwrap_or(&ifg.wrapped_phase);
        emit("unwrap", 0.74, "Unwrapping phase");
        let (up, unwrapper_name, warn_opt) = unwrap_phase_2d(
            ifg.width,
            ifg.height,
            phase_for_unwrap,
            &ifg.coherence,
            wavelength_m,
            &req.unwrap,
        )?;
        let eff_method = if warn_opt.is_some() {
            UnwrapMethod::QualityGuided
        } else {
            req.unwrap.method
        };
        if let Some(w) = warn_opt {
            warnings.push(w);
        }
        let ref_src_l = (up.reference_pixel[0] as f64 + 0.5) * (ml_az as f64) - 0.5;
        let ref_src_s = (up.reference_pixel[1] as f64 + 0.5) * (ml_rg as f64) - 0.5;
        let (ref_lat, ref_lon, _, _) = m_meta.geogrid.interpolate(ref_src_l, ref_src_s);
        let unwrap_qc = UnwrapQcReport {
            unwrapper: unwrapper_name.to_string(),
            unwrap_method: eff_method,
            unwrapped_valid_ratio: up.unwrapped_valid_ratio,
            residue_count: up.residue_count,
            residue_density: up.residue_density,
            connected_components: up.connected_components,
            main_component_ratio: up.main_component_ratio,
            re_wrapped_rmse_rad: up.re_wrapped_rmse_rad,
            reference_pixel: up.reference_pixel,
            reference_latlon: [ref_lat, ref_lon],
            reference_wrapped_phase_rad: up.reference_wrapped_phase_rad,
            los_min_mm: up.los_min_mm,
            los_max_mm: up.los_max_mm,
            los_mean_mm: up.los_mean_mm,
            los_p98_abs_mm: up.los_p98_abs_mm,
            los_robust_clip_abs_mm: up.los_robust_clip_abs_mm,
        };
        let valid_radar_pixels = valid_mask.iter().filter(|&&b| b).count();
        let ref_wrap = up.reference_wrapped_phase_rad;
        let target_grid = req.geocode.target_grid.ok_or_else(|| {
            BurstL2Error::InvalidRequest("multi-subswath geocode requires target_grid".to_string())
        })?;
        emit("geocode", 0.88, "Geocoding onto union TargetGrid");
        let cropped = geocode_to_wgs84_cropped_congruent(
            &m_meta,
            &m_orbit,
            shared_dem,
            shared_subgrid,
            &RadarLayers {
                width: ifg.width,
                height: ifg.height,
                multilook_range: ml_rg,
                multilook_azimuth: ml_az,
                los_displacement_mm: &[],
                unwrapped_phase: &up.unwrapped_phase,
                wrapped_phase: phase_for_unwrap,
                coherence: &ifg.coherence,
            },
            Some(&up.conn_comp),
            &target_grid,
            true,
            Some(ref_wrap),
        )?;
        let (dem_used_pixels, dem_checked_pixels) = if shared_dem.is_some() {
            (ifg.dem_used_pixels, ifg.dem_checked_pixels)
        } else {
            (0, 0)
        };
        return Ok(SubswathGeocodedOutput {
            master_meta: m_meta,
            secondary_meta: s_meta,
            master_orbit: m_orbit,
            secondary_orbit: s_orbit,
            cropped,
            unwrap_qc: Some(unwrap_qc),
            esd_qc: None,
            dem_source,
            dem_used_pixels,
            dem_checked_pixels,
            mean_range_offset_px: ifg.mean_range_offset_px,
            mean_azimuth_offset_px: ifg.mean_azimuth_offset_px,
            offset_count: valid_radar_pixels as u64,
            coreg_lut_max_residual_px: ifg.coreg_lut_max_residual_px,
            goldstein_mean_alpha,
            coherence_window: [coh_win_rg, coh_win_az],
            valid_radar_pixels,
            reference_wrapped_phase_rad: ref_wrap,
            warnings,
        });
    }

    // Multi-burst path (K >= 2) with ESD refinement and midline burst stitching.
    let ordered_m_refs: Vec<&BurstPhysicsMeta> = validated_pairs
        .iter()
        .map(|(_, v)| &v.master_meta)
        .collect();
    let (row_offsets, _total_lines) = compute_global_row_offsets(&ordered_m_refs)?;
    let mut overlaps = Vec::with_capacity(k_count - 1);
    for k in 0..(k_count - 1) {
        let ovl = detect_burst_overlap(
            &validated_pairs[k].1.master_meta,
            &validated_pairs[k + 1].1.master_meta,
        )?;
        let _ = detect_burst_overlap(
            &validated_pairs[k].1.secondary_meta,
            &validated_pairs[k + 1].1.secondary_meta,
        )?;
        overlaps.push(ovl);
    }
    let samples = validated_pairs[0].1.master_meta.samples_per_burst;
    let mut m_orbits = Vec::with_capacity(k_count);
    let mut s_orbits = Vec::with_capacity(k_count);
    let mut m_ramps = Vec::with_capacity(k_count);
    let mut luts = Vec::with_capacity(k_count);
    let mut master_slcs = Vec::with_capacity(k_count);
    let mut secondary_slcs = Vec::with_capacity(k_count);

    emit("geometry_lut", 0.1, "Building multi-burst geometry LUTs");
    for (pair, v) in &validated_pairs {
        let mo = v.master_meta.build_orbit_interpolator()?;
        let so = v.secondary_meta.build_orbit_interpolator()?;
        let (_, [gg_hmin, gg_hmax]) = v.master_meta.geogrid.burst_bounds(
            v.master_meta.lines_per_burst,
            v.master_meta.samples_per_burst,
        );
        let (h_min, h_max) = if let Some(d) = shared_dem {
            let mut lo = gg_hmin;
            let mut hi = gg_hmax;
            let l_max = v.master_meta.lines_per_burst.saturating_sub(1) as f64;
            let s_max = v.master_meta.samples_per_burst.saturating_sub(1) as f64;
            for il in 0..=24 {
                let l = l_max * (il as f64 / 24.0);
                for is in 0..=24 {
                    let s = s_max * (is as f64 / 24.0);
                    let (lat, lon, _, _) = v.master_meta.geogrid.interpolate(l, s);
                    if let Some(h) = d.sample_bilinear(lat, lon)? {
                        lo = lo.min(h);
                        hi = hi.max(h);
                    }
                }
            }
            (lo, hi)
        } else {
            (gg_hmin, gg_hmax)
        };
        let lut =
            TwoStageGeometryLut::build(&v.master_meta, &mo, &v.secondary_meta, &so, h_min, h_max)?;
        let mr = TopsRampParams::from_meta(&v.master_meta, &mo)?;
        m_orbits.push(mo);
        s_orbits.push(so);
        m_ramps.push(mr);
        luts.push(lut);
        master_slcs.push(read_cint16_burst_tiff(
            &pair.master_tiff,
            v.master_meta.lines_per_burst,
            v.master_meta.samples_per_burst,
        )?);
        secondary_slcs.push(read_cint16_burst_tiff(
            &pair.secondary_tiff,
            v.secondary_meta.lines_per_burst,
            v.secondary_meta.samples_per_burst,
        )?);
    }

    let mut esd_total_px = 0.0f64;
    let mut esd_applied = false;
    let mut esd_coh = 0.0f64;
    let mut esd_pixels = 0usize;
    let mut esd_iters = 0usize;
    let mut esd_warnings = Vec::new();
    if req.esd.enabled {
        emit("esd", 0.30, "Estimating multi-burst ESD shift");
        for iter in 0..req.esd.max_iters {
            let mut z_sum = Complex64::new(0.0, 0.0);
            let mut w_mag_sum = 0.0f64;
            let mut w_df_sum = 0.0f64;
            let mut n_px = 0usize;
            for (k, ovl) in overlaps.iter().enumerate() {
                let n_ovl = ovl.k_line_end.saturating_sub(ovl.k_line_start);
                if n_ovl == 0 {
                    continue;
                }
                let ok = compute_full_res_burst_ifg(
                    &master_slcs[k],
                    &secondary_slcs[k],
                    &validated_pairs[k].1.master_meta,
                    &m_orbits[k],
                    &validated_pairs[k].1.secondary_meta,
                    &s_orbits[k],
                    &luts[k],
                    shared_dem,
                    req.geometry_mode,
                    req.sinc_window,
                    esd_total_px,
                    Some((ovl.k_line_start, ovl.k_line_end)),
                )?;
                let next_lines = validated_pairs[k + 1].1.master_meta.lines_per_burst;
                let n_ovl_next = n_ovl.saturating_add(1).min(next_lines);
                let on = compute_full_res_burst_ifg(
                    &master_slcs[k + 1],
                    &secondary_slcs[k + 1],
                    &validated_pairs[k + 1].1.master_meta,
                    &m_orbits[k + 1],
                    &validated_pairs[k + 1].1.secondary_meta,
                    &s_orbits[k + 1],
                    &luts[k + 1],
                    shared_dem,
                    req.geometry_mode,
                    req.sinc_window,
                    esd_total_px,
                    Some((0, n_ovl_next)),
                )?;
                accumulate_overlap_esd(
                    ovl,
                    &m_ramps[k],
                    &m_ramps[k + 1],
                    &ok,
                    &on,
                    req.esd.min_coherence,
                    &mut z_sum,
                    &mut w_mag_sum,
                    &mut w_df_sum,
                    &mut n_px,
                );
            }
            let dt_az = validated_pairs[0].1.master_meta.azimuth_time_interval;
            let Some(est) = finalize_esd_estimate(z_sum, w_mag_sum, w_df_sum, n_px, dt_az) else {
                esd_warnings.push("ESD_LOW_CONFIDENCE_SKIPPED".to_string());
                break;
            };
            esd_coh = est.weighted_coherence;
            esd_pixels = est.valid_pixels;
            if est.valid_pixels < req.esd.min_pixels
                || est.weighted_coherence < req.esd.min_weighted_coh
            {
                esd_warnings.push("ESD_LOW_CONFIDENCE_SKIPPED".to_string());
                break;
            }
            let step = est
                .delta_l_px
                .clamp(-req.esd.max_iter_shift_px, req.esd.max_iter_shift_px);
            let next_total = (esd_total_px + step)
                .clamp(-req.esd.max_total_shift_px, req.esd.max_total_shift_px);
            let applied_step = next_total - esd_total_px;
            esd_total_px = next_total;
            esd_applied = true;
            esd_iters = iter + 1;
            if applied_step.abs() < ESD_CONVERGENCE_PX {
                break;
            }
        }
        for w in &esd_warnings {
            if !warnings.contains(w) {
                warnings.push(w.clone());
            }
        }
    }

    emit("interferogram", 0.45, "Stitching full-resolution bursts");
    let mut full_ifgs: Vec<BurstFullResIfg> = Vec::with_capacity(k_count);
    for k in 0..k_count {
        full_ifgs.push(compute_full_res_burst_ifg(
            &master_slcs[k],
            &secondary_slcs[k],
            &validated_pairs[k].1.master_meta,
            &m_orbits[k],
            &validated_pairs[k].1.secondary_meta,
            &s_orbits[k],
            &luts[k],
            shared_dem,
            req.geometry_mode,
            req.sinc_window,
            esd_total_px,
            None,
        )?);
    }
    drop(master_slcs);
    drop(secondary_slcs);

    let burst_lines: Vec<usize> = full_ifgs.iter().map(|b| b.lines).collect();
    let burst_ifg_refs: Vec<&[Complex32]> =
        full_ifgs.iter().map(|b| b.ifg_complex.as_slice()).collect();
    let burst_mp_refs: Vec<&[f32]> = full_ifgs
        .iter()
        .map(|b| b.master_power.as_slice())
        .collect();
    let burst_sp_refs: Vec<&[f32]> = full_ifgs
        .iter()
        .map(|b| b.secondary_power.as_slice())
        .collect();
    let stitched = stitch_midline_seam(
        samples,
        &row_offsets,
        &burst_lines,
        &burst_ifg_refs,
        &burst_mp_refs,
        &burst_sp_refs,
    )?;

    let mut rg_off_sum = 0.0f64;
    let mut az_off_sum = 0.0f64;
    let mut off_count = 0u64;
    let mut dem_used = 0u64;
    let mut dem_checked = 0u64;
    let mut max_lut_res = 0.0f64;
    for b in &full_ifgs {
        rg_off_sum += b.rg_off_sum;
        az_off_sum += b.az_off_sum;
        off_count += b.off_count;
        dem_used += b.dem_used;
        dem_checked += b.dem_checked;
        max_lut_res = max_lut_res.max(b.coreg_lut_max_residual_px);
    }
    drop(full_ifgs);

    let dem_coverage_ratio = if shared_dem.is_some() && dem_checked > 0 {
        dem_used as f64 / dem_checked as f64
    } else {
        0.0
    };
    if shared_dem.is_some() {
        if dem_coverage_ratio < 0.01 {
            return Err(BurstL2Error::DemNoOverlap {
                coverage_ratio: dem_coverage_ratio,
            });
        }
        if dem_coverage_ratio < 0.99 && !warnings.iter().any(|w| w == "PARTIAL_DEM_COVERAGE") {
            warnings.push("PARTIAL_DEM_COVERAGE".to_string());
        }
    }

    let out_h = stitched.lines / ml_az;
    let out_w = stitched.samples / ml_rg;
    let block_total = ml_az * ml_rg;
    let total_out = out_h * out_w;
    let same_coh_win = coh_win_az == ml_az && coh_win_rg == ml_rg;
    let mut multilook_complex = vec![Complex32::new(0.0, 0.0); total_out];
    let mut wrapped_phase = vec![f32::NAN; total_out];
    let mut coherence = vec![f32::NAN; total_out];

    multilook_complex
        .par_chunks_mut(out_w)
        .zip(wrapped_phase.par_chunks_mut(out_w))
        .zip(coherence.par_chunks_mut(out_w))
        .enumerate()
        .for_each(|(ol, ((ml_row, ph_row), coh_row))| {
            let l0 = ol * ml_az;
            let lc = (l0 + ml_az / 2) as isize;
            let half_az = (coh_win_az / 2) as isize;
            let half_rg = (coh_win_rg / 2) as isize;
            for os in 0..out_w {
                let s0 = os * ml_rg;
                let mut sum_ifg = Complex64::new(0.0, 0.0);
                let mut sum_m2 = 0.0f64;
                let mut sum_s2 = 0.0f64;
                let mut valid_n = 0usize;
                for dl in 0..ml_az {
                    let row = (l0 + dl) * stitched.samples;
                    for ds in 0..ml_rg {
                        let idx = row + s0 + ds;
                        let z = stitched.ifg_complex[idx];
                        if z.re.is_finite() && z.im.is_finite() {
                            sum_ifg += Complex64::new(z.re as f64, z.im as f64);
                            sum_m2 += stitched.master_power[idx] as f64;
                            sum_s2 += stitched.secondary_power[idx] as f64;
                            valid_n += 1;
                        }
                    }
                }
                if valid_n * 2 >= block_total && sum_m2 > 0.0 && sum_s2 > 0.0 {
                    let denom = (sum_m2 * sum_s2).sqrt();
                    let norm = sum_ifg / denom;
                    ml_row[os] = Complex32::new(norm.re as f32, norm.im as f32);
                    ph_row[os] = sum_ifg.im.atan2(sum_ifg.re) as f32;
                    if same_coh_win {
                        coh_row[os] = (sum_ifg.norm() / denom).clamp(0.0, 1.0) as f32;
                    } else {
                        let sc = (s0 + ml_rg / 2) as isize;
                        let mut c_ifg = Complex64::new(0.0, 0.0);
                        let mut c_m2 = 0.0f64;
                        let mut c_s2 = 0.0f64;
                        let mut c_valid = 0usize;
                        let mut c_total = 0usize;
                        for rr in (lc - half_az)..(lc - half_az + coh_win_az as isize) {
                            if rr < 0 || (rr as usize) >= stitched.lines {
                                continue;
                            }
                            let row = (rr as usize) * stitched.samples;
                            for cc in (sc - half_rg)..(sc - half_rg + coh_win_rg as isize) {
                                if cc < 0 || (cc as usize) >= stitched.samples {
                                    continue;
                                }
                                c_total += 1;
                                let idx = row + (cc as usize);
                                let z = stitched.ifg_complex[idx];
                                if z.re.is_finite() && z.im.is_finite() {
                                    c_ifg += Complex64::new(z.re as f64, z.im as f64);
                                    c_m2 += stitched.master_power[idx] as f64;
                                    c_s2 += stitched.secondary_power[idx] as f64;
                                    c_valid += 1;
                                }
                            }
                        }
                        if c_total > 0 && c_valid * 2 >= c_total && c_m2 > 0.0 && c_s2 > 0.0 {
                            coh_row[os] =
                                (c_ifg.norm() / (c_m2 * c_s2).sqrt()).clamp(0.0, 1.0) as f32;
                        }
                    }
                }
            }
        });

    let stitched_meta = build_stitched_meta(&validated_pairs, &row_offsets, &stitched)?;
    let stitched_orbit = stitched_meta.build_orbit_interpolator()?;
    let center_k = k_count / 2;
    let sec_meta = validated_pairs[center_k].1.secondary_meta.clone();
    let sec_orbit = s_orbits.swap_remove(center_k);
    drop(stitched);

    let wavelength_m = stitched_meta.wavelength_m();
    let valid_mask: Vec<bool> = wrapped_phase.iter().map(|v| v.is_finite()).collect();
    let (filtered_phase, goldstein_mean_alpha) = if req.goldstein.enabled {
        emit("goldstein", 0.62, "Applying Goldstein filter");
        let g = apply_goldstein_filter(
            out_w,
            out_h,
            &multilook_complex,
            &coherence,
            &valid_mask,
            &req.goldstein,
        )?;
        (Some(g.filtered_phase), g.mean_alpha)
    } else {
        (None, 0.0)
    };
    drop(multilook_complex);
    let phase_for_unwrap = filtered_phase.as_deref().unwrap_or(&wrapped_phase);
    emit("unwrap", 0.74, "Unwrapping stitched phase");
    let (up, unwrapper_name, warn_opt) = unwrap_phase_2d(
        out_w,
        out_h,
        phase_for_unwrap,
        &coherence,
        wavelength_m,
        &req.unwrap,
    )?;
    let eff_method = if warn_opt.is_some() {
        UnwrapMethod::QualityGuided
    } else {
        req.unwrap.method
    };
    if let Some(w) = warn_opt {
        warnings.push(w);
    }
    let ref_src_l = (up.reference_pixel[0] as f64 + 0.5) * (ml_az as f64) - 0.5;
    let ref_src_s = (up.reference_pixel[1] as f64 + 0.5) * (ml_rg as f64) - 0.5;
    let (ref_lat, ref_lon, _, _) = stitched_meta.geogrid.interpolate(ref_src_l, ref_src_s);
    let unwrap_qc = UnwrapQcReport {
        unwrapper: unwrapper_name.to_string(),
        unwrap_method: eff_method,
        unwrapped_valid_ratio: up.unwrapped_valid_ratio,
        residue_count: up.residue_count,
        residue_density: up.residue_density,
        connected_components: up.connected_components,
        main_component_ratio: up.main_component_ratio,
        re_wrapped_rmse_rad: up.re_wrapped_rmse_rad,
        reference_pixel: up.reference_pixel,
        reference_latlon: [ref_lat, ref_lon],
        reference_wrapped_phase_rad: up.reference_wrapped_phase_rad,
        los_min_mm: up.los_min_mm,
        los_max_mm: up.los_max_mm,
        los_mean_mm: up.los_mean_mm,
        los_p98_abs_mm: up.los_p98_abs_mm,
        los_robust_clip_abs_mm: up.los_robust_clip_abs_mm,
    };
    let valid_radar_pixels = valid_mask.iter().filter(|&&b| b).count();
    let ref_wrap = up.reference_wrapped_phase_rad;
    let target_grid = req.geocode.target_grid.ok_or_else(|| {
        BurstL2Error::InvalidRequest("multi-subswath geocode requires target_grid".to_string())
    })?;
    emit("geocode", 0.88, "Geocoding onto union TargetGrid");
    let cropped = geocode_to_wgs84_cropped_congruent(
        &stitched_meta,
        &stitched_orbit,
        shared_dem,
        shared_subgrid,
        &RadarLayers {
            width: out_w,
            height: out_h,
            multilook_range: ml_rg,
            multilook_azimuth: ml_az,
            los_displacement_mm: &[],
            unwrapped_phase: &up.unwrapped_phase,
            wrapped_phase: phase_for_unwrap,
            coherence: &coherence,
        },
        Some(&up.conn_comp),
        &target_grid,
        true,
        Some(ref_wrap),
    )?;

    Ok(SubswathGeocodedOutput {
        master_meta: stitched_meta,
        secondary_meta: sec_meta,
        master_orbit: stitched_orbit,
        secondary_orbit: sec_orbit,
        cropped,
        unwrap_qc: Some(unwrap_qc),
        esd_qc: Some(EsdQcReport {
            burst_count: k_count,
            esd_applied,
            esd_azimuth_offset_px: esd_total_px,
            esd_coherence: esd_coh,
            esd_overlap_pixels: esd_pixels,
            esd_iterations: esd_iters,
            warnings: esd_warnings,
        }),
        dem_source,
        dem_used_pixels: if shared_dem.is_some() { dem_used } else { 0 },
        dem_checked_pixels: if shared_dem.is_some() { dem_checked } else { 0 },
        mean_range_offset_px: if off_count > 0 {
            rg_off_sum / off_count as f64
        } else {
            0.0
        },
        mean_azimuth_offset_px: if off_count > 0 {
            az_off_sum / off_count as f64
        } else {
            0.0
        },
        offset_count: off_count,
        coreg_lut_max_residual_px: max_lut_res,
        goldstein_mean_alpha,
        coherence_window: [coh_win_rg, coh_win_az],
        valid_radar_pixels,
        reference_wrapped_phase_rad: ref_wrap,
        warnings,
    })
}
