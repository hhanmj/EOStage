//! Pure-Rust Sentinel-1 single-burst TOPS D-InSAR interferometry engine.
//!
//! Built solely from ESA Sentinel-1 Level-1 Detailed Algorithm Definition physics,
//! zero-Doppler Range-Doppler geometry, and standard SAR/InSAR signal processing.

pub mod atomic_io;
pub mod dem;
pub mod error;
pub mod esd;
pub mod fft2d;
pub mod geocode;
pub mod geometry;
pub mod goldstein;
pub mod interferogram;
pub mod mcf;
pub mod nisar_gslc;
pub mod nisar_gslc_stream;
pub mod orbit;
pub mod preview;
pub mod resample;
pub mod sbas;
pub mod stitch;
pub mod subswath_merge;
pub mod tiff_out;
pub mod tiled_unwrap;
pub mod tops_ramp;
pub mod types;
pub mod unwrap;
pub mod xml_meta;

use std::collections::BTreeMap;
use std::fs::File;
use std::io::BufWriter;
use std::time::Instant;

use insar_s1_safe::tiff_io::{MeasurementTiffSpec, MeasurementTiffWriter};

pub use atomic_io::preflight_burst_pair;
pub use dem::{DemSubgrid, GeoTiffDem, MAX_DEM_BLOCK_BYTES, MAX_DEM_SUBGRID_BYTES};
pub use error::BurstL2Error;
pub use esd::{
    accumulate_overlap_esd, detect_burst_overlap, estimate_esd_from_complex_overlap,
    finalize_esd_estimate, instantaneous_doppler_hz, BurstOverlapWindow, EsdConfig, EsdEstimate,
    EsdQcReport, ESD_CONVERGENCE_PX, ESD_MAX_ITERS, ESD_MAX_ITER_SHIFT_PX, ESD_MAX_TOTAL_SHIFT_PX,
    ESD_MIN_COHERENCE, ESD_MIN_PIXELS, ESD_MIN_WEIGHTED_COH,
};
pub use fft2d::{fft_1d_inplace, fft_2d_inplace};
pub use geocode::{
    compute_los_enu_angles, compute_spacecraft_heading_deg, format_hyp3_compat_stem,
    geocode_to_wgs84, geocode_to_wgs84_cropped, geocode_to_wgs84_cropped_congruent,
    geocode_to_wgs84_with_geometry, sample_label_nearest, sample_phase_congruent_bilinear,
    sample_phase_unit_bilinear, sample_scalar_bilinear, validate_hyp3_compat_polarization,
    write_geocoded_geotiffs, write_mercator_overlay_pngs, write_mintpy_hyp3_compat_pair,
    CroppedGeocodedProduct, GeocodeConfig, GeocodeQcReport, GeocodedProduct, MintpyPairMetadata,
    RadarLayers, TargetGrid, DEFAULT_GEOCODE_RESOLUTION_DEG,
    DEFAULT_MULTI_SUBSWATH_GEOCODE_RESOLUTION_DEG, MAX_GEOCODE_PIXELS,
};
pub use geometry::{
    compute_baselines, ecef_to_llh, ground_ecef_to_radar, llh_to_ecef, radar_to_ground_ecef,
    solve_pixel_exact, BaselineSummary, PixelGeometry, TwoStageGeometryLut, C_LIGHT,
};
pub use goldstein::{apply_goldstein_filter, GoldsteinConfig, GoldsteinProduct};
pub use interferogram::{
    compute_full_res_burst_ifg, compute_interferogram, read_cint16_burst_tiff, BurstFullResIfg,
    IfgKernelConfig,
};
pub use mcf::{McfConfig, McfUnwrapper, MCF_FALLBACK_WARNING};
pub use nisar_gslc::{
    compute_overlap_window, compute_overlap_window_streaming, preflight_nisar_gslc_pair,
    preflight_nisar_gslc_sbas, run_nisar_gslc_pair, run_nisar_gslc_pair_streaming_with_readers,
    run_nisar_gslc_sbas, stage_mintpy_pair_atomic, validate_gslc_grid_pair,
    validate_gslc_grid_pair_streaming, verify_completed_sbas_pair, write_atomic_file_synced,
    write_nisar_mintpy_compat_pair, write_nisar_mintpy_compat_pair_streaming, GslcExtractedLayer,
    GslcGridMeta, GslcOverlapWindow, GslcValidationError, NisarGslcEpochInput, NisarGslcErrorCode,
    NisarGslcIfgRequest, NisarGslcPairResult, NisarGslcPreflightReport, NisarGslcQcReport,
    NisarGslcSbasPairPlan, NisarGslcSbasPairSummary, NisarGslcSbasPlan, NisarGslcSbasReport,
    NisarGslcSbasRequest, NisarGslcStreamingParams, NISAR_GSLC_MIN_OVERLAP_RATIO,
    NISAR_GSLC_ORIGIN_REL_TOL, NISAR_GSLC_PAIR_DONE_FILENAME, NISAR_GSLC_QC_FILENAME,
    NISAR_GSLC_SBAS_QC_FILENAME, NISAR_GSLC_SCHEMA_VERSION, NISAR_GSLC_SPACING_TOL,
    NISAR_GSLC_STREAM_SCHEMA_VERSION, NISAR_L_BAND_DEFAULT_WAVELENGTH_M,
};
pub use nisar_gslc_stream::{
    stream_stage1_ifg_and_goldstein, write_decimated_utm_mercator_pngs, ComplexGridReader,
    EmittedIfgRow, FileSeekComplexReader, Hdf5StripStreamReader, InMemoryComplexReader,
    Stage1OutputPaths, Stage1StreamSummary, StreamingCoherenceRing, StreamingGoldsteinFilter,
    HDF5_STRIP_STREAM_MAGIC, MAX_DECIMATED_PREVIEW_EDGE,
};
pub use orbit::{OrbitInterpolator, OrbitSample, OrbitStateVector, ORBIT_INTERP_ORDER};
pub use preview::{
    rdbu_r_rgb, twilight_shifted_rgb, viridis_rgb, write_coherence_preview,
    write_coherence_preview_with_legend, write_los_displacement_preview_with_legend,
    write_unwrapped_phase_preview_with_legend, write_wrapped_phase_preview,
    write_wrapped_phase_preview_with_legend,
};
pub use resample::{compute_cint16_scale, quantize_cint16, SincKernelLut, CINT16_NODATA};
pub use sbas::{
    compute_sbas_dir_phase_closure_qc, compute_wrapped_phase_triplet_closure,
    compute_wrapped_phase_triplet_closure_rereferenced, preflight_local_sbas_stack,
    run_local_sbas_stack, BadPairClosureRank, LocalEpochBurstInput, LocalSbasStackRequest,
    LocalStackNetworkConfig, LocalSubswathBursts, PhaseClosurePairInput, PhaseClosureQcReport,
    PhaseClosureTripletSummary, PhaseGridSpec, SbasEpochSummary, SbasNetworkPlan,
    SbasPairResultSummary, SbasPairSpec, SbasStackProgress, SbasStackReport, PAIR_DONE_FILENAME,
    PHASE_CLOSURE_COHERENCE_MIN, PHASE_CLOSURE_MIN_VALID_PIXELS,
    PHASE_CLOSURE_UNWRAPPED_2PI_RATIO_WARN, PHASE_CLOSURE_WARN_RAD, SBAS_PHASE_CLOSURE_QC_FILENAME,
    SBAS_STACK_QC_FILENAME, SBAS_STACK_SCHEMA_VERSION,
};
pub use stitch::{
    preflight_multi_burst_pair, run_multi_burst_dinsar, stitch_midline_seam, BurstPairPaths,
    MultiBurstIfgRequest, StitchedFullResIfg,
};
pub use subswath_merge::{
    merge_geocoded_subswath_inputs, merge_geocoded_subswaths, preflight_multi_subswath_pair,
    run_multi_subswath_dinsar, GeocodedSubswathInput, MultiSubswathIfgRequest, SeamBlendMode,
    SubswathBurstPairInput, SubswathMergeConfig, SubswathMergeQcReport, SubswathSeamQc,
};
pub use tiff_out::{
    is_valid_utm_epsg, plan_projected_geotiff_layout, write_float32_geotiff,
    write_projected_float32_geotiff, write_projected_u8_geotiff, write_wgs84_float32_geotiff,
    write_wgs84_u8_geotiff, GeoGcp, ProjectedGeoTiffLayout, ProjectedGeoTiffReader,
    StreamingProjectedGeoTiffWriter, StreamingTiffOptions, StreamingTiffSummary, TiffSampleType,
    BIGTIFF_AUTO_THRESHOLD_BYTES, DEFAULT_STREAMING_ROWS_PER_STRIP,
};
pub use tiled_unwrap::{
    build_tile_grid, compute_effective_tile_fingerprint, compute_tiled_worker_count,
    create_default_backend, hash_file_sha256, run_tiled_unwrap_to_geotiffs, solve_seam_graph,
    tile_checkpoint_paths, validate_tile_checkpoint, Isce3IcuTileBackend, RustMcfTileBackend,
    SeamEdge, SeamSolveResult, SnaphuTileBackend, TileBounds, TileCheckpointManifest,
    TileCheckpointPaths, TileUnwrapOutput, TiledUnwrapConfig, TiledUnwrapOutputPaths,
    TiledUnwrapSummary, TiledUnwrapperBackend, TiledUnwrapperKind, DEFAULT_RAM_BUDGET_MB,
    DEFAULT_TILE_OVERLAP, DEFAULT_TILE_SIZE, TILE_CHECKPOINT_DIR_NAME,
    TILE_SEAM_CLOSURE_RESIDUAL_WARNING,
};
pub use tops_ramp::TopsRampParams;
pub use types::{
    ArtifactEntry, BurstIfgQcReport, BurstIfgRequest, BurstIfgResult, BurstSelector, GeometryMode,
    PreflightPlan, RslcMeta, SincWindow, StageProgress,
};
pub use unwrap::{
    phase_to_los_mm, unwrap_phase_2d, wrap_principal, PhaseUnwrapper, QualityGuidedUnwrapper,
    UnwrapConfig, UnwrapMethod, UnwrapProduct, UnwrapQcReport,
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
    req.goldstein.validate()?;
    req.unwrap.validate()?;
    req.geocode.validate()?;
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
            azimuth_offset_correction_px: 0.0,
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

    // 5b. Optional Baran coherence-adaptive Goldstein phase filtering.
    let wavelength_m = master_meta.wavelength_m();
    let valid_mask: Vec<bool> = ifg.wrapped_phase.iter().map(|v| v.is_finite()).collect();
    let t_gold = Instant::now();
    let (filtered_phase, goldstein_mean_alpha) = if req.goldstein.enabled {
        emit(
            "goldstein",
            0.60,
            "Applying coherence-adaptive Goldstein phase filter",
        );
        let g = apply_goldstein_filter(
            ifg.width,
            ifg.height,
            &ifg.multilook_complex,
            &ifg.coherence,
            &valid_mask,
            &req.goldstein,
        )?;
        stage_ms.insert("goldstein".to_string(), t_gold.elapsed().as_millis() as u64);
        (Some(g.filtered_phase), g.mean_alpha)
    } else {
        (None, 0.0)
    };
    let phase_for_unwrap = filtered_phase.as_deref().unwrap_or(&ifg.wrapped_phase);

    // 5c. Optional pure-Rust 2D phase unwrapping (MCF default / QGFF selectable) -> LOS (mm).
    let (unwrap_prod, unwrap_qc) = if req.run_unwrap {
        emit(
            "unwrap",
            0.70,
            match req.unwrap.method {
                UnwrapMethod::Mcf => "Unwrapping phase with Costantini MCF",
                UnwrapMethod::QualityGuided => "Unwrapping phase with quality-guided flood-fill",
            },
        );
        let t_unw = Instant::now();
        let (prod, unwrapper_name, warn_opt) = unwrap_phase_2d(
            ifg.width,
            ifg.height,
            phase_for_unwrap,
            &ifg.coherence,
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
        let ref_src_l =
            (prod.reference_pixel[0] as f64 + 0.5) * (req.multilook_azimuth as f64) - 0.5;
        let ref_src_s = (prod.reference_pixel[1] as f64 + 0.5) * (req.multilook_range as f64) - 0.5;
        let (ref_lat, ref_lon, _, _) = master_meta.geogrid.interpolate(ref_src_l, ref_src_s);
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

    // 5d. Optional pure-Rust backward WGS84 geocoding.
    let (geo_prod, geocode_qc) = if req.geocode.enabled {
        emit(
            "geocode",
            0.80,
            "Geocoding interferometric products to WGS84",
        );
        let t_geo = Instant::now();
        let empty_f32 = vec![f32::NAN; ifg.width * ifg.height];
        let (los_slice, unw_slice) = if let Some(ref up) = unwrap_prod {
            (
                up.los_displacement_mm.as_slice(),
                up.unwrapped_phase.as_slice(),
            )
        } else {
            (empty_f32.as_slice(), empty_f32.as_slice())
        };
        let gp = geocode_to_wgs84(
            &master_meta,
            &master_orbit,
            dem.as_ref(),
            &RadarLayers {
                width: ifg.width,
                height: ifg.height,
                multilook_range: req.multilook_range,
                multilook_azimuth: req.multilook_azimuth,
                los_displacement_mm: los_slice,
                unwrapped_phase: unw_slice,
                wrapped_phase: phase_for_unwrap,
                coherence: &ifg.coherence,
            },
            &req.geocode,
        )?;
        let gqc = gp.qc_report();
        stage_ms.insert("geocode".to_string(), t_geo.elapsed().as_millis() as u64);
        (Some(gp), Some(gqc))
    } else {
        (None, None)
    };

    // 6. Stage all interferogram outputs inside a sibling hidden directory.
    emit(
        "write_outputs",
        0.90,
        "Staging GeoTIFFs, previews, overlays, and QC manifest",
    );
    let t_write = Instant::now();
    let staging = atomic_io::StagingDir::create_sibling(&req.output_dir, "burst")?;
    let sdir = staging.path();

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

    let mut artifact_names: Vec<&str> = vec![
        wrapped_name,
        coh_name,
        amp_name,
        phase_png_name,
        coh_png_name,
    ];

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

    let filtered_phase_preview_png = if let Some(ref fphase) = filtered_phase {
        write_wrapped_phase_preview_with_legend(
            &sdir.join(filt_png_name),
            ifg.width,
            ifg.height,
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
                ifg.width,
                ifg.height,
                &up.unwrapped_phase,
                Some(&gcps),
            )?;
            write_float32_geotiff(
                &sdir.join(los_tif_name),
                ifg.width,
                ifg.height,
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
                ifg.width,
                ifg.height,
                &cc_f32,
                Some(&gcps),
            )?;
            let clip_mm = up.los_robust_clip_abs_mm;
            let clip_rad =
                (clip_mm * (4.0 * std::f64::consts::PI) / (1000.0 * wavelength_m)).max(1.0);
            write_unwrapped_phase_preview_with_legend(
                &sdir.join(unw_png_name),
                ifg.width,
                ifg.height,
                &up.unwrapped_phase,
                clip_rad,
                req.include_preview_legend,
            )?;
            write_los_displacement_preview_with_legend(
                &sdir.join(los_png_name),
                ifg.width,
                ifg.height,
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

    let mut artifacts = Vec::with_capacity(artifact_names.len());
    for rel in artifact_names {
        artifacts.push(atomic_io::compute_file_artifact(&sdir.join(rel), rel)?);
    }

    let qc_report = BurstIfgQcReport {
        schema_version: 2,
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
        goldstein_enabled: req.goldstein.enabled,
        goldstein_mean_alpha,
        unwrap_qc,
        geocode_qc,
        esd_qc: None,
        subswath_merge_qc: None,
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
        rslc_tif,
        rslc_meta_json,
    })
}
