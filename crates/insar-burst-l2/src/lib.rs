//! Pure-Rust Sentinel-1 single-burst TOPS D-InSAR interferometry engine.
//!
//! Built solely from ESA Sentinel-1 Level-1 Detailed Algorithm Definition physics,
//! zero-Doppler Range-Doppler geometry, and standard SAR/InSAR signal processing.

pub mod atomic_io;
pub mod dem;
pub mod error;
pub mod geometry;
pub mod interferogram;
pub mod orbit;
pub mod preview;
pub mod resample;
pub mod tiff_out;
pub mod tops_ramp;
pub mod types;
pub mod xml_meta;

use std::collections::BTreeMap;
use std::fs::File;
use std::io::BufWriter;
use std::time::Instant;

use insar_s1_safe::tiff_io::{MeasurementTiffSpec, MeasurementTiffWriter};

pub use atomic_io::preflight_burst_pair;
pub use dem::{GeoTiffDem, MAX_DEM_BLOCK_BYTES};
pub use error::BurstL2Error;
pub use geometry::{
    compute_baselines, ecef_to_llh, ground_ecef_to_radar, llh_to_ecef, radar_to_ground_ecef,
    solve_pixel_exact, BaselineSummary, PixelGeometry, TwoStageGeometryLut, C_LIGHT,
};
pub use interferogram::{compute_interferogram, read_cint16_burst_tiff, IfgKernelConfig};
pub use orbit::{OrbitInterpolator, OrbitSample, OrbitStateVector, ORBIT_INTERP_ORDER};
pub use preview::{
    write_coherence_preview, write_coherence_preview_with_legend, write_wrapped_phase_preview,
    write_wrapped_phase_preview_with_legend,
};
pub use resample::{compute_cint16_scale, quantize_cint16, SincKernelLut, CINT16_NODATA};
pub use tiff_out::{write_float32_geotiff, GeoGcp};
pub use tops_ramp::TopsRampParams;
pub use types::{
    ArtifactEntry, BurstIfgQcReport, BurstIfgRequest, BurstIfgResult, BurstSelector, GeometryMode,
    PreflightPlan, RslcMeta, SincWindow, StageProgress,
};
pub use xml_meta::{
    parse_burst_xml_file, parse_burst_xml_str, parse_esa_pod_eof_file, parse_esa_pod_eof_full_file,
    parse_esa_pod_eof_full_str, parse_esa_pod_eof_str, BurstPhysicsMeta, GeoGridPoint,
    GeoGridTable, ParsedPodEof,
};

/// Runs the complete single-burst TOPS D-InSAR pipeline with zero-side-effect preflight
/// and atomic staging-directory promotion.
pub fn run_single_burst_dinsar(
    req: &BurstIfgRequest,
    progress: Option<&dyn Fn(StageProgress)>,
) -> Result<BurstIfgResult, BurstL2Error> {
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

    // 1. Read-only preflight validation (zero disk writes).
    emit(
        "preflight",
        0.0,
        "Validating burst pair, orbits, DEM, and output path",
    );
    let t0 = Instant::now();
    let validated = atomic_io::validate_inputs(req)?;
    stage_ms.insert("preflight".to_string(), t0.elapsed().as_millis() as u64);

    let master_meta = validated.master_meta;
    let secondary_meta = validated.secondary_meta;
    let master_orbit = master_meta.build_orbit_interpolator()?;
    let secondary_orbit = secondary_meta.build_orbit_interpolator()?;
    let dem = validated.dem;
    let mut warnings = validated.plan.warnings.clone();

    // 2. Compute exact baseline summary at burst center.
    let baselines = compute_baselines(
        &master_meta,
        &master_orbit,
        &secondary_meta,
        &secondary_orbit,
    )?;
    let (footprint_bbox, [gg_hmin, gg_hmax]) = master_meta
        .geogrid
        .burst_bounds(master_meta.lines_per_burst, master_meta.samples_per_burst);

    // 3. Build 3-height quadratic geometry LUT with denser 24x24 DEM extrema scan.
    emit(
        "geometry_lut",
        0.12,
        "Building 3-height Range-Doppler geometry LUT",
    );
    let t_lut = Instant::now();
    let (h_min, h_max) = if let Some(ref d) = dem {
        let mut lo = gg_hmin;
        let mut hi = gg_hmax;
        let l_max = master_meta.lines_per_burst.saturating_sub(1) as f64;
        let s_max = master_meta.samples_per_burst.saturating_sub(1) as f64;
        for il in 0..=24 {
            let l = l_max * (il as f64 / 24.0);
            for is in 0..=24 {
                let s = s_max * (is as f64 / 24.0);
                let (lat, lon, _, _) = master_meta.geogrid.interpolate(l, s);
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
    let lut = TwoStageGeometryLut::build(
        &master_meta,
        &master_orbit,
        &secondary_meta,
        &secondary_orbit,
        h_min,
        h_max,
    )?;
    stage_ms.insert(
        "geometry_lut".to_string(),
        t_lut.elapsed().as_millis() as u64,
    );

    // 4. Read master and secondary CInt16 SLC burst rasters.
    emit(
        "read_slc",
        0.25,
        "Reading master and secondary CInt16 burst TIFFs",
    );
    let t_read = Instant::now();
    let master_slc = read_cint16_burst_tiff(
        &req.master_tiff,
        master_meta.lines_per_burst,
        master_meta.samples_per_burst,
    )?;
    let secondary_slc = read_cint16_burst_tiff(
        &req.secondary_tiff,
        secondary_meta.lines_per_burst,
        secondary_meta.samples_per_burst,
    )?;
    stage_ms.insert("read_slc".to_string(), t_read.elapsed().as_millis() as u64);

    // 5. Run TOPS deramp -> 8-tap sinc coreg -> reramp -> flatten -> multilook.
    emit(
        "interferogram",
        0.45,
        "Running TOPS coregistration and interferogram formation",
    );
    let t_ifg = Instant::now();
    let capture_rslc = req.write_rslc && req.rslc_output_dir.is_some();
    let ifg = compute_interferogram(
        &master_slc,
        &secondary_slc,
        &master_meta,
        &master_orbit,
        &secondary_meta,
        &secondary_orbit,
        &lut,
        dem.as_ref(),
        IfgKernelConfig {
            multilook_range: req.multilook_range,
            multilook_azimuth: req.multilook_azimuth,
            coherence_window_range: validated.coh_win_rg,
            coherence_window_azimuth: validated.coh_win_az,
            geometry_mode: req.geometry_mode,
            sinc_window: req.sinc_window,
            capture_rslc,
        },
    )?;
    stage_ms.insert(
        "interferogram".to_string(),
        t_ifg.elapsed().as_millis() as u64,
    );

    if dem.is_some() {
        warnings.retain(|w| w != "PARTIAL_DEM_COVERAGE");
        if ifg.dem_coverage_ratio < 0.01 {
            return Err(BurstL2Error::DemNoOverlap {
                coverage_ratio: ifg.dem_coverage_ratio,
            });
        }
        if ifg.dem_coverage_ratio < 0.99 {
            warnings.push("PARTIAL_DEM_COVERAGE".to_string());
        }
    }

    // 6. Stage all interferogram outputs inside a sibling hidden directory.
    emit(
        "write_outputs",
        0.80,
        "Staging GeoTIFFs, previews, and QC manifest",
    );
    let t_write = Instant::now();
    let staging = atomic_io::StagingDir::create_sibling(&req.output_dir, "burst")?;
    let sdir = staging.path();

    let wrapped_name = "wrapped_phase.tif";
    let coh_name = "coherence.tif";
    let amp_name = "amplitude_db.tif";
    let phase_png_name = "wrapped_phase_preview.png";
    let coh_png_name = "coherence_preview.png";
    let qc_name = "burst_ifg_qc.json";

    // Build accurate radar-grid GCPs (multi-point ModelTiepointTag, no bogus North-up scale).
    let mut gcps = Vec::with_capacity(25);
    let ml_az = req.multilook_azimuth as f64;
    let ml_rg = req.multilook_range as f64;
    for il in 0..=4 {
        let out_l = (ifg.height.saturating_sub(1) as f64) * (il as f64 / 4.0);
        let src_l = (out_l + 0.5) * ml_az - 0.5;
        for is in 0..=4 {
            let out_s = (ifg.width.saturating_sub(1) as f64) * (is as f64 / 4.0);
            let src_s = (out_s + 0.5) * ml_rg - 0.5;
            let (lat_deg, lon_deg, height_m, _) = master_meta.geogrid.interpolate(src_l, src_s);
            gcps.push(GeoGcp {
                pixel: out_s,
                line: out_l,
                lon_deg,
                lat_deg,
                height_m,
            });
        }
    }

    write_float32_geotiff(
        &sdir.join(wrapped_name),
        ifg.width,
        ifg.height,
        &ifg.wrapped_phase,
        Some(&gcps),
    )?;
    write_float32_geotiff(
        &sdir.join(coh_name),
        ifg.width,
        ifg.height,
        &ifg.coherence,
        Some(&gcps),
    )?;
    write_float32_geotiff(
        &sdir.join(amp_name),
        ifg.width,
        ifg.height,
        &ifg.amplitude_db,
        Some(&gcps),
    )?;

    let wavelength_m = master_meta.wavelength_m();
    write_wrapped_phase_preview_with_legend(
        &sdir.join(phase_png_name),
        ifg.width,
        ifg.height,
        &ifg.wrapped_phase,
        wavelength_m,
        req.include_preview_legend,
    )?;
    write_coherence_preview_with_legend(
        &sdir.join(coh_png_name),
        ifg.width,
        ifg.height,
        &ifg.coherence,
        req.include_preview_legend,
    )?;

    // Optional atomic CInt16 RSLC output in caller-provided pool directory.
    let (rslc_tif, rslc_meta_json) = if let (Some(ref rslc_dir), Some(ref rslc_flat)) =
        (&req.rslc_output_dir, &ifg.rslc_flat)
    {
        let rslc_staging = atomic_io::StagingDir::create_sibling(rslc_dir, "rslc")?;
        let rslc_tif_staged = rslc_staging.path().join("rslc.tif");
        let spec = MeasurementTiffSpec::new(
            master_meta.samples_per_burst as u32,
            master_meta.lines_per_burst as u32,
        );
        let file = File::create(&rslc_tif_staged)
            .map_err(|e| BurstL2Error::io("create staged rslc.tif", e))?;
        let mut writer = MeasurementTiffWriter::new(BufWriter::new(file), &spec)?;
        let mut row_bytes = Vec::with_capacity(master_meta.samples_per_burst * 4);
        for row in rslc_flat.chunks_exact(master_meta.samples_per_burst) {
            interferogram::encode_rslc_row_cint16(row, ifg.rslc_amplitude_scale, &mut row_bytes);
            writer.write_row(&row_bytes)?;
        }
        let (buf_writer, _) = writer.finish()?;
        buf_writer
            .into_inner()
            .map_err(|e| BurstL2Error::io("flush rslc.tif", e.into_error()))?
            .sync_all()
            .map_err(|e| BurstL2Error::io("sync rslc.tif", e))?;

        let rslc_art = atomic_io::compute_file_artifact(&rslc_tif_staged, "rslc.tif")?;
        let meta = RslcMeta {
            schema_version: 1,
            master_ref_id: master_meta.burst_id.clone(),
            secondary_burst_id: secondary_meta.burst_id.clone(),
            orbit_source: secondary_meta.orbit_source.clone(),
            amplitude_scale: ifg.rslc_amplitude_scale,
            nodata_sentinel: [CINT16_NODATA.0, CINT16_NODATA.1],
            lines: master_meta.lines_per_burst,
            samples: master_meta.samples_per_burst,
            sha256: rslc_art.sha256,
        };
        let meta_bytes = serde_json::to_vec_pretty(&meta)
            .map_err(|e| BurstL2Error::InvalidRequest(e.to_string()))?;
        atomic_io::write_synced_file(&rslc_staging.path().join("rslc_meta.json"), &meta_bytes)?;
        rslc_staging.commit_to(rslc_dir, req.overwrite)?;
        (
            Some(rslc_dir.join("rslc.tif")),
            Some(rslc_dir.join("rslc_meta.json")),
        )
    } else {
        (None, None)
    };

    stage_ms.insert(
        "write_outputs".to_string(),
        t_write.elapsed().as_millis() as u64,
    );

    let mut artifacts = Vec::with_capacity(5);
    for rel in [
        wrapped_name,
        coh_name,
        amp_name,
        phase_png_name,
        coh_png_name,
    ] {
        artifacts.push(atomic_io::compute_file_artifact(&sdir.join(rel), rel)?);
    }

    let qc_report = BurstIfgQcReport {
        schema_version: 1,
        master_burst_id: master_meta.burst_id.clone(),
        secondary_burst_id: secondary_meta.burst_id.clone(),
        platform: master_meta.platform.as_str().to_string(),
        subswath: master_meta.subswath.as_str().to_string(),
        polarization: master_meta.polarization.as_str().to_string(),
        pass_direction: master_meta.pass_direction.as_str().to_string(),
        master_date: master_meta.acquisition_date_compact(),
        secondary_date: secondary_meta.acquisition_date_compact(),
        radar_wavelength_m: wavelength_m,
        multilook: [req.multilook_range, req.multilook_azimuth],
        coherence_window: [validated.coh_win_rg, validated.coh_win_az],
        output_shape: [ifg.height, ifg.width],
        footprint_wgs84_bbox: footprint_bbox,
        temporal_baseline_days: baselines.temporal_baseline_days,
        perp_baseline_m: baselines.perp_baseline_m,
        parallel_baseline_m: baselines.parallel_baseline_m,
        master_orbit_source: master_meta.orbit_source.clone(),
        secondary_orbit_source: secondary_meta.orbit_source.clone(),
        dem_source: validated.plan.dem_source.clone(),
        dem_coverage_ratio: if dem.is_some() {
            ifg.dem_coverage_ratio
        } else {
            0.0
        },
        mean_range_offset_px: ifg.mean_range_offset_px,
        mean_azimuth_offset_px: ifg.mean_azimuth_offset_px,
        coreg_lut_max_residual_px: ifg.coreg_lut_max_residual_px,
        warnings,
        valid_pixel_ratio: ifg.valid_pixel_ratio,
        mean_coherence: ifg.mean_coherence,
        median_coherence: ifg.median_coherence,
        p90_coherence: ifg.p90_coherence,
        elapsed_ms_by_stage: stage_ms,
        total_elapsed_ms: t_total.elapsed().as_millis() as u64,
        artifacts,
    };

    let qc_bytes = serde_json::to_vec_pretty(&qc_report)
        .map_err(|e| BurstL2Error::InvalidRequest(e.to_string()))?;
    atomic_io::write_synced_file(&sdir.join(qc_name), &qc_bytes)?;

    staging.commit_to(&req.output_dir, req.overwrite)?;
    emit("done", 1.0, "Single-burst D-InSAR interferogram complete");

    Ok(BurstIfgResult {
        output_dir: req.output_dir.clone(),
        qc_report,
        wrapped_phase_tif: req.output_dir.join(wrapped_name),
        coherence_tif: req.output_dir.join(coh_name),
        amplitude_db_tif: req.output_dir.join(amp_name),
        wrapped_phase_preview_png: req.output_dir.join(phase_png_name),
        coherence_preview_png: req.output_dir.join(coh_png_name),
        qc_json_path: req.output_dir.join(qc_name),
        rslc_tif,
        rslc_meta_json,
    })
}
