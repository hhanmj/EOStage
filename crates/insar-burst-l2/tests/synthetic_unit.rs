use std::f64::consts::PI;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use flate2::write::ZlibEncoder;
use flate2::Compression;
use insar_burst_l2::dem::GeoTiffDem;
use insar_burst_l2::error::BurstL2Error;
use insar_burst_l2::geometry::{
    ecef_to_llh, ground_ecef_to_radar, llh_to_ecef, radar_to_ground_ecef, solve_pixel_exact,
    TwoStageGeometryLut, C_LIGHT,
};
use insar_burst_l2::orbit::{OrbitInterpolator, OrbitStateVector};
use insar_burst_l2::resample::SincKernelLut;
use insar_burst_l2::tops_ramp::TopsRampParams;
use insar_burst_l2::types::{BurstIfgRequest, SincWindow};
use insar_burst_l2::xml_meta::{
    AzimuthFmRate, BurstPhysicsMeta, DcEstimate, GeoGridPoint, GeoGridTable,
};
use insar_burst_l2::{
    merge_geocoded_subswath_inputs, merge_geocoded_subswaths, phase_to_los_mm,
    preflight_burst_pair, preflight_local_sbas_stack, preflight_multi_subswath_pair,
    run_multi_subswath_dinsar, run_single_burst_dinsar, unwrap_phase_2d, wrap_principal,
    BurstPairPaths, GeocodedProduct, GeocodedSubswathInput, LocalEpochBurstInput,
    LocalSbasStackRequest, LocalStackNetworkConfig, LocalSubswathBursts, MultiSubswathIfgRequest,
    SeamBlendMode, SubswathBurstPairInput, SubswathMergeConfig, TargetGrid, UnwrapConfig,
    UnwrapMethod, DEFAULT_MULTI_SUBSWATH_GEOCODE_RESOLUTION_DEG,
};
use insar_s1_safe::tiff_io::{MeasurementTiffSpec, MeasurementTiffWriter};
use insar_s1_safe::types::{PassDirection, Platform, Polarization, Subswath, UtcTimestamp};
use num_complex::{Complex32, Complex64};

fn make_temp_dir(prefix: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "eostage_l2_test_{prefix}_{}_{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Analytic circular equatorial/inclined Kepler LEO orbit (R = 7071 km).
fn analytic_leo_state(
    t_sec: f64,
    r_orb: f64,
    omega: f64,
    incl_rad: f64,
) -> ([f64; 3], [f64; 3], [f64; 3]) {
    let th = omega * t_sec;
    let c = th.cos();
    let s = th.sin();
    let ci = incl_rad.cos();
    let si = incl_rad.sin();
    // Inclined orbit plane rotated around X-axis by incl_rad.
    let pos = [r_orb * c, r_orb * s * ci, r_orb * s * si];
    let vel = [
        -r_orb * omega * s,
        r_orb * omega * c * ci,
        r_orb * omega * c * si,
    ];
    let acc = [
        -r_orb * omega * omega * c,
        -r_orb * omega * omega * s * ci,
        -r_orb * omega * omega * s * si,
    ];
    (pos, vel, acc)
}

#[test]
fn orbit_barycentric_lagrange_holdout_submillimeter() {
    let r_orb = 7_071_000.0f64;
    let mu = 3.986_004_418e14_f64;
    let omega = (mu / (r_orb * r_orb * r_orb)).sqrt();
    let incl = 98.18_f64.to_radians();
    let t0 = UtcTimestamp::parse("2026-10-19T11:50:00.000000").unwrap();

    // 17 points at 10 s spacing, holding out center point index 8.
    let mut svs = Vec::new();
    for i in 0..17 {
        if i == 8 {
            continue;
        }
        let dt = (i as f64) * 10.0;
        let (pos, vel, _) = analytic_leo_state(dt, r_orb, omega, incl);
        svs.push(OrbitStateVector {
            time: t0.add_seconds(dt).unwrap(),
            pos,
            vel,
        });
    }

    let interp = OrbitInterpolator::new(svs, "analytic_kepler").unwrap();
    let t_hold = t0.add_seconds(80.0).unwrap();
    let sample = interp.evaluate(t_hold).unwrap();
    let (p_ref, v_ref, a_ref) = analytic_leo_state(80.0, r_orb, omega, incl);

    let pos_err = vec_norm(sub(sample.pos, p_ref));
    let vel_err = vec_norm(sub(sample.vel, v_ref));
    let acc_err = vec_norm(sub(sample.acc, a_ref));
    println!(
        "orbit holdout: pos_err={pos_err:.3e} m, vel_err={vel_err:.3e} m/s, acc_err={acc_err:.3e} m/s^2"
    );
    assert!(pos_err < 1e-3, "position error {pos_err} >= 1e-3 m");
    assert!(vel_err < 1e-4, "velocity error {vel_err} >= 1e-4 m/s");
    assert!(acc_err < 1e-4, "acceleration error {acc_err} >= 1e-4 m/s^2");

    // Verify exact node hit also returns accurate derivative.
    let t_node = t0.add_seconds(70.0).unwrap();
    let node_s = interp.evaluate(t_node).unwrap();
    let (p_n, v_n, a_n) = analytic_leo_state(70.0, r_orb, omega, incl);
    assert!(vec_norm(sub(node_s.pos, p_n)) < 1e-9);
    assert!(vec_norm(sub(node_s.vel, v_n)) < 1e-9);
    assert!(vec_norm(sub(node_s.acc, a_n)) < 1e-4);
}

#[test]
fn range_doppler_roundtrip_and_two_stage_lut_accuracy() {
    let (m_meta, s_meta) = make_synthetic_pair_meta(150.0, 0.0, 1492, 21312);
    let m_orb = m_meta.build_orbit_interpolator().unwrap();
    let s_orb = s_meta.build_orbit_interpolator().unwrap();

    // Forward/inverse round-trip at plateau elevation h = 5200 m.
    let test_line = 712.4;
    let test_sample = 10_450.25;
    let h_test = 5_200.0;
    let (lat0, lon0, _, _) = m_meta.geogrid.interpolate(test_line, test_sample);
    let init_ecef = llh_to_ecef(lat0, lon0, h_test);
    let ground =
        radar_to_ground_ecef(&m_meta, &m_orb, test_line, test_sample, h_test, init_ecef).unwrap();
    let (lat_rt, lon_rt, h_rt) = ecef_to_llh(ground);
    assert!((h_rt - h_test).abs() < 1e-4);
    let ground_re = llh_to_ecef(lat_rt, lon_rt, h_rt);
    let (l_back, s_back, r_back) =
        ground_ecef_to_radar(&m_meta, &m_orb, ground_re, m_meta.burst_mid_time_offset_s()).unwrap();
    let ground_back =
        radar_to_ground_ecef(&m_meta, &m_orb, l_back, s_back, h_test, ground).unwrap();
    let rt_err_m = vec_norm(sub(ground_back, ground));
    let r_expected = m_meta.slant_range_m_at_sample(test_sample);
    println!(
        "range-doppler roundtrip: err={rt_err_m:.3e} m, dR={:.3e} m",
        (r_back - r_expected).abs()
    );
    assert!(rt_err_m < 1e-3, "roundtrip error {rt_err_m} >= 1e-3 m");

    // Two-stage 3-height quadratic LUT vs ExactPerPixel across [4570, 5640] m.
    let lut =
        TwoStageGeometryLut::build(&m_meta, &m_orb, &s_meta, &s_orb, 4_570.0, 5_640.0).unwrap();
    let k_phase = 4.0 * PI / m_meta.wavelength_m();
    let mut max_px_err = 0.0f64;
    let mut max_phase_err = 0.0f64;
    for &(l, s, h) in &[
        (123.5, 2_015.3, 4_570.0),
        (512.7, 9_876.1, 4_920.0),
        (745.2, 11_321.8, 5_280.0),
        (1_320.4, 19_100.6, 5_640.0),
    ] {
        let (g_lut, _) = lut
            .solve_pixel_with_dem(l, s, 5_100.0, |_, _| Ok(Some(h)))
            .unwrap();
        let (g_ex, _) =
            solve_pixel_exact(&m_meta, &m_orb, &s_meta, &s_orb, l, s, |_, _| Ok(Some(h))).unwrap();
        let px_err = (g_lut.slave_line - g_ex.slave_line)
            .abs()
            .max((g_lut.slave_sample - g_ex.slave_sample).abs());
        let ph_err = (k_phase * (g_lut.delta_r_m - g_ex.delta_r_m)).abs();
        max_px_err = max_px_err.max(px_err);
        max_phase_err = max_phase_err.max(ph_err);
    }
    println!("LUT vs Exact: max_px_err={max_px_err:.3e} px, max_phase_err={max_phase_err:.3e} rad");
    assert!(max_px_err < 0.0005, "LUT px error {max_px_err} >= 0.0005");
    assert!(
        max_phase_err < 0.002,
        "LUT phase error {max_phase_err} >= 0.002"
    );
}

#[test]
fn tops_deramp_reramp_roundtrip_and_spectrum_centering() {
    let lines = 1024usize;
    let dt_az = 2.055_556_3e-3_f64;
    let eta_c = 0.5 * ((lines - 1) as f64) * dt_az;
    let k_s = 7_600.0;
    let k_a_xml = -2_265.0; // Negative ESA XML convention -> |k_a| = 2265 Hz/s
    let f_dc = -25.0;
    let ramp = TopsRampParams::from_polynomials(
        k_s,
        eta_c,
        dt_az,
        5.33e-3,
        6.43e7,
        8,
        5.33e-3,
        vec![k_a_xml],
        5.33e-3,
        vec![f_dc],
    )
    .unwrap();

    let k_t = ramp.k_t_per_sample[0];
    assert!((k_t - (2265.0 * 7600.0 / (2265.0 + 7600.0))).abs() < 1e-6);
    let orig_bw_hz = k_t * (lines as f64) * dt_az;

    // Construct synthetic TOPS signal with exact ramp phase + small narrowband modulation.
    let mut sig = Vec::with_capacity(lines);
    let mut max_rt_err = 0.0f64;
    for l in 0..lines {
        let phi = ramp.phi_ramp_grid(l, 0);
        let z = Complex32::new(phi.cos() as f32, phi.sin() as f32);
        let dr = ramp.deramp_sample(z, l, 0);
        let rr = ramp.reramp_sample(dr, l as f64, 0.0).unwrap();
        let err = ((rr.re - z.re).powi(2) + (rr.im - z.im).powi(2)).sqrt() as f64;
        max_rt_err = max_rt_err.max(err);
        sig.push(dr);
    }
    assert!(
        max_rt_err < 1e-6,
        "deramp/reramp roundtrip error {max_rt_err}"
    );

    // Measure spectral centroid and RMS bandwidth of deramped signal via DFT.
    let fs = 1.0 / dt_az;
    let mut sum_p = 0.0f64;
    let mut sum_fp = 0.0f64;
    let mut sum_f2p = 0.0f64;
    for k in 0..lines {
        let mut acc = Complex64::new(0.0, 0.0);
        for (n, &z) in sig.iter().enumerate() {
            let ang = -2.0 * PI * (k as f64) * (n as f64) / (lines as f64);
            acc += Complex64::new(z.re as f64, z.im as f64) * Complex64::new(ang.cos(), ang.sin());
        }
        let p = acc.norm_sqr();
        let f = if k < lines / 2 {
            (k as f64) * fs / (lines as f64)
        } else {
            ((k as isize - lines as isize) as f64) * fs / (lines as f64)
        };
        sum_p += p;
        sum_fp += f * p;
        sum_f2p += f * f * p;
    }
    let centroid = sum_fp / sum_p;
    let bw_rms = (sum_f2p / sum_p - centroid * centroid).max(0.0).sqrt();
    println!(
        "TOPS deramp: max_rt={max_rt_err:.2e}, centroid={centroid:.3} Hz, bw_rms={bw_rms:.3} Hz (orig_bw={orig_bw_hz:.1} Hz)"
    );
    assert!(
        centroid.abs() < 10.0,
        "centroid {centroid} Hz outside 0 +/- 10 Hz"
    );
    assert!(
        bw_rms < 0.15 * orig_bw_hz,
        "bandwidth did not collapse: {bw_rms} vs {orig_bw_hz}"
    );
}

#[test]
fn synthetic_subpixel_shift_phase_recovery() {
    let lines = 96usize;
    let samples = 96usize;
    let shift_az = 0.37f64;
    let shift_rg = -0.62f64;
    let def_phase = 1.25f64; // known LOS deformation phase (rad)
    let dt_az = 2.055_556_3e-3_f64;
    let eta_c = 0.5 * ((lines - 1) as f64) * dt_az;

    let s_ramp = TopsRampParams::from_polynomials(
        7_600.0,
        eta_c,
        dt_az,
        5.33e-3,
        6.43e7,
        samples,
        5.33e-3,
        vec![-2_265.0],
        5.33e-3,
        vec![-15.0],
    )
    .unwrap();

    // Smooth band-limited scene amplitude + deterministic topographic/slope carrier + TOPS ramp.
    let scene_at = |l: f64, s: f64| -> Complex64 {
        let amp = 1_000.0 * (1.0 + 0.35 * (0.12 * l).sin() * (0.15 * s).cos());
        let phi_topo = 0.08 * l + 0.05 * s;
        let phi_r = s_ramp.phi_ramp_continuous(l, s).unwrap();
        let phi = phi_topo + phi_r;
        Complex64::new(amp * phi.cos(), amp * phi.sin())
    };

    let mut master = vec![Complex32::new(0.0, 0.0); lines * samples];
    let mut secondary_deramped = vec![Complex32::new(0.0, 0.0); lines * samples];
    for l in 0..lines {
        for s in 0..samples {
            let m = scene_at(l as f64, s as f64);
            master[l * samples + s] = Complex32::new(m.re as f32, m.im as f32);

            // Secondary observes the ground shifted by (+0.37 az, -0.62 rg) with deformation phase.
            // So master pixel (l, s) maps to secondary coordinate (l + shift_az, s + shift_rg).
            // Secondary signal carries exp(-j * def_phase) so arg(M * conj(S_flat)) = +def_phase.
            let sec = scene_at(l as f64 - shift_az, s as f64 - shift_rg)
                * Complex64::new((-def_phase).cos(), (-def_phase).sin());
            let sec32 = Complex32::new(sec.re as f32, sec.im as f32);
            secondary_deramped[l * samples + s] = s_ramp.deramp_sample(sec32, l, s);
        }
    }

    let fv = vec![0i32; lines];
    let lv = vec![(samples - 1) as i32; lines];
    let kernel = SincKernelLut::new(SincWindow::Knab { nu: 0.25 });

    let mut sum_ifg = Complex64::new(0.0, 0.0);
    let mut sum_m2 = 0.0f64;
    let mut sum_s2 = 0.0f64;
    let mut sq_err = 0.0f64;
    let mut count = 0usize;

    for l in 10..(lines - 10) {
        for s in 10..(samples - 10) {
            let sl = (l as f64) + shift_az;
            let ss = (s as f64) + shift_rg;
            let sd = kernel
                .interpolate_2d(&secondary_deramped, samples, lines, &fv, &lv, sl, ss)
                .unwrap();
            let s_coreg = s_ramp.reramp_sample(sd, sl, ss).unwrap();
            let m = master[l * samples + s];
            let mc = Complex64::new(m.re as f64, m.im as f64);
            let sc = Complex64::new(s_coreg.re as f64, s_coreg.im as f64);
            let ifg = mc * sc.conj();
            let ph = ifg.im.atan2(ifg.re);
            let dph = (ph - def_phase + PI).rem_euclid(2.0 * PI) - PI;
            sq_err += dph * dph;
            count += 1;
            sum_ifg += ifg;
            sum_m2 += mc.norm_sqr();
            sum_s2 += sc.norm_sqr();
        }
    }

    let rmse = (sq_err / (count as f64)).sqrt();
    let mean_coh = sum_ifg.norm() / (sum_m2 * sum_s2).sqrt();
    println!("subpixel recovery: rmse={rmse:.6} rad, coh={mean_coh:.6} (n={count})");
    assert!(rmse < 0.01, "phase RMSE {rmse} >= 0.01 rad");
    assert!(mean_coh > 0.999, "coherence {mean_coh} <= 0.999");
}

#[test]
fn dem_reader_strip_tile_deflate_predictor_and_nodata() {
    let w = 8usize;
    let h = 8usize;
    let vals_f32: Vec<f32> = (0..h)
        .flat_map(|r| (0..w).map(move |c| 4_500.0 + (r as f32) * 10.5 + (c as f32) * 3.25))
        .collect();
    let vals_i16: Vec<i16> = vals_f32.iter().map(|&v| v.round() as i16).collect();

    // 1. Strip, Uncompressed, Float32, Predictor 1, with NoData
    let mut vals_nd = vals_f32.clone();
    vals_nd[0] = -9999.0;
    let tif1 = build_synthetic_dem_tiff(
        w,
        h,
        DemSpec {
            tiled: false,
            deflate: false,
            sample_fmt: 3,
            bps: 32,
            predictor: 1,
            epsg: 4326,
            lon0: 91.0,
            lat0: 34.0,
            step: 0.01,
            nodata: Some("-9999"),
        },
        &vals_nd,
        &vals_i16,
    );
    let dem1 = GeoTiffDem::from_bytes(tif1).unwrap();
    // Pixel (2, 3) center is at lon = 91.0 + 3.5*0.01, lat = 34.0 - 2.5*0.01; interpolate halfway to (3, 4).
    let expected = 4_500.0 + 2.5 * 10.5 + 3.5 * 3.25;
    let got = dem1
        .sample_bilinear(34.0 - 3.0 * 0.01, 91.0 + 4.0 * 0.01)
        .unwrap()
        .unwrap();
    assert!(
        (got - expected).abs() < 1e-4,
        "strip f32: got {got}, expected {expected}"
    );
    // Corner (0, 0) is NoData; nearby sample falls back to valid neighbor rather than -9999.
    let near_nd = dem1
        .sample_bilinear(34.0 - 0.5 * 0.01, 91.0 + 0.5 * 0.01)
        .unwrap()
        .unwrap();
    assert!(near_nd > 4_400.0, "NoData leaked: {near_nd}");

    // 2. Tiled (4x4), Deflate, Float32, Predictor 3 (IEEE-754 byte-plane differencing)
    let tif2 = build_synthetic_dem_tiff(
        w,
        h,
        DemSpec {
            tiled: true,
            deflate: true,
            sample_fmt: 3,
            bps: 32,
            predictor: 3,
            epsg: 4326,
            lon0: 91.0,
            lat0: 34.0,
            step: 0.01,
            nodata: None,
        },
        &vals_f32,
        &vals_i16,
    );
    let dem2 = GeoTiffDem::from_bytes(tif2).unwrap();
    let got2 = dem2
        .sample_bilinear(34.0 - 3.0 * 0.01, 91.0 + 4.0 * 0.01)
        .unwrap()
        .unwrap();
    assert!(
        (got2 - expected).abs() < 1e-4,
        "tile f32 pred3: got {got2}, expected {expected}"
    );

    // 3. Tiled (4x4), Deflate, Int16, Predictor 2 (horizontal integer differencing)
    let tif3 = build_synthetic_dem_tiff(
        w,
        h,
        DemSpec {
            tiled: true,
            deflate: true,
            sample_fmt: 2,
            bps: 16,
            predictor: 2,
            epsg: 4326,
            lon0: 91.0,
            lat0: 34.0,
            step: 0.01,
            nodata: None,
        },
        &vals_f32,
        &vals_i16,
    );
    let dem3 = GeoTiffDem::from_bytes(tif3).unwrap();
    let got3 = dem3
        .sample_bilinear(34.0 - 2.5 * 0.01, 91.0 + 3.5 * 0.01)
        .unwrap()
        .unwrap();
    let expected_i16 = vals_i16[2 * w + 3] as f64;
    assert!(
        (got3 - expected_i16).abs() < 1e-4,
        "tile i16 pred2: got {got3}, expected {expected_i16}"
    );

    // 4. Strip, Uncompressed, Int16, Predictor 1
    let tif4 = build_synthetic_dem_tiff(
        w,
        h,
        DemSpec {
            tiled: false,
            deflate: false,
            sample_fmt: 2,
            bps: 16,
            predictor: 1,
            epsg: 4326,
            lon0: 91.0,
            lat0: 34.0,
            step: 0.01,
            nodata: None,
        },
        &vals_f32,
        &vals_i16,
    );
    let dem4 = GeoTiffDem::from_bytes(tif4).unwrap();
    let got4 = dem4
        .sample_bilinear(34.0 - 2.5 * 0.01, 91.0 + 3.5 * 0.01)
        .unwrap()
        .unwrap();
    assert!(
        (got4 - expected_i16).abs() < 1e-4,
        "strip i16 pred1: got {got4}, expected {expected_i16}"
    );
}

#[test]
fn adversarial_negative_cases_zero_side_effects() {
    let root = make_temp_dir("adversarial");
    let m_dir = root.join("master");
    let s_dir = root.join("secondary");
    fs::create_dir_all(&m_dir).unwrap();
    fs::create_dir_all(&s_dir).unwrap();

    let (m_tiff, m_xml) = write_synthetic_burst_files(
        &m_dir,
        "S1D",
        "IW1",
        "VV",
        "2026-10-19T11:50:24.000000",
        32,
        32,
        12,
    );
    let (s_tiff, s_xml) = write_synthetic_burst_files(
        &s_dir,
        "S1D",
        "IW1",
        "VV",
        "2026-10-31T11:50:24.000000",
        32,
        32,
        12,
    );

    // 1. Missing input file
    let out1 = root.join("out1");
    let req1 = BurstIfgRequest::new(
        m_dir.join("missing.tiff"),
        m_xml.clone(),
        s_tiff.clone(),
        s_xml.clone(),
        out1.clone(),
    );
    assert!(matches!(
        preflight_burst_pair(&req1),
        Err(BurstL2Error::InvalidRequest(_))
    ));
    assert!(!out1.exists());

    // 2. Subswath mismatch
    let s_iw2_dir = root.join("secondary_iw2");
    fs::create_dir_all(&s_iw2_dir).unwrap();
    let (s2_tiff, s2_xml) = write_synthetic_burst_files(
        &s_iw2_dir,
        "S1D",
        "IW2",
        "VV",
        "2026-10-31T11:50:24.000000",
        32,
        32,
        12,
    );
    let out2 = root.join("out2");
    let req2 = BurstIfgRequest::new(m_tiff.clone(), m_xml.clone(), s2_tiff, s2_xml, out2.clone());
    assert!(
        matches!(preflight_burst_pair(&req2), Err(BurstL2Error::IncompatiblePair { ref field, .. }) if field == "subswath")
    );
    assert!(!out2.exists());

    // 3. TIFF dimension mismatch vs XML
    let bad_dim_dir = root.join("bad_dim");
    fs::create_dir_all(&bad_dim_dir).unwrap();
    let bad_tiff = bad_dim_dir.join("bad.tiff");
    write_dummy_cint16_tiff(&bad_tiff, 16, 16);
    let out3 = root.join("out3");
    let req3 = BurstIfgRequest::new(
        bad_tiff,
        m_xml.clone(),
        s_tiff.clone(),
        s_xml.clone(),
        out3.clone(),
    );
    assert!(matches!(
        preflight_burst_pair(&req3),
        Err(BurstL2Error::InvalidRequest(_))
    ));
    assert!(!out3.exists());

    // 4. Orbit fewer than 8 state vectors
    let short_orb_dir = root.join("short_orb");
    fs::create_dir_all(&short_orb_dir).unwrap();
    let (so_tiff, so_xml) = write_synthetic_burst_files(
        &short_orb_dir,
        "S1D",
        "IW1",
        "VV",
        "2026-10-31T11:50:24.000000",
        32,
        32,
        5,
    );
    let out4 = root.join("out4");
    let req4 = BurstIfgRequest::new(m_tiff.clone(), m_xml.clone(), so_tiff, so_xml, out4.clone());
    assert!(matches!(
        preflight_burst_pair(&req4),
        Err(BurstL2Error::OrbitCoverageInsufficient { .. })
    ));
    assert!(!out4.exists());

    // 5a. Projected CRS DEM (EPSG:32645)
    let utm_dem_path = root.join("utm_dem.tif");
    let vals = vec![4800.0f32; 16];
    let ivals = vec![4800i16; 16];
    let utm_bytes = build_synthetic_dem_tiff(
        4,
        4,
        DemSpec {
            tiled: false,
            deflate: false,
            sample_fmt: 3,
            bps: 32,
            predictor: 1,
            epsg: 32645,
            lon0: 91.0,
            lat0: 34.0,
            step: 0.01,
            nodata: None,
        },
        &vals,
        &ivals,
    );
    fs::write(&utm_dem_path, utm_bytes).unwrap();
    let out5a = root.join("out5a");
    let mut req5a = BurstIfgRequest::new(
        m_tiff.clone(),
        m_xml.clone(),
        s_tiff.clone(),
        s_xml.clone(),
        out5a.clone(),
    );
    req5a.dem_path = Some(utm_dem_path);
    assert!(matches!(
        preflight_burst_pair(&req5a),
        Err(BurstL2Error::DemCrsUnsupported { .. })
    ));
    assert!(!out5a.exists());

    // 5b. Zero-overlap DEM
    let far_dem_path = root.join("far_dem.tif");
    let far_bytes = build_synthetic_dem_tiff(
        4,
        4,
        DemSpec {
            tiled: false,
            deflate: false,
            sample_fmt: 3,
            bps: 32,
            predictor: 1,
            epsg: 4326,
            lon0: 10.0,
            lat0: 10.0,
            step: 0.01,
            nodata: None,
        },
        &vals,
        &ivals,
    );
    fs::write(&far_dem_path, far_bytes).unwrap();
    let out5b = root.join("out5b");
    let mut req5b = BurstIfgRequest::new(
        m_tiff.clone(),
        m_xml.clone(),
        s_tiff.clone(),
        s_xml.clone(),
        out5b.clone(),
    );
    req5b.dem_path = Some(far_dem_path);
    assert!(matches!(
        preflight_burst_pair(&req5b),
        Err(BurstL2Error::DemNoOverlap { .. })
    ));
    assert!(!out5b.exists());

    // 6. Existing output_dir with overwrite=false (original content untouched byte-for-byte)
    let out6 = root.join("existing_out");
    fs::create_dir_all(&out6).unwrap();
    let sentinel = out6.join("keep.txt");
    fs::write(&sentinel, b"DO_NOT_TOUCH").unwrap();
    let req6 = BurstIfgRequest::new(m_tiff, m_xml, s_tiff, s_xml, out6.clone());
    assert!(matches!(
        run_single_burst_dinsar(&req6, None),
        Err(BurstL2Error::OutputAlreadyExists { .. })
    ));
    assert_eq!(fs::read(&sentinel).unwrap(), b"DO_NOT_TOUCH");

    let _ = fs::remove_dir_all(&root);
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn vec_norm(v: [f64; 3]) -> f64 {
    (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
}

fn make_synthetic_pair_meta(
    perp_baseline_m: f64,
    _def: f64,
    lines: usize,
    samples: usize,
) -> (BurstPhysicsMeta, BurstPhysicsMeta) {
    let t_m = UtcTimestamp::parse("2026-10-19T11:50:24.000000").unwrap();
    let t_s = UtcTimestamp::parse("2026-10-31T11:50:24.000000").unwrap();
    let r_orb = 7_071_000.0;
    let omega = 0.001_061_3;
    let incl = 98.18_f64.to_radians();
    let phi_c = 33.6_f64.to_radians();
    let t_offset = phi_c / omega;

    let build_orbits = |t_base: UtcTimestamp, shift_x: f64| -> Vec<OrbitStateVector> {
        (-8..=8)
            .map(|i| {
                let dt = (i as f64) * 10.0;
                let (mut pos, vel, _) = analytic_leo_state(t_offset + dt, r_orb, omega, incl);
                pos[0] += shift_x;
                OrbitStateVector {
                    time: t_base.add_seconds(dt).unwrap(),
                    pos,
                    vel,
                }
            })
            .collect()
    };

    let m_orbits = build_orbits(t_m, 0.0);
    let s_orbits = build_orbits(t_s, perp_baseline_m);

    let m_orb_i = OrbitInterpolator::new(m_orbits.clone(), "synthetic").unwrap();
    let dt_az = 2.055_556_3e-3;
    let fs = 64_345_238.125;
    let tau0 = 5.330_246_6e-3;
    let fc = 5.405_000_454e9;

    // Build geolocation grid from exact right-looking zero-Doppler points.
    let sv0 = m_orb_i
        .evaluate_offset(t_m, 0.5 * (lines as f64) * dt_az)
        .unwrap();
    let u_r = normalize3(sv0.pos);
    let u_v = normalize3(sv0.vel);
    let u_right = normalize3(cross3(u_v, u_r));

    let make_geogrid = |t_base: UtcTimestamp| -> GeoGridTable {
        let mut pts = Vec::new();
        for &l in &[0.0, (lines - 1) as f64] {
            for &s in &[0.0, (samples / 2) as f64, (samples - 1) as f64] {
                let r_m = 0.5 * C_LIGHT * (tau0 + s / fs);
                let sv = m_orb_i.evaluate_offset(t_m, l * dt_az).unwrap();
                let h_est = 5_100.0;
                let r_earth = 6_371_000.0 + h_est;
                let cos_beta = ((r_orb * r_orb + r_m * r_m - r_earth * r_earth)
                    / (2.0 * r_orb * r_m))
                    .clamp(-1.0, 1.0);
                let sin_beta = (1.0 - cos_beta * cos_beta).max(0.0).sqrt();
                let p_g = [
                    sv.pos[0] + r_m * (-cos_beta * u_r[0] + sin_beta * u_right[0]),
                    sv.pos[1] + r_m * (-cos_beta * u_r[1] + sin_beta * u_right[1]),
                    sv.pos[2] + r_m * (-cos_beta * u_r[2] + sin_beta * u_right[2]),
                ];
                let (lat, lon, h) = ecef_to_llh(p_g);
                pts.push(GeoGridPoint {
                    product_line: l,
                    local_line: l,
                    pixel: s,
                    azimuth_time: t_base.add_seconds(l * dt_az).unwrap(),
                    slant_range_time: tau0 + s / fs,
                    lat_deg: lat,
                    lon_deg: lon,
                    height_m: h,
                    incidence_angle_deg: 34.4,
                });
            }
        }
        GeoGridTable::from_points(pts).unwrap()
    };

    let build_meta = |id: &str, t_base: UtcTimestamp, orb: Vec<OrbitStateVector>, abs_orb: u32| {
        BurstPhysicsMeta {
            burst_id: id.to_string(),
            relative_burst_id: Some(305203),
            burst_index: 0,
            platform: Platform::S1D,
            subswath: Subswath::IW1,
            polarization: Polarization::VV,
            pass_direction: PassDirection::Ascending,
            absolute_orbit: abs_orb,
            lines_per_burst: lines,
            samples_per_burst: samples,
            burst_start_time: t_base,
            azimuth_time_interval: dt_az,
            slant_range_time: tau0,
            range_sampling_rate: fs,
            radar_frequency: fc,
            azimuth_steering_rate_deg_s: 1.590_368_8,
            first_valid_sample: vec![0; lines],
            last_valid_sample: vec![(samples - 1) as i32; lines],
            orbit_vectors: orb,
            orbit_source: "synthetic".to_string(),
            fm_rates: vec![AzimuthFmRate {
                azimuth_time: t_base,
                t0: tau0,
                coeffs: vec![-2_265.0, 4.5e5],
            }],
            dc_estimates: vec![DcEstimate {
                azimuth_time: t_base,
                t0: tau0,
                data_poly: vec![-15.0],
                geometry_poly: vec![0.0],
            }],
            geogrid: make_geogrid(t_base),
        }
    };

    (
        build_meta("M", t_m, m_orbits, 5084),
        build_meta("S", t_s, s_orbits, 5259),
    )
}

fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn normalize3(v: [f64; 3]) -> [f64; 3] {
    let n = vec_norm(v);
    [v[0] / n, v[1] / n, v[2] / n]
}

fn write_dummy_cint16_tiff(path: &Path, width: u32, height: u32) {
    let spec = MeasurementTiffSpec::new(width, height);
    let f = File::create(path).unwrap();
    let mut w = MeasurementTiffWriter::new(BufWriter::new(f), &spec).unwrap();
    let row = vec![0u8; (width as usize) * 4];
    for _ in 0..height {
        w.write_row(&row).unwrap();
    }
    let _ = w.finish().unwrap();
}

#[allow(clippy::too_many_arguments)]
fn write_synthetic_burst_files(
    dir: &Path,
    mission: &str,
    swath: &str,
    pol: &str,
    start_iso: &str,
    lines: usize,
    samples: usize,
    n_orbits: usize,
) -> (PathBuf, PathBuf) {
    let tiff_path = dir.join("burst.tiff");
    let xml_path = dir.join("burst.xml");
    write_dummy_cint16_tiff(&tiff_path, samples as u32, lines as u32);

    let t0 = UtcTimestamp::parse(start_iso).unwrap();
    let mut orb_xml = String::new();
    for i in 0..n_orbits {
        let dt = ((i as isize) - (n_orbits as isize / 2)) as f64 * 10.0;
        let t = t0.add_seconds(dt).unwrap();
        orb_xml.push_str(&format!(
            "<orbit><time>{}</time><position><x>168800</x><y>6243100</y><z>3318600</z></position><velocity><x>1570</x><y>-3530</y><z>6540</z></velocity></orbit>",
            t.format_iso_micros()
        ));
    }
    let fvs = vec!["0"; lines].join(" ");
    let lvs = vec![(samples - 1).to_string(); lines].join(" ");
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<product>
  <adsHeader>
    <missionId>{mission}</missionId>
    <swath>{swath}</swath>
    <polarisation>{pol}</polarisation>
    <absoluteOrbitNumber>5084</absoluteOrbitNumber>
  </adsHeader>
  <generalAnnotation>
    <productInformation>
      <pass>Ascending</pass>
      <rangeSamplingRate>64345238.125</rangeSamplingRate>
      <radarFrequency>5405000454.334</radarFrequency>
      <azimuthSteeringRate>1.590368784</azimuthSteeringRate>
    </productInformation>
    <orbitList>{orb_xml}</orbitList>
    <azimuthFmRateList>
      <azimuthFmRate>
        <azimuthTime>{start_iso}</azimuthTime>
        <t0>0.0053302466</t0>
        <azimuthFmRatePolynomial>-2333.2 450932.0</azimuthFmRatePolynomial>
      </azimuthFmRate>
    </azimuthFmRateList>
  </generalAnnotation>
  <imageAnnotation>
    <imageInformation>
      <slantRangeTime>0.0053302466</slantRangeTime>
      <azimuthTimeInterval>0.0020555563</azimuthTimeInterval>
    </imageInformation>
  </imageAnnotation>
  <swathTiming>
    <linesPerBurst>{lines}</linesPerBurst>
    <samplesPerBurst>{samples}</samplesPerBurst>
    <burstList count="1">
      <burst>
        <azimuthTime>{start_iso}</azimuthTime>
        <burstId>305203</burstId>
        <firstValidSample>{fvs}</firstValidSample>
        <lastValidSample>{lvs}</lastValidSample>
      </burst>
    </burstList>
  </swathTiming>
  <dopplerCentroid>
    <dcEstimateList>
      <dcEstimate>
        <azimuthTime>{start_iso}</azimuthTime>
        <t0>0.0053385</t0>
        <dataDcPolynomial>-15.0</dataDcPolynomial>
        <geometryDcPolynomial>0.0</geometryDcPolynomial>
      </dcEstimate>
    </dcEstimateList>
  </dopplerCentroid>
  <geolocationGrid>
    <geolocationGridPointList>
      <geolocationGridPoint><line>0</line><pixel>0</pixel><azimuthTime>{start_iso}</azimuthTime><slantRangeTime>0.00533</slantRangeTime><latitude>33.5</latitude><longitude>91.2</longitude><height>5000.0</height><incidenceAngle>34.0</incidenceAngle></geolocationGridPoint>
      <geolocationGridPoint><line>0</line><pixel>{last_s}</pixel><azimuthTime>{start_iso}</azimuthTime><slantRangeTime>0.00566</slantRangeTime><latitude>33.5</latitude><longitude>92.0</longitude><height>5000.0</height><incidenceAngle>35.0</incidenceAngle></geolocationGridPoint>
      <geolocationGridPoint><line>{last_l}</line><pixel>0</pixel><azimuthTime>{start_iso}</azimuthTime><slantRangeTime>0.00533</slantRangeTime><latitude>33.8</latitude><longitude>91.2</longitude><height>5000.0</height><incidenceAngle>34.0</incidenceAngle></geolocationGridPoint>
      <geolocationGridPoint><line>{last_l}</line><pixel>{last_s}</pixel><azimuthTime>{start_iso}</azimuthTime><slantRangeTime>0.00566</slantRangeTime><latitude>33.8</latitude><longitude>92.0</longitude><height>5000.0</height><incidenceAngle>35.0</incidenceAngle></geolocationGridPoint>
    </geolocationGridPointList>
  </geolocationGrid>
</product>"#,
        last_l = lines - 1,
        last_s = samples - 1
    );
    fs::write(&xml_path, xml).unwrap();
    (tiff_path, xml_path)
}

#[derive(Clone, Copy)]
struct DemSpec<'a> {
    tiled: bool,
    deflate: bool,
    sample_fmt: u16,
    bps: u16,
    predictor: u16,
    epsg: u16,
    lon0: f64,
    lat0: f64,
    step: f64,
    nodata: Option<&'a str>,
}

fn build_synthetic_dem_tiff(
    width: usize,
    height: usize,
    spec: DemSpec<'_>,
    f32_vals: &[f32],
    i16_vals: &[i16],
) -> Vec<u8> {
    let bps_bytes = (spec.bps / 8) as usize;
    let encode_block = |bw: usize, bh: usize, r0: usize, c0: usize| -> Vec<u8> {
        let mut raw = Vec::with_capacity(bw * bh * bps_bytes);
        for rr in 0..bh {
            let r = r0 + rr;
            let row_start = raw.len();
            if spec.predictor == 3 && spec.sample_fmt == 3 && spec.bps == 32 {
                // Float32 LE -> split into MSB-first byte planes, then horizontal diff.
                let mut plane_buf = vec![0u8; bw * 4];
                for cc in 0..bw {
                    let v = f32_vals[r * width + c0 + cc];
                    let be = v.to_be_bytes();
                    for b in 0..4 {
                        plane_buf[b * bw + cc] = be[b];
                    }
                }
                for i in (1..plane_buf.len()).rev() {
                    plane_buf[i] = plane_buf[i].wrapping_sub(plane_buf[i - 1]);
                }
                raw.extend_from_slice(&plane_buf);
            } else if spec.predictor == 2 && spec.sample_fmt == 2 && spec.bps == 16 {
                let mut prev: u16 = 0;
                for cc in 0..bw {
                    let v = i16_vals[r * width + c0 + cc] as u16;
                    let diff = v.wrapping_sub(prev);
                    prev = v;
                    raw.extend_from_slice(&diff.to_le_bytes());
                }
            } else if spec.sample_fmt == 3 && spec.bps == 32 {
                for cc in 0..bw {
                    let v = f32_vals[r * width + c0 + cc];
                    raw.extend_from_slice(&v.to_le_bytes());
                }
            } else {
                for cc in 0..bw {
                    let v = i16_vals[r * width + c0 + cc];
                    raw.extend_from_slice(&v.to_le_bytes());
                }
            }
            let _ = row_start;
        }
        if spec.deflate {
            let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
            enc.write_all(&raw).unwrap();
            enc.finish().unwrap()
        } else {
            raw
        }
    };

    let mut blocks = Vec::new();
    let (tw, th) = if spec.tiled {
        (4usize, 4usize)
    } else {
        (width, height)
    };
    if spec.tiled {
        for tr in 0..height.div_ceil(th) {
            for tc in 0..width.div_ceil(tw) {
                blocks.push(encode_block(tw, th, tr * th, tc * tw));
            }
        }
    } else {
        blocks.push(encode_block(width, height, 0, 0));
    }

    let model_type = if spec.epsg == 4326 { 2u16 } else { 1u16 };
    let crs_key = if spec.epsg == 4326 { 2048u16 } else { 3072u16 };
    let geokeys: Vec<u16> = vec![
        1, 1, 0, 3, 1024, 0, 1, model_type, 1025, 0, 1, 1, crs_key, 0, 1, spec.epsg,
    ];
    let scale = [spec.step, spec.step, 0.0];
    let tie = [0.0, 0.0, 0.0, spec.lon0, spec.lat0, 0.0];

    let mut buf = Vec::new();
    buf.extend_from_slice(b"II");
    buf.extend_from_slice(&42u16.to_le_bytes());
    buf.extend_from_slice(&8u32.to_le_bytes());

    let mut entries: Vec<(u16, u16, u32, [u8; 4])> = Vec::new();
    let nd_bytes = spec.nodata.map(|s| format!("{s}\0").into_bytes());
    let num_entries = 13u16 + u16::from(spec.tiled) + u16::from(nd_bytes.is_some());
    let ifd_size = 2 + (num_entries as usize) * 12 + 4;
    let mut payload = Vec::new();
    let payload_base = 8 + ifd_size;
    let alloc = |p: &mut Vec<u8>, bytes: &[u8]| -> u32 {
        let off = payload_base + p.len();
        p.extend_from_slice(bytes);
        off as u32
    };

    let scale_bytes: Vec<u8> = scale.iter().flat_map(|v| v.to_le_bytes()).collect();
    let tie_bytes: Vec<u8> = tie.iter().flat_map(|v| v.to_le_bytes()).collect();
    let gk_bytes: Vec<u8> = geokeys.iter().flat_map(|v| v.to_le_bytes()).collect();
    let scale_off = alloc(&mut payload, &scale_bytes);
    let tie_off = alloc(&mut payload, &tie_bytes);
    let gk_off = alloc(&mut payload, &gk_bytes);
    let nd_off = nd_bytes.as_ref().map(|b| (b.len(), alloc(&mut payload, b)));

    let mut block_offs = Vec::new();
    let mut block_cnts = Vec::new();
    let blocks_data_start = payload_base
        + payload.len()
        + if blocks.len() > 1 {
            blocks.len() * 8
        } else {
            0
        };
    let mut cur = blocks_data_start;
    for b in &blocks {
        block_offs.push(cur as u32);
        block_cnts.push(b.len() as u32);
        cur += b.len();
    }
    let (offs_val, cnts_val) = if blocks.len() == 1 {
        (block_offs[0], block_cnts[0])
    } else {
        let ob: Vec<u8> = block_offs.iter().flat_map(|v| v.to_le_bytes()).collect();
        let cb: Vec<u8> = block_cnts.iter().flat_map(|v| v.to_le_bytes()).collect();
        (alloc(&mut payload, &ob), alloc(&mut payload, &cb))
    };

    entries.push((256, 4, 1, (width as u32).to_le_bytes()));
    entries.push((257, 4, 1, (height as u32).to_le_bytes()));
    entries.push((258, 3, 1, (spec.bps as u32).to_le_bytes()));
    entries.push((
        259,
        3,
        1,
        (if spec.deflate { 8u32 } else { 1u32 }).to_le_bytes(),
    ));
    entries.push((277, 3, 1, 1u32.to_le_bytes()));
    entries.push((317, 3, 1, (spec.predictor as u32).to_le_bytes()));
    if spec.tiled {
        entries.push((322, 4, 1, (tw as u32).to_le_bytes()));
        entries.push((323, 4, 1, (th as u32).to_le_bytes()));
        entries.push((324, 4, blocks.len() as u32, offs_val.to_le_bytes()));
        entries.push((325, 4, blocks.len() as u32, cnts_val.to_le_bytes()));
    } else {
        entries.push((273, 4, blocks.len() as u32, offs_val.to_le_bytes()));
        entries.push((278, 4, 1, (height as u32).to_le_bytes()));
        entries.push((279, 4, blocks.len() as u32, cnts_val.to_le_bytes()));
    }
    entries.push((339, 3, 1, (spec.sample_fmt as u32).to_le_bytes()));
    entries.push((33_550, 12, 3, scale_off.to_le_bytes()));
    entries.push((33_922, 12, 6, tie_off.to_le_bytes()));
    entries.push((34_735, 3, geokeys.len() as u32, gk_off.to_le_bytes()));
    if let Some((len, off)) = nd_off {
        let val = if len <= 4 {
            let mut arr = [0u8; 4];
            let src = nd_bytes.as_ref().unwrap();
            arr[..len].copy_from_slice(src);
            arr
        } else {
            off.to_le_bytes()
        };
        entries.push((42_113, 2, len as u32, val));
    }
    entries.sort_by_key(|e| e.0);
    assert_eq!(entries.len(), num_entries as usize);

    buf.extend_from_slice(&num_entries.to_le_bytes());
    for (tag, typ, cnt, val) in entries {
        buf.extend_from_slice(&tag.to_le_bytes());
        buf.extend_from_slice(&typ.to_le_bytes());
        buf.extend_from_slice(&cnt.to_le_bytes());
        buf.extend_from_slice(&val);
    }
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&payload);
    for b in blocks {
        buf.extend_from_slice(&b);
    }
    buf
}

#[test]
fn tops_ramp_esa_tn14_0025_nonconstant_polynomial_benchmark() {
    // Independent check with non-constant quadratic K_a(tau) and quadratic f_dc(tau)
    // featuring a large 40 Hz Doppler centroid variation across the swath.
    let samples = 2001usize;
    let lines = 100usize;
    let dt_az = 2.0e-3;
    let eta_c = 0.5 * ((lines - 1) as f64) * dt_az;
    let tau0 = 5.33e-3;
    let fs = 5.0e7;
    let k_s = 7_600.0;
    let fm_t0 = 5.33e-3;
    let dc_t0 = 5.34e-3;
    // Negative ESA XML FM rate polynomial K_a(tau) < 0.
    let fm_coeffs = [-2_300.0, 4.0e5, -5.0e7];
    // Steep Doppler centroid slope across swath (~40 Hz from near to far).
    let dc_coeffs = [-20.0, 1.0e6, 2.0e8];

    let ramp = TopsRampParams::from_polynomials(
        k_s,
        eta_c,
        dt_az,
        tau0,
        fs,
        samples,
        fm_t0,
        fm_coeffs.to_vec(),
        dc_t0,
        dc_coeffs.to_vec(),
    )
    .unwrap();

    let eval_p = |c: &[f64], x: f64| c[0] + c[1] * x + c[2] * x * x;
    let tau_ref = tau0 + 0.5 * ((samples - 1) as f64) / fs;
    assert!((ramp.tau_ref - tau_ref).abs() < 1e-15);

    let ka_ref_signed = eval_p(&fm_coeffs, tau_ref - fm_t0);
    assert!(ka_ref_signed < 0.0);
    let fdc_ref = eval_p(&dc_coeffs, tau_ref - dc_t0);

    for &s in &[0usize, 333, 1000, 1777, 2000] {
        let tau = tau0 + (s as f64) / fs;
        let ka_signed = eval_p(&fm_coeffs, tau - fm_t0);
        let fdc = eval_p(&dc_coeffs, tau - dc_t0);
        // Independently derived from signed K_a < 0:
        // eta_ref(tau) = eta_c + (-f_dc(tau)/K_a(tau) - (-f_dc(tau_ref)/K_a(tau_ref)))
        let eta_ref_exp = eta_c + (-fdc / ka_signed + fdc_ref / ka_ref_signed);
        let kt_exp = (ka_signed * k_s) / (ka_signed - k_s);
        assert!(kt_exp > 0.0);

        assert!(
            (ramp.eta_ref_per_sample[s] - eta_ref_exp).abs() < 1e-14,
            "eta_ref sign/value mismatch at s={s}: got {}, expected {eta_ref_exp}",
            ramp.eta_ref_per_sample[s]
        );
        assert!((ramp.k_t_per_sample[s] - kt_exp).abs() < 1e-10);
        assert!((ramp.f_dc_per_sample[s] - fdc).abs() < 1e-12);

        let line = 42.3;
        let d_eta = line * dt_az - eta_ref_exp;
        let phi_exp = PI * kt_exp * d_eta * d_eta + 2.0 * PI * fdc * d_eta;
        let phi_got = ramp.phi_ramp_continuous(line, s as f64).unwrap();
        assert!((phi_got - phi_exp).abs() < 1e-11);
        let phi_grid_exp = {
            let de = 42.0 * dt_az - eta_ref_exp;
            PI * kt_exp * de * de + 2.0 * PI * fdc * de
        };
        assert!((ramp.phi_ramp_grid(42, s) - phi_grid_exp).abs() < 1e-11);
    }

    // Also verify zero-FM-rate fails closed without panic.
    assert!(TopsRampParams::from_polynomials(
        k_s,
        eta_c,
        dt_az,
        tau0,
        fs,
        samples,
        fm_t0,
        vec![0.0],
        dc_t0,
        vec![0.0],
    )
    .is_err());
}

#[test]
fn tiff_out_roundtrip_none_and_gcps_exact() {
    let dir = make_temp_dir("tiff_out");
    let width = 11usize;
    let height = 20usize; // > 16 rows so multiple strips are written
    let pixels: Vec<f32> = (0..height * width)
        .map(|i| {
            if i == 5 {
                f32::NAN
            } else {
                (i as f32) * 0.25 - 10.0
            }
        })
        .collect();

    // 1. None (pure radar-grid Float32 TIFF; verifies B-3 StripOffsets fix).
    let p_none = dir.join("radar_only.tif");
    insar_burst_l2::write_float32_geotiff(&p_none, width, height, &pixels, None).unwrap();
    let b_none = fs::read(&p_none).unwrap();
    let (tags_none, read_none) = read_back_f32_tiff(&b_none);
    assert!(!tags_none.contains(&33_550));
    assert!(!tags_none.contains(&33_922));
    assert!(tags_none.contains(&42_113));
    assert_eq!(read_none.len(), pixels.len());
    for (i, (&got, &exp)) in read_none.iter().zip(pixels.iter()).enumerate() {
        if exp.is_nan() {
            assert!(got.is_nan(), "expected NaN at {i}");
        } else {
            assert_eq!(got.to_bits(), exp.to_bits(), "pixel mismatch at {i}");
        }
    }

    // 2. Some(&gcps) (verifies M-5: multi-point ModelTiepointTag, NO bogus tag 33550).
    let gcps = [
        insar_burst_l2::GeoGcp {
            pixel: 0.0,
            line: 0.0,
            lon_deg: 91.2,
            lat_deg: 33.5,
            height_m: 5000.0,
        },
        insar_burst_l2::GeoGcp {
            pixel: 10.0,
            line: 19.0,
            lon_deg: 92.1,
            lat_deg: 33.8,
            height_m: 5100.0,
        },
    ];
    let p_gcp = dir.join("radar_gcps.tif");
    insar_burst_l2::write_float32_geotiff(&p_gcp, width, height, &pixels, Some(&gcps)).unwrap();
    let b_gcp = fs::read(&p_gcp).unwrap();
    let (tags_gcp, read_gcp) = read_back_f32_tiff(&b_gcp);
    assert!(
        !tags_gcp.contains(&33_550),
        "must not emit bogus North-up scale tag"
    );
    assert!(tags_gcp.contains(&33_922));
    assert!(tags_gcp.contains(&34_735));
    assert!(tags_gcp.contains(&34_737));
    assert_eq!(read_gcp.len(), pixels.len());
    for (&got, &exp) in read_gcp.iter().zip(pixels.iter()) {
        if exp.is_nan() {
            assert!(got.is_nan());
        } else {
            assert_eq!(got.to_bits(), exp.to_bits());
        }
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn dem_reader_hardening_endian_pixelispoint_bomb_and_corrupt_error() {
    // 1. BigEndian (MM) + non-4-byte-aligned width (5x5) + PixelIsPoint + NUL-terminated GDAL_NODATA
    let w = 5usize;
    let h = 5usize;
    let vals: Vec<f32> = (0..h)
        .flat_map(|r| (0..w).map(move |c| 4800.0 + (r as f32) * 2.0 + (c as f32) * 0.5))
        .collect();
    let be_tif = build_dem_tiff_custom(w, h, true, 2, false, None, Some("-9999\0GARBAGE"), &vals);
    let dem_be = GeoTiffDem::from_bytes(be_tif).unwrap();
    // PixelIsPoint: pixel (2, 3) center is at (lon0 + 2*step, lat0 - 3*step).
    let got = dem_be
        .sample_bilinear(34.0 - 3.0 * 0.01, 91.0 + 2.0 * 0.01)
        .unwrap()
        .unwrap();
    let exp = 4800.0 + 3.0 * 2.0 + 2.0 * 0.5;
    assert!(
        (got - exp).abs() < 1e-4,
        "BE PixelIsPoint: got {got}, expected {exp}"
    );

    // 2. Zlib bomb: tiny compressed stream that expands beyond expected_bytes.
    let mut bomb_raw = vec![0u8; 256 * 1024];
    bomb_raw[0] = 42;
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::best());
    enc.write_all(&bomb_raw).unwrap();
    let bomb_comp = enc.finish().unwrap();
    let bomb_tif = build_dem_tiff_custom(4, 4, false, 1, true, Some(&bomb_comp), None, &vals[..16]);
    let dem_bomb = GeoTiffDem::from_bytes(bomb_tif).unwrap();
    assert!(
        matches!(
            dem_bomb.sample_bilinear(34.0 - 0.01, 91.0 + 0.01),
            Err(BurstL2Error::DemDecode(_))
        ),
        "Zlib bomb must fail with DemDecode, not Ok(None)"
    );

    // 3. Corrupt Deflate block must propagate Err(DemDecode), never Ok(None).
    let corrupt_tif = build_dem_tiff_custom(
        4,
        4,
        false,
        1,
        true,
        Some(&[0xDE, 0xAD, 0xBE, 0xEF]),
        None,
        &vals[..16],
    );
    let dem_corrupt = GeoTiffDem::from_bytes(corrupt_tif).unwrap();
    assert!(
        matches!(
            dem_corrupt.sample_bilinear(34.0 - 0.01, 91.0 + 0.01),
            Err(BurstL2Error::DemDecode(_))
        ),
        "corrupt Deflate block must propagate DemDecode error"
    );

    // 4. Oversized tile dimension (> MAX_DEM_BLOCK_BYTES) rejected at header open.
    let mut huge_hdr = build_dem_tiff_custom(4, 4, false, 1, false, None, None, &vals[..16]);
    // Overwrite ImageWidth=16384 and ImageLength=16384 (16384*16384*4 = 1 GiB >> 32 MiB).
    let ifd_pos = 8usize;
    let cnt = u16::from_le_bytes([huge_hdr[ifd_pos], huge_hdr[ifd_pos + 1]]) as usize;
    for i in 0..cnt {
        let base = ifd_pos + 2 + i * 12;
        let tag = u16::from_le_bytes([huge_hdr[base], huge_hdr[base + 1]]);
        if tag == 256 || tag == 257 {
            huge_hdr[base + 8..base + 12].copy_from_slice(&16_384u32.to_le_bytes());
        }
    }
    assert!(matches!(
        GeoTiffDem::from_bytes(huge_hdr),
        Err(BurstL2Error::DemDecode(_))
    ));
}

#[test]
fn end_to_end_synthetic_burst_flattening_and_full_res_rslc() {
    let root = make_temp_dir("e2e_synth");
    // Odd dimensions with multilook (10 rg x 2 az) leave 1 trailing row & 7 trailing cols!
    let lines = 35usize;
    let samples = 37usize;
    let (m_meta, s_meta) = make_synthetic_pair_meta(0.0, 0.0, lines, samples);
    let m_orb = m_meta.build_orbit_interpolator().unwrap();
    let s_orb = s_meta.build_orbit_interpolator().unwrap();

    // Write valid constant-phase synthetic CInt16 master & secondary bursts (same zero-baseline
    // orbit with a known uniform phase offset of +0.8 rad so M * conj(S) = +0.8 rad).
    let m_dir = root.join("m");
    let s_dir = root.join("s");
    fs::create_dir_all(&m_dir).unwrap();
    fs::create_dir_all(&s_dir).unwrap();
    let m_tiff = m_dir.join("master.tiff");
    let s_tiff = s_dir.join("secondary.tiff");
    let m_xml = m_dir.join("master.xml");
    let s_xml = s_dir.join("secondary.xml");
    let phase_off = 0.8f64;

    let write_slc = |p: &Path, amp: f64, ph: f64| {
        let spec = MeasurementTiffSpec::new(samples as u32, lines as u32);
        let f = File::create(p).unwrap();
        let mut w = MeasurementTiffWriter::new(BufWriter::new(f), &spec).unwrap();
        let re = (amp * ph.cos()).round() as i16;
        let im = (amp * ph.sin()).round() as i16;
        let mut row = Vec::with_capacity(samples * 4);
        for _ in 0..samples {
            row.extend_from_slice(&re.to_le_bytes());
            row.extend_from_slice(&im.to_le_bytes());
        }
        for _ in 0..lines {
            w.write_row(&row).unwrap();
        }
        let _ = w.finish().unwrap();
    };
    let s_ramp = TopsRampParams::from_meta(&s_meta, &s_orb).unwrap();
    // Both master and secondary carry the TOPS ramp; secondary also carries -phase_off so
    // M * conj(S_flat) = +phase_off across every valid pixel.
    let write_ramped_slc = |p: &Path, amp: f64, ph_offset: f64| {
        let spec = MeasurementTiffSpec::new(samples as u32, lines as u32);
        let f = File::create(p).unwrap();
        let mut w = MeasurementTiffWriter::new(BufWriter::new(f), &spec).unwrap();
        for l in 0..lines {
            let mut row = Vec::with_capacity(samples * 4);
            for s in 0..samples {
                let phi = s_ramp.phi_ramp_grid(l, s) + ph_offset;
                let re = (amp * phi.cos()).round() as i16;
                let im = (amp * phi.sin()).round() as i16;
                row.extend_from_slice(&re.to_le_bytes());
                row.extend_from_slice(&im.to_le_bytes());
            }
            w.write_row(&row).unwrap();
        }
        let _ = w.finish().unwrap();
    };
    write_ramped_slc(&m_tiff, 1000.0, 0.0);
    write_ramped_slc(&s_tiff, 1000.0, -phase_off);
    let _ = (&m_orb, write_slc);

    // Build XML files from our synthetic geogrid & orbits.
    write_meta_xml(&m_xml, &m_meta);
    write_meta_xml(&s_xml, &s_meta);

    let out_dir = root.join("ifg_out");
    let rslc_dir = root.join("rslc_out");
    let mut req = BurstIfgRequest::new(m_tiff, m_xml, s_tiff, s_xml, out_dir.clone());
    req.rslc_output_dir = Some(rslc_dir.clone());
    req.write_rslc = true;
    req.allow_zero_temporal_baseline = true;
    req.multilook_range = 10;
    req.multilook_azimuth = 2;

    let res = run_single_burst_dinsar(&req, None).unwrap();
    assert!(
        res.qc_report.mean_coherence > 0.999,
        "mean_coherence={} valid_ratio={} off=({}, {})",
        res.qc_report.mean_coherence,
        res.qc_report.valid_pixel_ratio,
        res.qc_report.mean_range_offset_px,
        res.qc_report.mean_azimuth_offset_px
    );
    assert_eq!(res.qc_report.output_shape, [17, 3]);

    // Check wrapped phase recovers +0.8 rad cleanly.
    let wp_bytes = fs::read(&res.wrapped_phase_tif).unwrap();
    let (wp_tags, wp_vals) = read_back_f32_tiff(&wp_bytes);
    assert!(!wp_tags.contains(&33_550));
    assert!(wp_tags.contains(&33_922));
    for v in wp_vals {
        if v.is_finite() {
            assert!((v as f64 - phase_off).abs() < 0.02, "unexpected phase {v}");
        }
    }

    // Verify full-res RSLC includes trailing row (l=30) and trailing cols (s=30..32) inside 8-tap stencil margin!
    let rslc_path = res.rslc_tif.unwrap();
    let mut rdr = insar_s1_safe::tiff_io::TiffReader::open(&rslc_path).unwrap();
    let mut buf = vec![0u8; rdr.row_byte_len()];
    let mut row_idx = 0usize;
    let mut saw_trailing_col_valid = false;
    let mut saw_trailing_row_valid = false;
    while rdr.read_next_row(&mut buf).unwrap() {
        for col in 0..samples {
            let re = i16::from_le_bytes([buf[col * 4], buf[col * 4 + 1]]);
            let im = i16::from_le_bytes([buf[col * 4 + 2], buf[col * 4 + 3]]);
            let valid = !(re == -32768 && im == -32768);
            if valid && col >= 30 && (10..=25).contains(&row_idx) {
                saw_trailing_col_valid = true;
            }
            if valid && row_idx >= 30 && (10..=25).contains(&col) {
                saw_trailing_row_valid = true;
            }
        }
        row_idx += 1;
    }
    assert_eq!(row_idx, lines);
    assert!(
        saw_trailing_col_valid,
        "trailing columns beyond multilook width must be valid in rslc.tif"
    );
    assert!(
        saw_trailing_row_valid,
        "trailing rows beyond multilook height must be valid in rslc.tif"
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn extra_security_and_validation_guards() {
    let root = make_temp_dir("extra_guards");
    let m_dir = root.join("m");
    let s_dir = root.join("s");
    fs::create_dir_all(&m_dir).unwrap();
    fs::create_dir_all(&s_dir).unwrap();
    let (m_tiff, m_xml) = write_synthetic_burst_files(
        &m_dir,
        "S1D",
        "IW1",
        "VV",
        "2026-10-19T11:50:24.000000",
        32,
        32,
        12,
    );
    let (s_tiff, s_xml) = write_synthetic_burst_files(
        &s_dir,
        "S1D",
        "IW1",
        "VV",
        "2026-10-31T11:50:24.000000",
        32,
        32,
        12,
    );

    // 1. Cross-platform .EOF mismatch (S1A EOF applied to S1D burst).
    let eof_path = root.join("s1a.EOF");
    let t0 = UtcTimestamp::parse("2026-10-19T11:50:24.000000").unwrap();
    let mut osv_xml = String::new();
    for i in -5..=5 {
        let t = t0.add_seconds((i as f64) * 10.0).unwrap();
        osv_xml.push_str(&format!(
            "<OSV><UTC>UTC={}</UTC><X>168800</X><Y>6243100</Y><Z>3318600</Z><VX>1570</VX><VY>-3530</VY><VZ>6540</VZ></OSV>",
            t.format_iso_micros()
        ));
    }
    let eof_xml = format!(
        "<Earth_Explorer_File><Earth_Explorer_Header><Fixed_Header><Mission>Sentinel-1A</Mission></Fixed_Header></Earth_Explorer_Header><Data_Block><List_of_OSVs>{osv_xml}</List_of_OSVs></Data_Block></Earth_Explorer_File>"
    );
    fs::write(&eof_path, eof_xml).unwrap();
    let mut req_eof = BurstIfgRequest::new(
        m_tiff.clone(),
        m_xml.clone(),
        s_tiff.clone(),
        s_xml.clone(),
        root.join("out_eof"),
    );
    req_eof.master_eof = Some(eof_path.clone());
    assert!(
        matches!(preflight_burst_pair(&req_eof), Err(BurstL2Error::IncompatiblePair { ref field, .. }) if field == "master_eof_mission")
    );

    // 2. output_dir overlapping input EOF/DEM directory rejected.
    let mut req_ov = BurstIfgRequest::new(
        m_tiff.clone(),
        m_xml.clone(),
        s_tiff.clone(),
        s_xml.clone(),
        root.clone(),
    );
    req_ov.overwrite = true;
    req_ov.master_eof = Some(eof_path);
    assert!(matches!(
        preflight_burst_pair(&req_ov),
        Err(BurstL2Error::InvalidRequest(_))
    ));

    // 3. rslc_output_dir == output_dir rejected.
    let same_dir = root.join("same_out");
    let mut req_same = BurstIfgRequest::new(
        m_tiff.clone(),
        m_xml.clone(),
        s_tiff.clone(),
        s_xml.clone(),
        same_dir.clone(),
    );
    req_same.rslc_output_dir = Some(same_dir);
    req_same.write_rslc = true;
    assert!(matches!(
        preflight_burst_pair(&req_same),
        Err(BurstL2Error::InvalidRequest(_))
    ));

    // 4. write_rslc=true with rslc_output_dir=None rejected.
    let mut req_norslc = BurstIfgRequest::new(
        m_tiff.clone(),
        m_xml.clone(),
        s_tiff.clone(),
        s_xml.clone(),
        root.join("out_norslc"),
    );
    req_norslc.write_rslc = true;
    assert!(matches!(
        preflight_burst_pair(&req_norslc),
        Err(BurstL2Error::InvalidRequest(_))
    ));

    // 5. Empty output_dir rejected.
    let req_empty = BurstIfgRequest::new(
        m_tiff.clone(),
        m_xml.clone(),
        s_tiff.clone(),
        s_xml.clone(),
        PathBuf::new(),
    );
    assert!(matches!(
        preflight_burst_pair(&req_empty),
        Err(BurstL2Error::InvalidRequest(_))
    ));

    // 6. Invalid Knab nu rejected.
    let mut req_nu = BurstIfgRequest::new(
        m_tiff.clone(),
        m_xml.clone(),
        s_tiff.clone(),
        s_xml.clone(),
        root.join("out_nu"),
    );
    req_nu.sinc_window = SincWindow::Knab { nu: 100.0 };
    assert!(matches!(
        preflight_burst_pair(&req_nu),
        Err(BurstL2Error::InvalidRequest(_))
    ));

    // 7. Dangling symlink output_dir rejected even with overwrite=false.
    #[cfg(unix)]
    {
        let link = root.join("dangling_out");
        std::os::unix::fs::symlink(root.join("nonexistent_target"), &link).unwrap();
        let req_sym = BurstIfgRequest::new(
            m_tiff.clone(),
            m_xml.clone(),
            s_tiff.clone(),
            s_xml.clone(),
            link,
        );
        assert!(matches!(
            preflight_burst_pair(&req_sym),
            Err(BurstL2Error::InvalidRequest(_))
        ));
    }

    // 8. Explicit BurstSelector mismatch on single-burst XML must fail-closed (no fallback to bursts[0]).
    let mut req_sel = BurstIfgRequest::new(m_tiff, m_xml, s_tiff, s_xml, root.join("out_sel"));
    req_sel.master_burst_selector = Some(insar_burst_l2::BurstSelector {
        relative_burst_id: Some(999_999),
        ..Default::default()
    });
    assert!(matches!(
        preflight_burst_pair(&req_sel),
        Err(BurstL2Error::XmlParse(_))
    ));

    let _ = fs::remove_dir_all(&root);
}

fn read_back_f32_tiff(bytes: &[u8]) -> (Vec<u16>, Vec<f32>) {
    assert_eq!(&bytes[0..2], b"II");
    assert_eq!(u16::from_le_bytes([bytes[2], bytes[3]]), 42);
    let ifd = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
    let cnt = u16::from_le_bytes([bytes[ifd], bytes[ifd + 1]]) as usize;
    let mut tags = Vec::new();
    let mut width = 0usize;
    let mut height = 0usize;
    let mut offs = Vec::new();
    let mut bcs = Vec::new();
    for i in 0..cnt {
        let base = ifd + 2 + i * 12;
        let tag = u16::from_le_bytes([bytes[base], bytes[base + 1]]);
        let count = u32::from_le_bytes([
            bytes[base + 4],
            bytes[base + 5],
            bytes[base + 6],
            bytes[base + 7],
        ]) as usize;
        let val = u32::from_le_bytes([
            bytes[base + 8],
            bytes[base + 9],
            bytes[base + 10],
            bytes[base + 11],
        ]);
        tags.push(tag);
        match tag {
            256 => width = val as usize,
            257 => height = val as usize,
            273 => {
                if count == 1 {
                    offs.push(val as usize);
                } else {
                    for j in 0..count {
                        let o = val as usize + j * 4;
                        offs.push(u32::from_le_bytes([
                            bytes[o],
                            bytes[o + 1],
                            bytes[o + 2],
                            bytes[o + 3],
                        ]) as usize);
                    }
                }
            }
            279 => {
                if count == 1 {
                    bcs.push(val as usize);
                } else {
                    for j in 0..count {
                        let o = val as usize + j * 4;
                        bcs.push(u32::from_le_bytes([
                            bytes[o],
                            bytes[o + 1],
                            bytes[o + 2],
                            bytes[o + 3],
                        ]) as usize);
                    }
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::with_capacity(width * height);
    for (off, bc) in offs.into_iter().zip(bcs) {
        assert!(
            off + bc <= bytes.len(),
            "strip [{off}, {}) exceeds EOF ({})",
            off + bc,
            bytes.len()
        );
        for chunk in bytes[off..off + bc].as_chunks::<4>().0 {
            out.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
        }
    }
    assert_eq!(out.len(), width * height);
    (tags, out)
}

#[allow(clippy::too_many_arguments)]
fn build_dem_tiff_custom(
    width: usize,
    height: usize,
    big_endian: bool,
    raster_type: u16,
    deflate: bool,
    raw_override: Option<&[u8]>,
    nodata: Option<&str>,
    f32_vals: &[f32],
) -> Vec<u8> {
    let put_u16 = |b: &mut Vec<u8>, v: u16| {
        if big_endian {
            b.extend_from_slice(&v.to_be_bytes());
        } else {
            b.extend_from_slice(&v.to_le_bytes());
        }
    };
    let put_u32 = |b: &mut Vec<u8>, v: u32| {
        if big_endian {
            b.extend_from_slice(&v.to_be_bytes());
        } else {
            b.extend_from_slice(&v.to_le_bytes());
        }
    };
    let put_f64 = |b: &mut Vec<u8>, v: f64| {
        if big_endian {
            b.extend_from_slice(&v.to_be_bytes());
        } else {
            b.extend_from_slice(&v.to_le_bytes());
        }
    };
    let u32_bytes = |v: u32| {
        if big_endian {
            v.to_be_bytes()
        } else {
            v.to_le_bytes()
        }
    };
    let u16_inline = |v: u16| {
        if big_endian {
            let b = v.to_be_bytes();
            [b[0], b[1], 0, 0]
        } else {
            let b = v.to_le_bytes();
            [b[0], b[1], 0, 0]
        }
    };

    let block_data = if let Some(ov) = raw_override {
        ov.to_vec()
    } else {
        let mut raw = Vec::with_capacity(f32_vals.len() * 4);
        for &v in f32_vals {
            if big_endian {
                raw.extend_from_slice(&v.to_be_bytes());
            } else {
                raw.extend_from_slice(&v.to_le_bytes());
            }
        }
        if deflate {
            let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
            enc.write_all(&raw).unwrap();
            enc.finish().unwrap()
        } else {
            raw
        }
    };

    let geokeys = [
        1u16,
        1,
        0,
        3,
        1024,
        0,
        1,
        2,
        1025,
        0,
        1,
        raster_type,
        2048,
        0,
        1,
        4326,
    ];
    let nd_bytes = nodata.map(|s| format!("{s}\0").into_bytes());
    let num_entries = 13u16 + u16::from(nd_bytes.is_some());
    let ifd_size = 2 + (num_entries as usize) * 12 + 4;
    let payload_base = 8 + ifd_size;
    let mut payload = Vec::new();
    let mut scale_b = Vec::new();
    for v in [0.01f64, 0.01, 0.0] {
        put_f64(&mut scale_b, v);
    }
    let mut tie_b = Vec::new();
    for v in [0.0f64, 0.0, 0.0, 91.0, 34.0, 0.0] {
        put_f64(&mut tie_b, v);
    }
    let mut gk_b = Vec::new();
    for k in geokeys {
        put_u16(&mut gk_b, k);
    }

    let scale_off = (payload_base + payload.len()) as u32;
    payload.extend_from_slice(&scale_b);
    let tie_off = (payload_base + payload.len()) as u32;
    payload.extend_from_slice(&tie_b);
    let gk_off = (payload_base + payload.len()) as u32;
    payload.extend_from_slice(&gk_b);
    let nd_info = nd_bytes.as_ref().map(|b| {
        let off = (payload_base + payload.len()) as u32;
        if b.len() > 4 {
            payload.extend_from_slice(b);
        }
        (b.len(), off)
    });
    let data_off = (payload_base + payload.len()) as u32;

    let mut entries = vec![
        (256u16, 4u16, 1u32, u32_bytes(width as u32)),
        (257, 4, 1, u32_bytes(height as u32)),
        (258, 3, 1, u16_inline(32)),
        (259, 3, 1, u16_inline(if deflate { 8 } else { 1 })),
        (273, 4, 1, u32_bytes(data_off)),
        (277, 3, 1, u16_inline(1)),
        (278, 4, 1, u32_bytes(height as u32)),
        (279, 4, 1, u32_bytes(block_data.len() as u32)),
        (317, 3, 1, u16_inline(1)),
        (339, 3, 1, u16_inline(3)),
        (33_550, 12, 3, u32_bytes(scale_off)),
        (33_922, 12, 6, u32_bytes(tie_off)),
        (34_735, 3, geokeys.len() as u32, u32_bytes(gk_off)),
    ];
    if let Some((len, off)) = nd_info {
        let val = if len <= 4 {
            let mut arr = [0u8; 4];
            arr[..len].copy_from_slice(nd_bytes.as_ref().unwrap());
            arr
        } else {
            u32_bytes(off)
        };
        entries.push((42_113, 2, len as u32, val));
    }
    entries.sort_by_key(|e| e.0);

    let mut buf = Vec::new();
    buf.extend_from_slice(if big_endian { b"MM" } else { b"II" });
    put_u16(&mut buf, 42);
    put_u32(&mut buf, 8);
    put_u16(&mut buf, num_entries);
    for (tag, typ, cnt, val) in entries {
        put_u16(&mut buf, tag);
        put_u16(&mut buf, typ);
        put_u32(&mut buf, cnt);
        buf.extend_from_slice(&val);
    }
    put_u32(&mut buf, 0);
    buf.extend_from_slice(&payload);
    buf.extend_from_slice(&block_data);
    buf
}

fn write_meta_xml(path: &Path, meta: &BurstPhysicsMeta) {
    let mut orb_xml = String::new();
    for sv in &meta.orbit_vectors {
        orb_xml.push_str(&format!(
            "<orbit><time>{}</time><position><x>{}</x><y>{}</y><z>{}</z></position><velocity><x>{}</x><y>{}</y><z>{}</z></velocity></orbit>",
            sv.time.format_iso_micros(), sv.pos[0], sv.pos[1], sv.pos[2], sv.vel[0], sv.vel[1], sv.vel[2]
        ));
    }
    let mut gg_xml = String::new();
    for p in meta.geogrid.points() {
        gg_xml.push_str(&format!(
            "<geolocationGridPoint><line>{}</line><pixel>{}</pixel><azimuthTime>{}</azimuthTime><slantRangeTime>{}</slantRangeTime><latitude>{}</latitude><longitude>{}</longitude><height>{}</height><incidenceAngle>{}</incidenceAngle></geolocationGridPoint>",
            p.product_line, p.pixel, p.azimuth_time.format_iso_micros(), p.slant_range_time, p.lat_deg, p.lon_deg, p.height_m, p.incidence_angle_deg
        ));
    }
    let fvs = meta
        .first_valid_sample
        .iter()
        .map(|v| v.to_string())
        .collect::<Vec<_>>()
        .join(" ");
    let lvs = meta
        .last_valid_sample
        .iter()
        .map(|v| v.to_string())
        .collect::<Vec<_>>()
        .join(" ");
    let fm = &meta.fm_rates[0];
    let dc = &meta.dc_estimates[0];
    let fm_poly = fm
        .coeffs
        .iter()
        .map(|v| v.to_string())
        .collect::<Vec<_>>()
        .join(" ");
    let dc_poly = dc
        .data_poly
        .iter()
        .map(|v| v.to_string())
        .collect::<Vec<_>>()
        .join(" ");
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<product>
  <adsHeader>
    <missionId>{}</missionId>
    <swath>{}</swath>
    <polarisation>{}</polarisation>
    <absoluteOrbitNumber>{}</absoluteOrbitNumber>
  </adsHeader>
  <generalAnnotation>
    <productInformation>
      <pass>{}</pass>
      <rangeSamplingRate>{}</rangeSamplingRate>
      <radarFrequency>{}</radarFrequency>
      <azimuthSteeringRate>{}</azimuthSteeringRate>
    </productInformation>
    <orbitList>{orb_xml}</orbitList>
    <azimuthFmRateList>
      <azimuthFmRate>
        <azimuthTime>{}</azimuthTime>
        <t0>{}</t0>
        <azimuthFmRatePolynomial>{fm_poly}</azimuthFmRatePolynomial>
      </azimuthFmRate>
    </azimuthFmRateList>
  </generalAnnotation>
  <imageAnnotation>
    <imageInformation>
      <slantRangeTime>{}</slantRangeTime>
      <azimuthTimeInterval>{}</azimuthTimeInterval>
    </imageInformation>
  </imageAnnotation>
  <swathTiming>
    <linesPerBurst>{}</linesPerBurst>
    <samplesPerBurst>{}</samplesPerBurst>
    <burstList count="1">
      <burst>
        <azimuthTime>{}</azimuthTime>
        <burstId>305203</burstId>
        <firstValidSample>{fvs}</firstValidSample>
        <lastValidSample>{lvs}</lastValidSample>
      </burst>
    </burstList>
  </swathTiming>
  <dopplerCentroid>
    <dcEstimateList>
      <dcEstimate>
        <azimuthTime>{}</azimuthTime>
        <t0>{}</t0>
        <dataDcPolynomial>{dc_poly}</dataDcPolynomial>
        <geometryDcPolynomial>0.0</geometryDcPolynomial>
      </dcEstimate>
    </dcEstimateList>
  </dopplerCentroid>
  <geolocationGrid>
    <geolocationGridPointList>{gg_xml}</geolocationGridPointList>
  </geolocationGrid>
</product>"#,
        meta.platform,
        meta.subswath,
        meta.polarization,
        meta.absolute_orbit,
        meta.pass_direction,
        meta.range_sampling_rate,
        meta.radar_frequency,
        meta.azimuth_steering_rate_deg_s,
        fm.azimuth_time.format_iso_micros(),
        fm.t0,
        meta.slant_range_time,
        meta.azimuth_time_interval,
        meta.lines_per_burst,
        meta.samples_per_burst,
        meta.burst_start_time.format_iso_micros(),
        dc.azimuth_time.format_iso_micros(),
        dc.t0,
    );
    fs::write(path, xml).unwrap();
}

#[test]
fn fft2d_roundtrip_and_parseval() {
    use insar_burst_l2::fft_2d_inplace;
    use num_complex::Complex64;

    for &n in &[32usize, 64usize] {
        let mut seed: u64 = 0x9E37_79B9_7F4A_7C15 ^ (n as u64);
        let mut next_f = || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((seed >> 11) as f64) / ((1u64 << 53) as f64) * 2.0 - 1.0
        };
        let orig: Vec<Complex64> = (0..(n * n))
            .map(|_| Complex64::new(next_f(), next_f()))
            .collect();
        let energy_time: f64 = orig.iter().map(|z| z.norm_sqr()).sum();

        let mut buf = orig.clone();
        fft_2d_inplace(&mut buf, n, false).unwrap();
        let energy_freq: f64 = buf.iter().map(|z| z.norm_sqr()).sum::<f64>() / ((n * n) as f64);
        let parseval_rel = (energy_time - energy_freq).abs() / energy_time.max(1e-12);
        assert!(
            parseval_rel < 1e-10,
            "n={n} Parseval relative error too high: {parseval_rel}"
        );

        fft_2d_inplace(&mut buf, n, true).unwrap();
        let max_err = orig
            .iter()
            .zip(buf.iter())
            .map(|(a, b)| (*a - *b).norm())
            .fold(0.0f64, f64::max);
        assert!(
            max_err < 1e-12,
            "n={n} FFT2D round-trip error too high: {max_err}"
        );
    }

    // Non-power-of-two must return error cleanly.
    let mut bad = vec![Complex64::new(0.0, 0.0); 9];
    assert!(fft_2d_inplace(&mut bad, 3, false).is_err());
}

#[test]
fn goldstein_adaptive_snr_improvement() {
    use insar_burst_l2::{apply_goldstein_filter, wrap_principal, GoldsteinConfig};
    use num_complex::Complex32;

    let w = 128usize;
    let h = 128usize;
    let total = w * h;
    let mut seed: u64 = 0xD1B5_4A32_D192_ED03;
    let mut next_u = || {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((seed >> 11) as f64) / ((1u64 << 53) as f64)
    };
    let mut next_gauss = || {
        let u1 = next_u().max(1e-12);
        let u2 = next_u();
        (-2.0 * u1.ln()).sqrt() * (2.0 * PI * u2).cos()
    };

    let true_phase: Vec<f64> = (0..total)
        .map(|i| {
            let r = (i / w) as f64;
            let c = (i % w) as f64;
            0.22 * r + 0.17 * c
        })
        .collect();

    // 1. Noisy linear ramp (~0 dB complex SNR, low coherence ~0.35 -> strong alpha).
    let noisy_complex: Vec<Complex32> = true_phase
        .iter()
        .map(|&p| {
            let re = p.cos() + 0.72 * next_gauss();
            let im = p.sin() + 0.72 * next_gauss();
            Complex32::new(re as f32, im as f32)
        })
        .collect();
    let noisy_coh = vec![0.35f32; total];
    let valid = vec![true; total];
    let cfg = GoldsteinConfig::default();

    let filt_noisy =
        apply_goldstein_filter(w, h, &noisy_complex, &noisy_coh, &valid, &cfg).unwrap();
    let rmse = |ph: &[f32]| -> f64 {
        let mut s = 0.0;
        let mut n = 0usize;
        for r in 8..(h - 8) {
            for c in 8..(w - 8) {
                let i = r * w + c;
                let e = wrap_principal((ph[i] as f64) - true_phase[i]);
                s += e * e;
                n += 1;
            }
        }
        (s / (n as f64)).sqrt()
    };
    let raw_phase: Vec<f32> = noisy_complex.iter().map(|z| z.im.atan2(z.re)).collect();
    let rmse_raw = rmse(&raw_phase);
    let rmse_filt = rmse(&filt_noisy.filtered_phase);
    let reduction = 1.0 - rmse_filt / rmse_raw;
    assert!(
        reduction >= 0.45,
        "expected >=45% phase RMSE reduction, got {:.1}% (raw={rmse_raw:.4}, filt={rmse_filt:.4})",
        reduction * 100.0
    );

    // 2. Clean high-coherence ramp distortion must remain < 0.05 rad.
    let clean_complex: Vec<Complex32> = true_phase
        .iter()
        .map(|&p| Complex32::new(p.cos() as f32, p.sin() as f32))
        .collect();
    let clean_coh = vec![0.95f32; total];
    let filt_clean =
        apply_goldstein_filter(w, h, &clean_complex, &clean_coh, &valid, &cfg).unwrap();
    let clean_distort = rmse(&filt_clean.filtered_phase);
    assert!(
        clean_distort < 0.05,
        "clean ramp distortion too high: {clean_distort:.5} rad"
    );
}

#[test]
fn unwrap_synthetic_ramp_and_gaussian_bowl_with_hole_and_mintpy_sign() {
    use insar_burst_l2::{
        phase_to_los_mm, wrap_principal, PhaseUnwrapper, QualityGuidedUnwrapper, UnwrapConfig,
    };

    let w = 128usize;
    let h = 128usize;
    let total = w * h;
    let lambda = 0.05546576; // C-band Sentinel-1 (m)
    let rad_per_mm = (4.0 * PI) / (1000.0 * lambda);

    // Subsidence bowl at (64, 48): -65 mm LOS -> positive phase (+14.7 rad > 2*2pi).
    // Uplift peak at (64, 96): +40 mm LOS -> negative phase (-9.06 rad).
    let mut true_phase = vec![0.0f64; total];
    let mut wrapped = vec![0.0f32; total];
    let mut coh = vec![0.92f32; total];
    for r in 0..h {
        for c in 0..w {
            let rf = r as f64;
            let cf = c as f64;
            let dr_sub = (rf - 64.0) / 14.0;
            let dc_sub = (cf - 48.0) / 14.0;
            let dr_up = (rf - 64.0) / 12.0;
            let dc_up = (cf - 96.0) / 12.0;
            let d_mm = -65.0 * (-(dr_sub * dr_sub + dc_sub * dc_sub)).exp()
                + 40.0 * (-(dr_up * dr_up + dc_up * dc_up)).exp();
            let phi = 0.04 * (rf - 10.0) + 0.03 * (cf - 10.0) - rad_per_mm * d_mm;
            let idx = r * w + c;
            true_phase[idx] = phi;
            wrapped[idx] = wrap_principal(phi) as f32;

            // Low-coherence hole between the two features.
            let dr_h = rf - 64.0;
            let dc_h = cf - 72.0;
            if dr_h * dr_h + dc_h * dc_h < 6.0 * 6.0 {
                coh[idx] = 0.12;
            }
        }
    }

    let cfg = UnwrapConfig {
        coherence_threshold: 0.25,
        min_component_pixels: 64,
        keep_secondary_components: false,
        reference_pixel: Some([10, 10]),
        ..UnwrapConfig::default()
    };
    let prod = QualityGuidedUnwrapper
        .unwrap_2d(w, h, &wrapped, &coh, lambda, &cfg)
        .unwrap();
    assert_eq!(prod.reference_pixel, [10, 10]);
    assert!(
        prod.re_wrapped_rmse_rad < 1e-5,
        "re_wrapped_rmse_rad too high: {}",
        prod.re_wrapped_rmse_rad
    );
    assert_eq!(prod.residue_count, 0);

    let ref_true = true_phase[10 * w + 10];
    let mut max_err = 0.0f64;
    for (&u, &true_val) in prod
        .unwrapped_phase
        .iter()
        .zip(true_phase.iter())
        .take(total)
    {
        if !u.is_finite() {
            continue;
        }
        let err = (u as f64 - (true_val - ref_true)).abs();
        if err > max_err {
            max_err = err;
        }
    }
    assert!(max_err < 1e-4, "max unwrap error too high: {max_err}");

    // MintPy sign verification: subsidence bowl strictly negative, uplift peak strictly positive.
    let sub_idx = 64 * w + 48;
    let up_idx = 64 * w + 96;
    let sub_los_minus_ramp = prod.los_displacement_mm[sub_idx] as f64
        - phase_to_los_mm(0.04 * (64.0 - 10.0) + 0.03 * (48.0 - 10.0), lambda);
    let up_los_minus_ramp = prod.los_displacement_mm[up_idx] as f64
        - phase_to_los_mm(0.04 * (64.0 - 10.0) + 0.03 * (96.0 - 10.0), lambda);
    assert!(
        sub_los_minus_ramp < -64.0 && sub_los_minus_ramp > -66.0,
        "subsidence bowl LOS mismatch: {sub_los_minus_ramp}"
    );
    assert!(
        up_los_minus_ramp > 39.0 && up_los_minus_ramp < 41.0,
        "uplift peak LOS mismatch: {up_los_minus_ramp}"
    );
    // Masked hole must stay NaN.
    assert!(!prod.unwrapped_phase[64 * w + 72].is_finite());
}

#[test]
fn geocode_wgs84_roundtrip_subpixel_accuracy() {
    use insar_burst_l2::{sample_phase_unit_bilinear, wrap_principal, write_wgs84_float32_geotiff};

    // 1. Verify complex unit-vector bilinear interpolation has zero jump across +-pi.
    let wrap_edge = vec![
        (PI - 0.04) as f32,
        (-PI + 0.04) as f32,
        (PI - 0.04) as f32,
        (-PI + 0.04) as f32,
    ];
    let mid = sample_phase_unit_bilinear(&wrap_edge, 2, 2, 0.5, 0.5);
    let dist_from_pi = wrap_principal((mid as f64) - PI).abs();
    assert!(
        dist_from_pi < 1e-4,
        "expected wrapped edge interp near +-pi, got {mid} (dist={dist_from_pi})"
    );

    // 2. Write a North-up EPSG:4326 Float32 GeoTIFF and verify IFD tags 33550/33922/34735/42113 ascending.
    let tmp_dir =
        std::env::temp_dir().join(format!("eostage_wgs84_tif_test_{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp_dir);
    fs::create_dir_all(&tmp_dir).unwrap();
    let tif_path = tmp_dir.join("los_displacement_wgs84.tif");
    let w = 24usize;
    let h = 20usize;
    let data: Vec<f32> = (0..(w * h))
        .map(|i| if i == 0 { f32::NAN } else { i as f32 })
        .collect();
    let west = 91.25;
    let north = 33.75;
    let scale = 0.000_277_777_777_777_777_8;
    write_wgs84_float32_geotiff(&tif_path, w, h, &data, west, north, scale, scale).unwrap();

    let raw = fs::read(&tif_path).unwrap();
    assert_eq!(&raw[0..2], b"II");
    let ifd_off = u32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]) as usize;
    let count = u16::from_le_bytes([raw[ifd_off], raw[ifd_off + 1]]) as usize;
    assert_eq!(count, 15);
    let mut tags = Vec::with_capacity(count);
    for i in 0..count {
        let base = ifd_off + 2 + i * 12;
        let tag = u16::from_le_bytes([raw[base], raw[base + 1]]);
        tags.push(tag);
    }
    let mut sorted = tags.clone();
    sorted.sort();
    assert_eq!(tags, sorted, "IFD tags must be strictly ascending");
    assert!(tags.contains(&33_550));
    assert!(tags.contains(&33_922));
    assert!(tags.contains(&34_735));
    assert!(tags.contains(&34_737));
    assert!(tags.contains(&42_113));

    // Verify tiepoint maps (0,0) -> (west, north) and pixel scale matches exactly.
    let read_f64 = |off: usize| -> f64 {
        f64::from_le_bytes([
            raw[off],
            raw[off + 1],
            raw[off + 2],
            raw[off + 3],
            raw[off + 4],
            raw[off + 5],
            raw[off + 6],
            raw[off + 7],
        ])
    };
    let find_val_off = |target: u16| -> usize {
        for i in 0..count {
            let base = ifd_off + 2 + i * 12;
            let tag = u16::from_le_bytes([raw[base], raw[base + 1]]);
            if tag == target {
                return u32::from_le_bytes([
                    raw[base + 8],
                    raw[base + 9],
                    raw[base + 10],
                    raw[base + 11],
                ]) as usize;
            }
        }
        0
    };
    let scale_off = find_val_off(33_550);
    assert!((read_f64(scale_off) - scale).abs() < 1e-15);
    assert!((read_f64(scale_off + 8) - scale).abs() < 1e-15);
    let tp_off = find_val_off(33_922);
    assert!((read_f64(tp_off + 24) - west).abs() < 1e-12);
    assert!((read_f64(tp_off + 32) - north).abs() < 1e-12);

    // Sub-pixel check: 9 control points back-projected from WGS84 grid center stay exact.
    for gr in [0usize, h / 2, h - 1] {
        for gc in [0usize, w / 2, w - 1] {
            let lon = west + (gc as f64 + 0.5) * scale;
            let lat = north - (gr as f64 + 0.5) * scale;
            let col_back = (lon - west) / scale - 0.5;
            let row_back = (north - lat) / scale - 0.5;
            assert!((col_back - gc as f64).abs() < 0.05);
            assert!((row_back - gr as f64).abs() < 0.05);
        }
    }

    let _ = fs::remove_dir_all(&tmp_dir);
}

#[test]
fn preflight_rejects_invalid_slice2a_configs_zero_side_effects() {
    let dir = make_temp_dir("preflight_slice2a");
    let m_dir = dir.join("m");
    let s_dir = dir.join("s");
    fs::create_dir_all(&m_dir).unwrap();
    fs::create_dir_all(&s_dir).unwrap();
    let (m_tif, m_xml) = write_synthetic_burst_files(
        &m_dir,
        "S1D",
        "IW1",
        "VV",
        "2026-10-19T11:50:20.000000",
        16,
        32,
        12,
    );
    let (s_tif, s_xml) = write_synthetic_burst_files(
        &s_dir,
        "S1D",
        "IW1",
        "VV",
        "2026-10-31T11:50:20.000000",
        16,
        32,
        12,
    );
    let out_dir = dir.join("should_not_exist");
    let base_req = || {
        let mut r = BurstIfgRequest::new(
            m_tif.clone(),
            m_xml.clone(),
            s_tif.clone(),
            s_xml.clone(),
            out_dir.clone(),
        );
        r.multilook_range = 2;
        r.multilook_azimuth = 2;
        r.write_rslc = false;
        r
    };

    // Valid baseline succeeds with zero disk side effects.
    assert!(preflight_burst_pair(&base_req()).is_ok());
    assert!(!out_dir.exists());

    // Invalid Goldstein patch size / alpha_override.
    let mut bad_g = base_req();
    bad_g.goldstein.patch_size = 48;
    assert!(preflight_burst_pair(&bad_g).is_err());

    let mut bad_g_alpha = base_req();
    bad_g_alpha.goldstein.alpha_override = Some(1.5);
    assert!(preflight_burst_pair(&bad_g_alpha).is_err());

    // Invalid unwrap coherence threshold.
    let mut bad_u = base_req();
    bad_u.unwrap.coherence_threshold = -0.1;
    assert!(preflight_burst_pair(&bad_u).is_err());

    // Invalid geocode resolution.
    let mut bad_geo = base_req();
    bad_geo.geocode.resolution_deg = 1e-6;
    assert!(preflight_burst_pair(&bad_geo).is_err());

    // Valid resolution_deg (5e-5) that exceeds MAX_GEOCODE_PIXELS over synthetic burst bounds.
    let mut huge_geo = base_req();
    huge_geo.geocode.enabled = true;
    huge_geo.geocode.resolution_deg = 5e-5;
    // Synthetic burst bounds span ~0.5 deg -> 0.5 / 5e-5 = 10_000 x 10_000 = 100M px > 64M limit.
    let huge_res = preflight_burst_pair(&huge_geo);
    assert!(
        huge_res.is_err(),
        "expected oversized geocode grid rejection, got {huge_res:?}"
    );
    assert!(!out_dir.exists());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn esd_synthetic_dual_burst_offset_recovery() {
    let dt_az = 1.0 / 486.486_310_299_552_94;
    let fs_rg = 64_345_238.125_714_28;
    let tau_0 = 5.331_378e-3;
    let k_s = 3_950.0; // realistic IW steering Doppler rate (Hz/s)
    let samples = 64usize;
    let lines_per_burst = 1500usize;
    let overlap_rows = 18usize;
    let line_shift = (lines_per_burst - overlap_rows) as f64;
    let k_line_start = lines_per_burst - overlap_rows;
    let eta_c = 0.5 * ((lines_per_burst - 1) as f64) * dt_az;

    let ramp_k = TopsRampParams::from_polynomials(
        k_s,
        eta_c,
        dt_az,
        tau_0,
        fs_rg,
        samples,
        tau_0,
        vec![-2_320.0, 2.5e5],
        tau_0,
        vec![15.0, -4.0e3],
    )
    .unwrap();
    let ramp_next = TopsRampParams::from_polynomials(
        k_s,
        eta_c,
        dt_az,
        tau_0,
        fs_rg,
        samples,
        tau_0,
        vec![-2_320.0, 2.5e5],
        tau_0,
        vec![12.0, -3.5e3],
    )
    .unwrap();

    // Inject exact +0.008 px azimuth shift and verify ESD recovers within < 0.0005 px.
    let true_shift_px = 0.008_f64;
    let true_dt_s = true_shift_px * dt_az;
    let total = overlap_rows * samples;
    let mut ifg_k = Vec::with_capacity(total);
    let mut ifg_next = Vec::with_capacity(total);
    let mut coh = vec![0.88_f64; total];
    let mut seed: u64 = 0x5EED_E5D1;
    let mut next_rand = || -> f64 {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        ((seed >> 33) as f64 / (1u64 << 31) as f64) - 0.5
    };

    for r in 0..overlap_rows {
        let lk = (k_line_start + r) as f64;
        let ln = lk - line_shift;
        for s in 0..samples {
            let fk = insar_burst_l2::instantaneous_doppler_hz(&ramp_k, lk, s);
            let fn_hz = insar_burst_l2::instantaneous_doppler_hz(&ramp_next, ln, s);
            let base_phase = 0.7 * (r as f64 * 0.08 + s as f64 * 0.03);
            let noise = 0.02 * next_rand();
            let pk = base_phase + 2.0 * std::f64::consts::PI * fk * true_dt_s + noise;
            let pn = base_phase + 2.0 * std::f64::consts::PI * fn_hz * true_dt_s - noise;
            ifg_k.push(num_complex::Complex64::new(pk.cos(), pk.sin()));
            ifg_next.push(num_complex::Complex64::new(pn.cos(), pn.sin()));
        }
    }
    // Lower coherence on a few pixels to verify weighting ignores them cleanly.
    coh[0] = 0.2;
    coh[1] = 0.1;

    let est = insar_burst_l2::estimate_esd_from_complex_overlap(
        samples,
        overlap_rows,
        k_line_start,
        line_shift,
        &ramp_k,
        &ramp_next,
        &ifg_k,
        &ifg_next,
        &coh,
        0.50,
    )
    .expect("ESD estimate");
    let err_px = (est.delta_l_px - true_shift_px).abs();
    assert!(
        err_px < 0.0005,
        "ESD shift error {err_px:.6} px (got {:.6}, want {true_shift_px:.6})",
        est.delta_l_px
    );

    // Post-compensation residual overlap phase jump must be < 0.02 rad.
    let resid_dt = (true_shift_px - est.delta_l_px) * dt_az;
    let max_jump = (2.0 * std::f64::consts::PI * est.mean_delta_f_dc_hz * resid_dt).abs();
    assert!(
        max_jump < 0.02,
        "post-ESD phase jump {max_jump:.5} rad >= 0.02"
    );
}

#[test]
fn multi_burst_midline_stitch_zero_black_seam() {
    let samples = 16usize;
    let b_lines = 12usize;
    let shift = 8usize; // 4-line overlap [8..12) -> midline cut at row 10
    let make_burst = |val: f32, hole_rows: &[usize]| -> (Vec<Complex32>, Vec<f32>, Vec<f32>) {
        let mut ifg = vec![Complex32::new(val, 0.0); b_lines * samples];
        let mut mp = vec![1.0f32; b_lines * samples];
        let mut sp = vec![1.0f32; b_lines * samples];
        for &hr in hole_rows {
            for s in 0..samples {
                ifg[hr * samples + s] = Complex32::new(f32::NAN, f32::NAN);
                mp[hr * samples + s] = 0.0;
                sp[hr * samples + s] = 0.0;
            }
        }
        (ifg, mp, sp)
    };
    // Stagger valid samples: burst 0 misses row 9, burst 1 misses local row 2 (global row 10).
    let (ifg0, mp0, sp0) = make_burst(1.0, &[9]);
    let (ifg1, mp1, sp1) = make_burst(2.0, &[2]);
    let stitched = insar_burst_l2::stitch_midline_seam(
        samples,
        &[0, shift],
        &[b_lines, b_lines],
        &[&ifg0, &ifg1],
        &[&mp0, &mp1],
        &[&sp0, &sp1],
    )
    .expect("stitch");
    assert_eq!(stitched.lines, 20);
    // Every row in the overlap must be finite with ZERO NaN black seam!
    for gr in 0..stitched.lines {
        for s in 0..samples {
            let z = stitched.ifg_complex[gr * samples + s];
            assert!(
                z.re.is_finite() && z.im.is_finite(),
                "unexpected NaN seam at global row={gr}, sample={s}"
            );
        }
    }
    // Row 8 uses burst 0 (1.0); row 9 falls back to burst 1 (2.0); row 10 falls back to burst 0 (1.0); row 11 uses burst 1 (2.0).
    assert_eq!(stitched.ifg_complex[8 * samples].re, 1.0);
    assert_eq!(stitched.ifg_complex[9 * samples].re, 2.0);
    assert_eq!(stitched.ifg_complex[10 * samples].re, 1.0);
    assert_eq!(stitched.ifg_complex[11 * samples].re, 2.0);
}

#[test]
fn dem_subgrid_lockfree_matches_geotiff_exact() {
    let w = 40usize;
    let h = 32usize;
    let mut vals = Vec::with_capacity(w * h);
    for r in 0..h {
        for c in 0..w {
            vals.push(3200.0 + (r as f32) * 4.5 + (c as f32) * 2.25);
        }
    }
    vals[5 * w + 7] = -9999.0; // NoData hole
    let bytes = build_synthetic_dem_tiff(
        w,
        h,
        DemSpec {
            tiled: true,
            deflate: true,
            sample_fmt: 3,
            bps: 32,
            predictor: 3,
            epsg: 4326,
            lon0: 91.0,
            lat0: 34.0,
            step: 0.001,
            nodata: Some("-9999"),
        },
        &vals,
        &[],
    );
    let dem = GeoTiffDem::from_bytes(bytes).expect("parse DEM");
    let bbox = dem.bbox_wgs84();
    let subgrid = dem
        .extract_subgrid(bbox, 0.05)
        .expect("extract subgrid")
        .expect("overlapping subgrid");
    let mut max_err = 0.0f64;
    for il in 0..=20 {
        let lat = bbox[1] + (bbox[3] - bbox[1]) * (il as f64 / 20.0);
        for is in 0..=20 {
            let lon = bbox[0] + (bbox[2] - bbox[0]) * (is as f64 / 20.0);
            let a = dem.sample_bilinear(lat, lon).expect("full sample");
            let b = subgrid.sample_bilinear(lat, lon);
            assert_eq!(
                a.is_some(),
                b.is_some(),
                "validity mismatch at ({lat}, {lon})"
            );
            if let (Some(va), Some(vb)) = (a, b) {
                max_err = max_err.max((va - vb).abs());
            }
        }
    }
    assert!(
        max_err < 1e-5,
        "subgrid vs GeoTiffDem max_err={max_err:.3e}"
    );
}

#[test]
fn xml_custom_folder_numeric_stem_selector() {
    let dir = make_temp_dir("my_custom_burst");
    let tiff_path = dir.join("7.tiff");
    let xml_path = dir.join("7.xml");
    write_dummy_cint16_tiff(&tiff_path, 32, 16);

    let t0 = UtcTimestamp::parse("2026-10-19T11:50:20.000000").unwrap();
    let mut bursts_xml = String::new();
    for bi in 0..9usize {
        let bt = t0.add_seconds(bi as f64 * 2.758).unwrap();
        let fv = vec!["0"; 16].join(" ");
        let lv = vec!["31"; 16].join(" ");
        bursts_xml.push_str(&format!(
            "<burst><azimuthTime>{}</azimuthTime><burstId>{}</burstId><firstValidSample>{fv}</firstValidSample><lastValidSample>{lv}</lastValidSample></burst>",
            bt.format_iso_micros(),
            305200 + bi
        ));
    }
    let mut orb_xml = String::new();
    for i in 0..12isize {
        let t = t0.add_seconds(i as f64 * 5.0 - 10.0).unwrap();
        orb_xml.push_str(&format!(
            "<orbit><time>{}</time><position><x>168800</x><y>6243100</y><z>3318600</z></position><velocity><x>1570</x><y>-3530</y><z>6540</z></velocity></orbit>",
            t.format_iso_micros()
        ));
    }
    let mut gg_xml = String::new();
    for il in 0..=9usize {
        for is in [0usize, 31] {
            gg_xml.push_str(&format!(
                "<geolocationGridPoint><azimuthTime>{}</azimuthTime><slantRangeTime>0.0053</slantRangeTime><line>{}</line><pixel>{is}</pixel><latitude>{:.4}</latitude><longitude>{:.4}</longitude><height>4000</height><incidenceAngle>34.0</incidenceAngle></geolocationGridPoint>",
                t0.add_seconds(il as f64 * 2.758).unwrap().format_iso_micros(),
                il * 16,
                33.4 + il as f64 * 0.15,
                91.1 + (is as f64 / 31.0) * 0.8
            ));
        }
    }
    let xml = format!(
        "<product><adsHeader><missionId>S1D</missionId><swath>IW1</swath><polarisation>VV</polarisation><absoluteOrbitNumber>12345</absoluteOrbitNumber></adsHeader><generalAnnotation><productInformation><pass>Ascending</pass><rangeSamplingRate>64345238.1257</rangeSamplingRate><radarFrequency>5405000454.334</radarFrequency><azimuthSteeringRate>1.590368</azimuthSteeringRate></productInformation><orbitList>{orb_xml}</orbitList><azimuthFmRateList><azimuthFmRate><azimuthTime>{}</azimuthTime><t0>0.0053</t0><azimuthFmRatePolynomial>-2320.0 0.0</azimuthFmRatePolynomial></azimuthFmRate></azimuthFmRateList></generalAnnotation><imageAnnotation><imageInformation><slantRangeTime>0.0053</slantRangeTime><azimuthTimeInterval>0.002055556</azimuthTimeInterval></imageInformation></imageAnnotation><dopplerCentroid><dcEstimateList><dcEstimate><azimuthTime>{}</azimuthTime><t0>0.0053</t0><dataDcPolynomial>0.0</dataDcPolynomial><geometryDcPolynomial>0.0</geometryDcPolynomial></dcEstimate></dcEstimateList></dopplerCentroid><swathTiming><linesPerBurst>16</linesPerBurst><samplesPerBurst>32</samplesPerBurst><burstList>{bursts_xml}</burstList></swathTiming><geolocationGrid><geolocationGridPointList>{gg_xml}</geolocationGridPointList></geolocationGrid></product>",
        t0.format_iso_micros(),
        t0.format_iso_micros()
    );
    fs::write(&xml_path, xml).unwrap();

    // No BurstSelector, custom folder name without S1_..._BURST -> infers burst index 7 from 7.tiff!
    let meta = insar_burst_l2::parse_burst_xml_file(&xml_path, Some(&tiff_path), None)
        .expect("numeric stem burst 7 selection");
    assert_eq!(meta.burst_index, 7);
    assert_eq!(meta.relative_burst_id, Some(305207));

    // Out-of-range numeric stem must fail closed.
    let bad_tiff = dir.join("12.tiff");
    let bad_xml = dir.join("12.xml");
    fs::copy(&tiff_path, &bad_tiff).unwrap();
    fs::copy(&xml_path, &bad_xml).unwrap();
    assert!(insar_burst_l2::parse_burst_xml_file(&bad_xml, Some(&bad_tiff), None).is_err());

    // [m-1] Mismatched numeric stems (7.tiff + 8.xml) must fail closed.
    let xml_8 = dir.join("8.xml");
    fs::copy(&xml_path, &xml_8).unwrap();
    assert!(insar_burst_l2::parse_burst_xml_file(&xml_8, Some(&tiff_path), None).is_err());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn esd_fractional_line_shift_zero_row_slip() {
    let dt_az = 1.0 / 486.486_310_299_552_94;
    let fs_rg = 64_345_238.125_714_28;
    let tau_0 = 5.331_378e-3;
    let k_s = 3_950.0;
    let samples = 32usize;
    let lines_per_burst = 1500usize;
    let n_shift = 1482usize;
    let overlap_rows = lines_per_burst - n_shift; // 18 rows
    let eta_c = 0.5 * ((lines_per_burst - 1) as f64) * dt_az;

    let ramp_k = TopsRampParams::from_polynomials(
        k_s,
        eta_c,
        dt_az,
        tau_0,
        fs_rg,
        samples,
        tau_0,
        vec![-2_320.0, 2.5e5],
        tau_0,
        vec![15.0, -4.0e3],
    )
    .unwrap();
    let ramp_next = TopsRampParams::from_polynomials(
        k_s,
        eta_c,
        dt_az,
        tau_0,
        fs_rg,
        samples,
        tau_0,
        vec![-2_320.0, 2.5e5],
        tau_0,
        vec![12.0, -3.5e3],
    )
    .unwrap();

    // Test fractional shifts N + 0.0002 (XML microsecond truncation) and N + 0.35.
    for frac in [0.0002_f64, 0.35_f64] {
        let line_shift = (n_shift as f64) + frac;
        let ovl = insar_burst_l2::BurstOverlapWindow {
            k_line_start: n_shift,
            k_line_end: lines_per_burst,
            line_shift,
            integer_row_shift: n_shift,
            overlap_duration_s: (overlap_rows as f64) * dt_az,
        };
        let true_shift_px = 0.006_f64;
        let true_dt_s = true_shift_px * dt_az;
        let mut ifg_k = vec![Complex32::new(0.0, 0.0); overlap_rows * samples];
        let mut ifg_n = vec![Complex32::new(0.0, 0.0); overlap_rows * samples];
        let mp = vec![1.0f32; overlap_rows * samples];
        let sp = vec![1.0f32; overlap_rows * samples];

        for r in 0..overlap_rows {
            let lk = (ovl.k_line_start + r) as f64;
            let rn = (lk - ovl.line_shift).round() as usize;
            assert_eq!(rn, r, "expected exact nearest-row pairing for frac={frac}");
            for s in 0..samples {
                let fk = insar_burst_l2::instantaneous_doppler_hz(&ramp_k, lk, s);
                let fn_hz = insar_burst_l2::instantaneous_doppler_hz(&ramp_next, rn as f64, s);
                let base_phase = 0.5 * (r as f64 * 0.1 + s as f64 * 0.05);
                let pk = base_phase + 2.0 * std::f64::consts::PI * fk * true_dt_s;
                let pn = base_phase + 2.0 * std::f64::consts::PI * fn_hz * true_dt_s;
                ifg_k[r * samples + s] = Complex32::new(pk.cos() as f32, pk.sin() as f32);
                ifg_n[rn * samples + s] = Complex32::new(pn.cos() as f32, pn.sin() as f32);
            }
        }
        let ovl_k = insar_burst_l2::BurstFullResIfg {
            lines: overlap_rows,
            samples,
            ifg_complex: ifg_k,
            master_power: mp.clone(),
            secondary_power: sp.clone(),
            rg_off_sum: 0.0,
            az_off_sum: 0.0,
            off_count: 0,
            dem_used: 0,
            dem_checked: 0,
            coreg_lut_max_residual_px: 0.0,
        };
        let ovl_n = insar_burst_l2::BurstFullResIfg {
            lines: overlap_rows,
            samples,
            ifg_complex: ifg_n,
            master_power: mp,
            secondary_power: sp,
            rg_off_sum: 0.0,
            az_off_sum: 0.0,
            off_count: 0,
            dem_used: 0,
            dem_checked: 0,
            coreg_lut_max_residual_px: 0.0,
        };
        let mut z_sum = num_complex::Complex64::new(0.0, 0.0);
        let mut w_mag = 0.0f64;
        let mut w_df = 0.0f64;
        let mut valid_px = 0usize;
        insar_burst_l2::accumulate_overlap_esd(
            &ovl,
            &ramp_k,
            &ramp_next,
            &ovl_k,
            &ovl_n,
            0.50,
            &mut z_sum,
            &mut w_mag,
            &mut w_df,
            &mut valid_px,
        );
        let est = insar_burst_l2::finalize_esd_estimate(z_sum, w_mag, w_df, valid_px, dt_az)
            .expect("ESD estimate");
        assert!(
            (est.delta_l_px - true_shift_px).abs() < 0.0005,
            "frac={frac}: got {:.6} px, want {true_shift_px:.6} px",
            est.delta_l_px
        );
    }
}

#[test]
fn multi_burst_rejects_out_of_order_secondary_and_dem_no_overlap() {
    let dir = make_temp_dir("multiburst_neg");
    let dirs = [
        dir.join("m0"),
        dir.join("m1"),
        dir.join("s0"),
        dir.join("s1"),
    ];
    for d in &dirs {
        fs::create_dir_all(d).unwrap();
    }
    let dt_az = 0.002055556;
    let t_m0 = UtcTimestamp::parse("2026-10-19T11:50:20.000000").unwrap();
    let t_m1 = t_m0.add_seconds(12.0 * dt_az).unwrap(); // 4-line overlap on 16-line bursts
    let t_s0 = UtcTimestamp::parse("2026-10-31T11:50:20.000000").unwrap();
    let t_s1 = t_s0.add_seconds(12.0 * dt_az).unwrap();

    let (m0_t, m0_x) = write_synthetic_burst_files(
        &dirs[0],
        "S1D",
        "IW1",
        "VV",
        &t_m0.format_iso_micros(),
        16,
        32,
        12,
    );
    let (m1_t, m1_x) = write_synthetic_burst_files(
        &dirs[1],
        "S1D",
        "IW1",
        "VV",
        &t_m1.format_iso_micros(),
        16,
        32,
        12,
    );
    let (s0_t, s0_x) = write_synthetic_burst_files(
        &dirs[2],
        "S1D",
        "IW1",
        "VV",
        &t_s0.format_iso_micros(),
        16,
        32,
        12,
    );
    let (s1_t, s1_x) = write_synthetic_burst_files(
        &dirs[3],
        "S1D",
        "IW1",
        "VV",
        &t_s1.format_iso_micros(),
        16,
        32,
        12,
    );

    // 1) Out-of-order secondary bursts (m0 paired with s1, m1 paired with s0) must fail closed.
    let bad_req = insar_burst_l2::MultiBurstIfgRequest {
        pairs: vec![
            insar_burst_l2::BurstPairPaths {
                master_tiff: m0_t.clone(),
                master_xml: m0_x.clone(),
                secondary_tiff: s1_t.clone(),
                secondary_xml: s1_x.clone(),
                master_burst_selector: None,
                secondary_burst_selector: None,
            },
            insar_burst_l2::BurstPairPaths {
                master_tiff: m1_t.clone(),
                master_xml: m1_x.clone(),
                secondary_tiff: s0_t.clone(),
                secondary_xml: s0_x.clone(),
                master_burst_selector: None,
                secondary_burst_selector: None,
            },
        ],
        master_eof: None,
        secondary_eof: None,
        dem_path: None,
        output_dir: dir.join("out_bad_order"),
        rslc_output_dir: None,
        multilook_range: 2,
        multilook_azimuth: 2,
        coherence_window_range: None,
        coherence_window_azimuth: None,
        geometry_mode: insar_burst_l2::GeometryMode::TwoStageLut,
        sinc_window: SincWindow::default(),
        allow_zero_temporal_baseline: false,
        overwrite: true,
        write_rslc: false,
        include_preview_legend: false,
        goldstein: insar_burst_l2::GoldsteinConfig::default(),
        unwrap: insar_burst_l2::UnwrapConfig::default(),
        geocode: insar_burst_l2::GeocodeConfig::default(),
        run_unwrap: false,
        esd: insar_burst_l2::EsdConfig::default(),
    };
    assert!(insar_burst_l2::preflight_multi_burst_pair(&bad_req).is_err());

    // 2) Non-overlapping external DEM must fail closed in multi-burst mode.
    let far_dem = dir.join("far_dem.tif");
    let dem_bytes = build_synthetic_dem_tiff(
        16,
        16,
        DemSpec {
            tiled: false,
            deflate: false,
            sample_fmt: 3,
            bps: 32,
            predictor: 1,
            epsg: 4326,
            lon0: 10.0,
            lat0: 10.0,
            step: 0.01,
            nodata: None,
        },
        &vec![100.0f32; 256],
        &[],
    );
    fs::write(&far_dem, dem_bytes).unwrap();
    let mut dem_req = bad_req;
    dem_req.pairs[0].secondary_tiff = s0_t;
    dem_req.pairs[0].secondary_xml = s0_x;
    dem_req.pairs[1].secondary_tiff = s1_t;
    dem_req.pairs[1].secondary_xml = s1_x;
    dem_req.dem_path = Some(far_dem);
    let err = insar_burst_l2::run_multi_burst_dinsar(&dem_req, None).unwrap_err();
    assert!(
        matches!(err, BurstL2Error::DemNoOverlap { .. }),
        "expected DemNoOverlap, got {err:?}"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn mcf_unwrap_handles_trench_water_hole_exact_sign_and_bit_determinism() {
    use insar_burst_l2::{
        phase_to_los_mm, unwrap_phase_2d, wrap_principal, McfConfig, McfUnwrapper, PhaseUnwrapper,
        UnwrapConfig, UnwrapMethod,
    };
    use sha2::{Digest, Sha256};

    let w = 160usize;
    let h = 160usize;
    let total = w * h;
    let lambda = 0.055_465_76;
    let mut true_phase = vec![0.0f64; total];
    let mut wrapped = vec![0.0f32; total];
    let mut coh = vec![0.9f32; total];

    for r in 0..h {
        for c in 0..w {
            let idx = r * w + c;
            let rf = r as f64;
            let cf = c as f64;
            // Tilted ramp + Gaussian subsidence lobe (positive phase -> negative LOS mm)
            // + Gaussian uplift lobe (negative phase -> positive LOS mm).
            let ramp = 0.05 * rf + 0.04 * cf;
            let dr_sub = rf - 52.0;
            let dc_sub = cf - 62.0;
            let sub = 14.0 * (-(dr_sub * dr_sub + dc_sub * dc_sub) / (2.0 * 16.0 * 16.0)).exp();
            let dr_up = rf - 118.0;
            let dc_up = cf - 104.0;
            let up = -9.0 * (-(dr_up * dr_up + dc_up * dc_up) / (2.0 * 15.0 * 15.0)).exp();
            let phi = ramp + sub + up;
            true_phase[idx] = phi;
            wrapped[idx] = wrap_principal(phi) as f32;

            // Low-coherence horizontal rupture trench across the middle (leaving coherent ends).
            if (78..=82).contains(&r) && (18..=142).contains(&c) {
                coh[idx] = 0.05;
                // Deterministic pseudo-noise inside the trench creating realistic residues.
                let hash = ((r as u64).wrapping_mul(2_654_435_761)
                    ^ (c as u64).wrapping_mul(2_246_822_519))
                .wrapping_mul(6_364_136_223_846_793_005);
                let noise = ((hash >> 32) as f64 / u32::MAX as f64) * 2.0 * PI - PI;
                wrapped[idx] = wrap_principal(noise) as f32;
            }
            // Circular water hole on the left side.
            let wr = rf - 42.0;
            let wc = cf - 122.0;
            if wr * wr + wc * wc <= 10.0 * 10.0 {
                coh[idx] = 0.03;
                wrapped[idx] = f32::NAN;
            }
        }
    }

    let cfg = UnwrapConfig {
        coherence_threshold: 0.25,
        min_component_pixels: 64,
        keep_secondary_components: true,
        reference_pixel: Some([12, 12]),
        method: UnwrapMethod::Mcf,
        mcf_tile_size: 512,
        mcf_max_iters_per_tile: 250_000,
    };

    let (prod1, name1, warn1) = unwrap_phase_2d(w, h, &wrapped, &coh, lambda, &cfg).unwrap();
    let (prod2, name2, warn2) = unwrap_phase_2d(w, h, &wrapped, &coh, lambda, &cfg).unwrap();
    assert_eq!(name1, "rust_costantini_mcf");
    assert_eq!(name2, "rust_costantini_mcf");
    assert!(warn1.is_none(), "unexpected fallback warning: {warn1:?}");
    assert!(warn2.is_none());
    assert!(prod1.residue_count > 50, "expected trench residues");
    assert!(
        prod1.re_wrapped_rmse_rad < 1e-12,
        "re_wrapped_rmse_rad too high: {}",
        prod1.re_wrapped_rmse_rad
    );

    // SHA-256 bit-identical determinism across independent runs.
    let hash_f32 = |arr: &[f32]| -> [u8; 32] {
        let mut h = Sha256::new();
        for &v in arr {
            h.update(v.to_bits().to_le_bytes());
        }
        h.finalize().into()
    };
    assert_eq!(
        hash_f32(&prod1.unwrapped_phase),
        hash_f32(&prod2.unwrapped_phase)
    );
    assert_eq!(
        hash_f32(&prod1.los_displacement_mm),
        hash_f32(&prod2.los_displacement_mm)
    );

    // Exact cross-trench accuracy (0 rad jump) & MintPy LOS sign parity.
    let ref_true = true_phase[12 * w + 12];
    let mut max_err = 0.0f64;
    for r in 0..h {
        for c in 0..w {
            let idx = r * w + c;
            if coh[idx] < 0.85 {
                continue;
            }
            let u = prod1.unwrapped_phase[idx];
            assert!(u.is_finite());
            let err = (u as f64 - (true_phase[idx] - ref_true)).abs();
            if err > max_err {
                max_err = err;
            }
            let expected_los = phase_to_los_mm(u as f64, lambda);
            assert!((prod1.los_displacement_mm[idx] as f64 - expected_los).abs() < 1e-4);
        }
    }
    assert!(max_err < 1e-4, "max cross-trench unwrap error: {max_err}");

    // Exercise multi-tile Stage 2 + Stage 3 seam merge + Stage 3b macro balancing directly.
    let tiled_cfg = UnwrapConfig {
        mcf_tile_size: 64,
        ..cfg
    };
    let tiled = McfUnwrapper::new(McfConfig::from_unwrap_config(&tiled_cfg))
        .unwrap_2d(w, h, &wrapped, &coh, lambda, &tiled_cfg)
        .unwrap();
    assert!(tiled.re_wrapped_rmse_rad < 1e-12);
    let mut max_tiled_err = 0.0f64;
    for r in 0..h {
        for c in 0..w {
            let idx = r * w + c;
            if coh[idx] < 0.85 {
                continue;
            }
            let err = (tiled.unwrapped_phase[idx] as f64 - (true_phase[idx] - ref_true)).abs();
            if err > max_tiled_err {
                max_tiled_err = err;
            }
        }
    }
    assert!(
        max_tiled_err < 1e-4,
        "max tiled MCF unwrap error: {max_tiled_err}"
    );
}

#[test]
fn mcf_unwrap_falls_back_to_qgff_on_tiny_budget() {
    use insar_burst_l2::{
        unwrap_phase_2d, wrap_principal, UnwrapConfig, UnwrapMethod, MCF_FALLBACK_WARNING,
    };

    let w = 96usize;
    let h = 96usize;
    let mut wrapped = vec![0.0f32; w * h];
    let coh = vec![0.8f32; w * h];
    // Four exact, isolated vortex residues separated by 48 px (cannot cancel at d<=2).
    for r in 0..h {
        for c in 0..w {
            let x = c as f64;
            let y = r as f64;
            let p = (y - 24.0).atan2(x - 24.0)
                - (y - 24.0).atan2(x - 72.0)
                - (y - 72.0).atan2(x - 24.0)
                + (y - 72.0).atan2(x - 72.0);
            wrapped[r * w + c] = wrap_principal(p) as f32;
        }
    }
    let cfg = UnwrapConfig {
        coherence_threshold: 0.25,
        min_component_pixels: 32,
        keep_secondary_components: true,
        reference_pixel: Some([5, 5]),
        method: UnwrapMethod::Mcf,
        mcf_tile_size: 512,
        mcf_max_iters_per_tile: 1,
    };
    let (prod, name, warn) = unwrap_phase_2d(w, h, &wrapped, &coh, 0.055_465_76, &cfg).unwrap();
    assert_eq!(name, "rust_quality_guided_flood_fill");
    assert_eq!(warn.as_deref(), Some(MCF_FALLBACK_WARNING));
    assert!(prod.re_wrapped_rmse_rad < 1e-5);
}

#[test]
fn mcf_m1_dipole_across_narrow_coherent_bridge_not_torn() {
    use insar_burst_l2::{unwrap_phase_2d, wrap_principal, UnwrapConfig, UnwrapMethod};

    let w = 64usize;
    let h = 64usize;
    let mut wrapped = vec![0.0f32; w * h];
    let mut coh = vec![0.05f32; w * h];

    // Two wide coherent plateaus (left and right) connected by a 1-px-high coherent bridge
    // across row r = 32, flanked above and below by cost==1 low-coherence corridors reaching E.
    for r in 0..h {
        for c in 0..w {
            let idx = r * w + c;
            if ((12..=52).contains(&r) && (c <= 28 || c >= 35)) || r == 32 {
                coh[idx] = 0.90;
            }
            // Place opposite vortex residues at dual cells (31, 31) and (32, 31), separated by
            // the single horizontal coherent bridge edge (32, 31) -> (32, 32).
            let y = r as f64;
            let x = c as f64;
            let p = (y - 31.5).atan2(x - 31.5) - (y - 32.5).atan2(x - 31.5);
            wrapped[idx] = wrap_principal(p) as f32;
        }
    }

    let cfg = UnwrapConfig {
        coherence_threshold: 0.25,
        min_component_pixels: 32,
        keep_secondary_components: true,
        reference_pixel: Some([32, 10]),
        method: UnwrapMethod::Mcf,
        mcf_tile_size: 512,
        mcf_max_iters_per_tile: 250_000,
    };
    let (prod, name, warn) = unwrap_phase_2d(w, h, &wrapped, &coh, 0.055_465_76, &cfg).unwrap();
    assert_eq!(name, "rust_costantini_mcf");
    assert!(warn.is_none());
    assert!(prod.re_wrapped_rmse_rad < 1e-12);

    // M-1: bridge edge (32, 31) -> (32, 32) must NOT be torn by a 2pi cut (Stage 1 must leave it
    // at flow 0 so SSP routes both residues cheaply into the flanking cost==1 voids).
    let i_l = 32 * w + 31;
    let i_r = 32 * w + 32;
    assert!(prod.unwrapped_phase[i_l].is_finite() && prod.unwrapped_phase[i_r].is_finite());
    let du = prod.unwrapped_phase[i_r] as f64 - prod.unwrapped_phase[i_l] as f64;
    let dw = wrap_principal(wrapped[i_r] as f64 - wrapped[i_l] as f64);
    assert!(
        (du - dw).abs() < 1e-4,
        "bridge edge was torn: du={du:.4}, dw={dw:.4}"
    );
}

#[test]
fn mcf_m2_tiled_negative_sum_drains_to_outer_ground_without_center_cut() {
    use insar_burst_l2::{unwrap_phase_2d, wrap_principal, UnwrapConfig, UnwrapMethod};

    let w = 160usize;
    let h = 160usize;
    let mut wrapped = vec![0.0f32; w * h];
    let coh = vec![0.92f32; w * h];

    // 1 positive residue near top border (y=4.5) and 2 negative residues near bottom border
    // (y=154.5), yielding net sum(supply) < 0.
    for r in 0..h {
        for c in 0..w {
            let y = r as f64;
            let x = c as f64;
            let p = -(y - 4.5).atan2(x - 80.5)
                + (y - 154.5).atan2(x - 60.5)
                + (y - 154.5).atan2(x - 100.5);
            wrapped[r * w + c] = wrap_principal(p) as f32;
        }
    }

    let cfg = UnwrapConfig {
        coherence_threshold: 0.25,
        min_component_pixels: 64,
        keep_secondary_components: true,
        reference_pixel: Some([80, 80]),
        method: UnwrapMethod::Mcf,
        mcf_tile_size: 64,
        mcf_max_iters_per_tile: 250_000,
    };
    let (prod, name, warn) = unwrap_phase_2d(w, h, &wrapped, &coh, 0.055_465_76, &cfg).unwrap();
    assert_eq!(name, "rust_costantini_mcf");
    assert!(warn.is_none());
    assert!(prod.re_wrapped_rmse_rad < 1e-12);

    // M-2: peripheral residues must drain to outer ground E, leaving the coherent center uncut.
    for r in 55..105 {
        for c in 55..105 {
            let i0 = r * w + c;
            let i1 = i0 + 1;
            let du = prod.unwrapped_phase[i1] as f64 - prod.unwrapped_phase[i0] as f64;
            let dw = wrap_principal(wrapped[i1] as f64 - wrapped[i0] as f64);
            assert!(
                (du - dw).abs() < 1e-4,
                "unexpected center cut at ({r},{c}): du={du:.4}, dw={dw:.4}"
            );
            let i2 = i0 + w;
            let dv = prod.unwrapped_phase[i2] as f64 - prod.unwrapped_phase[i0] as f64;
            let dy = wrap_principal(wrapped[i2] as f64 - wrapped[i0] as f64);
            assert!(
                (dv - dy).abs() < 1e-4,
                "unexpected center cut at ({r},{c}) vertical: dv={dv:.4}, dy={dy:.4}"
            );
        }
    }
}

#[test]
fn mintpy_los_enu_angles_and_target_grid_and_u8_geotiff() {
    use insar_burst_l2::{
        compute_los_enu_angles, compute_spacecraft_heading_deg, llh_to_ecef,
        write_wgs84_u8_geotiff, TargetGrid,
    };

    // Place a ground target at Xiongba latitude/longitude (31.02 N, 98.98 E, 3500 m)
    // and a right-looking descending satellite ~700 km overhead and offset East by ~680 km
    // (off-nadir ~44 deg, typical IW3).
    let lat = 31.02;
    let lon = 98.98;
    let gnd = llh_to_ecef(lat, lon, 3500.0);
    let sat = llh_to_ecef(lat, lon + 6.8, 700_000.0);
    let (lv_theta, lv_phi) = compute_los_enu_angles(gnd, sat, lat, lon);
    let inc_deg = 90.0 - (lv_theta as f64).to_degrees();
    assert!(
        (29.0..=50.0).contains(&inc_deg),
        "expected IW-range incidence angle, got {inc_deg:.2} deg"
    );
    assert!(
        (lv_phi as f64).abs() < 0.25,
        "expected ground-to-sat East azimuth near 0 rad, got {lv_phi:.4} rad"
    );

    // Descending spacecraft heading moving southward (-v_n) with slight west tilt (-v_e).
    let (sin_lat, cos_lat) = lat.to_radians().sin_cos();
    let (sin_lon, cos_lon) = lon.to_radians().sin_cos();
    let e_e = [-sin_lon, cos_lon, 0.0];
    let e_n = [-sin_lat * cos_lon, -sin_lat * sin_lon, cos_lat];
    let vel = [
        -7500.0 * e_n[0] - 1600.0 * e_e[0],
        -7500.0 * e_n[1] - 1600.0 * e_e[1],
        -7500.0 * e_n[2] - 1600.0 * e_e[2],
    ];
    let heading = compute_spacecraft_heading_deg(llh_to_ecef(lat, lon, 700_000.0), vel);
    assert!(
        heading < -150.0 && heading > -180.0,
        "expected descending heading in (-180, -150), got {heading:.2}"
    );

    // Shared TargetGrid intersection produces identical bbox across epochs.
    let g = TargetGrid::from_intersection_bboxes(
        &[[98.2, 30.9, 99.1, 31.3], [98.25, 30.95, 99.15, 31.35]],
        0.001,
    )
    .expect("valid intersection");
    assert!((g.west_deg - 98.25).abs() < 1e-12);
    assert!((g.north_deg - 31.3).abs() < 1e-12);
    assert_eq!(g.width, 850);
    assert_eq!(g.height, 350);

    // Disjoint bboxes must fail closed.
    assert!(TargetGrid::from_intersection_bboxes(
        &[[0.0, 0.0, 1.0, 1.0], [2.0, 2.0, 3.0, 3.0]],
        0.001
    )
    .is_err());

    // Classic UInt8 GeoTIFF writer emits valid little-endian TIFF header + BitsPerSample=8.
    let out_tif = std::env::temp_dir().join(format!("eostage_u8_test_{}.tif", std::process::id()));
    let data = vec![0u8, 1, 1, 2, 0, 1];
    write_wgs84_u8_geotiff(&out_tif, 3, 2, &data, 98.25, 31.3, 0.001, 0.001)
        .expect("write u8 geotiff");
    let raw = std::fs::read(&out_tif).expect("read u8 geotiff");
    let _ = std::fs::remove_file(&out_tif);
    assert_eq!(&raw[0..4], b"II*\0");
    assert!(raw.ends_with(&data), "pixel payload must appear verbatim");
}

#[test]
fn hyp3_compat_stem_and_pair_export_match_mintpy_prep_hyp3() {
    use insar_burst_l2::{
        format_hyp3_compat_stem, write_mintpy_hyp3_compat_pair, GeocodedProduct, MintpyPairMetadata,
    };
    let (m_meta, s_meta) = make_synthetic_pair_meta(35.0, 0.0, 64, 64);
    let m_orbit = m_meta.build_orbit_interpolator().expect("orbit");
    let stem = format_hyp3_compat_stem(&m_meta, &s_meta, 12.0, "xiongba_seed").expect("stem");
    assert_eq!(stem.len(), 60, "unexpected stem length for {stem}");
    assert!(
        stem.contains("_VVP012_INT40_G_ueF_") || stem.contains("_HHP012_INT40_G_ueF_"),
        "unexpected stem {stem}"
    );
    assert!(stem.starts_with("S1"), "unexpected stem {stem}");
    let suffix = stem.rsplit('_').next().unwrap();
    assert_eq!(suffix.len(), 4);
    assert!(suffix
        .chars()
        .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_lowercase()));

    let dir = make_temp_dir("mintpy_pair_export");
    let n = 6usize;
    let geo = GeocodedProduct {
        width: 3,
        height: 2,
        west_deg: 98.25,
        south_deg: 31.298,
        east_deg: 98.253,
        north_deg: 31.3,
        resolution_deg: 0.001,
        los_displacement_mm: vec![-1.0; n],
        unwrapped_phase: vec![0.25; n],
        wrapped_phase: vec![0.25; n],
        coherence: vec![0.8; n],
        conn_comp: Some(vec![0, 1, 1, 1, 2, 1]),
        dem_hae_m: Some(vec![3500.0; n]),
        lv_theta_rad: Some(vec![0.8; n]),
        lv_phi_rad: Some(vec![0.05; n]),
        valid_pixel_ratio: 1.0,
        dem_fallback_ratio: 0.0,
    };
    let written = write_mintpy_hyp3_compat_pair(
        &dir,
        &stem,
        &geo,
        &MintpyPairMetadata {
            master_meta: &m_meta,
            master_orbit: &m_orbit,
            secondary_meta: &s_meta,
            perp_baseline_m: 35.0,
            multilook_range: 10,
            multilook_azimuth: 2,
            unwrap_method_label: "rust_costantini_mcf",
        },
    )
    .expect("export mintpy pair");
    assert_eq!(written.len(), 7);
    for fname in &written {
        assert!(dir.join(fname).is_file(), "missing {fname}");
    }
    let txt = std::fs::read_to_string(dir.join(format!("{stem}.txt"))).expect("read txt");
    for key in [
        "Reference Granule:",
        "Reference Orbit Number:",
        "UTC time:",
        "Azimuth looks: 2",
        "Range looks: 10",
        "Earth radius at nadir:",
        "Spacecraft height:",
        "Slant range near:",
        "Heading:",
        "Baseline: 35.000",
        "Unwrapping type: rust_costantini_mcf",
    ] {
        assert!(txt.contains(key), "missing key '{key}' in:\n{txt}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sbas_preflight_requires_two_epochs() {
    use insar_burst_l2::{preflight_local_sbas_stack, LocalSbasStackRequest};
    let req = LocalSbasStackRequest {
        epochs: Vec::new(),
        dem_path: None,
        output_dir: std::env::temp_dir().join("eostage_sbas_empty"),
        network: Default::default(),
    };
    assert!(preflight_local_sbas_stack(&req).is_err());
}

#[test]
fn hyp3_compat_export_preserves_truthful_polarization_and_mode() {
    use insar_burst_l2::{
        format_hyp3_compat_stem, write_mintpy_hyp3_compat_pair, GeocodedProduct, MintpyPairMetadata,
    };
    use insar_s1_safe::types::Polarization;

    let (mut m_meta, mut s_meta) = make_synthetic_pair_meta(25.0, 0.0, 64, 64);
    // Cross-pol VH / HV must fail closed because MintPy 1.6.4 prep_hyp3 accepts VV/HH only.
    for cross in [Polarization::VH, Polarization::HV] {
        m_meta.polarization = cross;
        s_meta.polarization = cross;
        let err = format_hyp3_compat_stem(&m_meta, &s_meta, 12.0, "xpol_seed").unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("VV/HH") && msg.contains("prep_hyp3"),
            "err={msg}"
        );
        let m_orbit = m_meta.build_orbit_interpolator().expect("orbit");
        let geo_dummy = GeocodedProduct {
            width: 2,
            height: 2,
            west_deg: 98.25,
            south_deg: 31.298,
            east_deg: 98.252,
            north_deg: 31.3,
            resolution_deg: 0.001,
            los_displacement_mm: vec![0.0; 4],
            unwrapped_phase: vec![0.0; 4],
            wrapped_phase: vec![0.0; 4],
            coherence: vec![0.9; 4],
            conn_comp: Some(vec![1; 4]),
            dem_hae_m: Some(vec![3500.0; 4]),
            lv_theta_rad: Some(vec![0.8; 4]),
            lv_phi_rad: Some(vec![0.0; 4]),
            valid_pixel_ratio: 1.0,
            dem_fallback_ratio: 0.0,
        };
        let export_dir = make_temp_dir("mintpy_xpol_reject");
        let export_err = write_mintpy_hyp3_compat_pair(
            &export_dir,
            "S1AA_20201011T232122_20201104T232122_VHP012_INT40_G_ueF_1234",
            &geo_dummy,
            &MintpyPairMetadata {
                master_meta: &m_meta,
                master_orbit: &m_orbit,
                secondary_meta: &s_meta,
                perp_baseline_m: 25.0,
                multilook_range: 10,
                multilook_azimuth: 2,
                unwrap_method_label: "rust_costantini_mcf",
            },
        )
        .unwrap_err();
        assert!(export_err.to_string().contains("VV/HH"));
        let _ = std::fs::remove_dir_all(&export_dir);
    }

    // Co-pol VV -> VVP + 1SDV.
    m_meta.polarization = Polarization::VV;
    s_meta.polarization = Polarization::VV;
    let vv_stem = format_hyp3_compat_stem(&m_meta, &s_meta, 12.0, "vv_seed").expect("vv stem");
    assert!(vv_stem.contains("_VVP012_INT40_G_ueF_"), "stem={vv_stem}");

    // Co-pol HH -> HHP + 1SDH.
    m_meta.polarization = Polarization::HH;
    s_meta.polarization = Polarization::HH;
    let hh_stem = format_hyp3_compat_stem(&m_meta, &s_meta, 12.0, "hh_seed").expect("hh stem");
    assert!(hh_stem.contains("_HHP012_INT40_G_ueF_"), "stem={hh_stem}");
    let dir = make_temp_dir("mintpy_pol_hh");
    let m_orbit = m_meta.build_orbit_interpolator().expect("orbit");
    let n = 4usize;
    let geo = GeocodedProduct {
        width: 2,
        height: 2,
        west_deg: 98.25,
        south_deg: 31.298,
        east_deg: 98.252,
        north_deg: 31.3,
        resolution_deg: 0.001,
        los_displacement_mm: vec![0.0; n],
        unwrapped_phase: vec![0.0; n],
        wrapped_phase: vec![0.0; n],
        coherence: vec![0.9; n],
        conn_comp: Some(vec![1; n]),
        dem_hae_m: Some(vec![3500.0; n]),
        lv_theta_rad: Some(vec![0.8; n]),
        lv_phi_rad: Some(vec![0.0; n]),
        valid_pixel_ratio: 1.0,
        dem_fallback_ratio: 0.0,
    };
    write_mintpy_hyp3_compat_pair(
        &dir,
        &hh_stem,
        &geo,
        &MintpyPairMetadata {
            master_meta: &m_meta,
            master_orbit: &m_orbit,
            secondary_meta: &s_meta,
            perp_baseline_m: 25.0,
            multilook_range: 10,
            multilook_azimuth: 2,
            unwrap_method_label: "rust_costantini_mcf",
        },
    )
    .expect("export HH pair");
    let txt = std::fs::read_to_string(dir.join(format!("{hh_stem}.txt"))).expect("read txt");
    assert!(txt.contains("_IW_SLC__1SDH_"), "expected 1SDH in:\n{txt}");

    // Forged _VHP stem must also be rejected even when metadata polarization is co-pol.
    assert!(write_mintpy_hyp3_compat_pair(
        &dir,
        "S1AA_20201011T232122_20201104T232122_VHP012_INT40_G_ueF_1234",
        &geo,
        &MintpyPairMetadata {
            master_meta: &m_meta,
            master_orbit: &m_orbit,
            secondary_meta: &s_meta,
            perp_baseline_m: 25.0,
            multilook_range: 10,
            multilook_azimuth: 2,
            unwrap_method_label: "rust_costantini_mcf",
        },
    )
    .is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[allow(clippy::too_many_arguments)]
fn synth_subswath_geo(
    w: usize,
    h: usize,
    col_start: usize,
    col_end: usize,
    cycle_shift: i32,
    subcycle_bias: f64,
    coh_override_fn: impl Fn(usize, usize) -> f32,
    phase_fn: impl Fn(usize, usize) -> f64,
) -> GeocodedProduct {
    let total = w * h;
    let res = DEFAULT_MULTI_SUBSWATH_GEOCODE_RESOLUTION_DEG;
    let mut unwrapped_phase = vec![f32::NAN; total];
    let mut wrapped_phase = vec![f32::NAN; total];
    let mut los_displacement_mm = vec![f32::NAN; total];
    let mut coherence = vec![f32::NAN; total];
    let mut conn_comp = vec![0u8; total];
    let mut dem_hae_m = vec![f32::NAN; total];
    let mut lv_theta_rad = vec![f32::NAN; total];
    let mut lv_phi_rad = vec![f32::NAN; total];
    let two_pi = 2.0 * std::f64::consts::PI;
    let shift = (cycle_shift as f64) * two_pi + subcycle_bias;
    let wl = 0.055_465_76_f64;
    let mut valid = 0usize;
    for r in 0..h {
        for c in col_start..col_end {
            let p = r * w + c;
            let phi = phase_fn(r, c);
            let shifted = phi + shift;
            unwrapped_phase[p] = shifted as f32;
            wrapped_phase[p] = wrap_principal(phi) as f32;
            los_displacement_mm[p] = phase_to_los_mm(shifted, wl) as f32;
            coherence[p] = coh_override_fn(r, c);
            conn_comp[p] = 1;
            dem_hae_m[p] = 4200.0 + (r as f32) * 1.5 + (c as f32) * 0.8;
            lv_theta_rad[p] = 0.88 - (c as f32) * 0.001;
            lv_phi_rad[p] = -2.92;
            valid += 1;
        }
    }
    GeocodedProduct {
        width: w,
        height: h,
        west_deg: 87.0,
        south_deg: 28.0 - (h as f64) * res,
        east_deg: 87.0 + (w as f64) * res,
        north_deg: 28.0,
        resolution_deg: res,
        los_displacement_mm,
        unwrapped_phase,
        wrapped_phase,
        coherence,
        conn_comp: Some(conn_comp),
        dem_hae_m: Some(dem_hae_m),
        lv_theta_rad: Some(lv_theta_rad),
        lv_phi_rad: Some(lv_phi_rad),
        valid_pixel_ratio: valid as f64 / total as f64,
        dem_fallback_ratio: 0.0,
    }
}

#[test]
fn target_grid_from_union_bboxes_validates_and_rejects_oversized() {
    let ok = TargetGrid::from_union_bboxes(
        &[[86.0, 28.0, 86.5, 28.5], [86.4, 28.0, 87.0, 28.5]],
        DEFAULT_MULTI_SUBSWATH_GEOCODE_RESOLUTION_DEG,
    )
    .expect("valid union grid");
    assert!(ok.width > 2000 && ok.height > 1000);
    assert!(ok.west_deg < 86.0 && ok.east_deg() > 87.0);

    // Empty / non-finite / degenerate / oversized (>64M px) must all fail closed.
    assert!(TargetGrid::from_union_bboxes(&[], 0.001).is_err());
    assert!(TargetGrid::from_union_bboxes(&[[f64::NAN, 28.0, 86.5, 28.5]], 0.001).is_err());
    assert!(TargetGrid::from_union_bboxes(&[[86.5, 28.0, 86.0, 28.5]], 0.001).is_err());
    assert!(
        TargetGrid::from_union_bboxes(&[[80.0, 20.0, 95.0, 35.0]], 0.000_277_777_777_777_777_8)
            .is_err(),
        "oversized grid > 64M px must be rejected"
    );
}

#[test]
fn merge_geocoded_subswaths_iw1_iw2_iw3_recovers_exact_cycles_and_is_deterministic() {
    let w = 90usize;
    let h = 24usize;
    let wl = 0.055_465_76_f64;
    let phase_fn = |r: usize, c: usize| -> f64 {
        let x = (c as f64 - 45.0) / 14.0;
        let y = (r as f64 - 12.0) / 6.0;
        0.08 * (c as f64) + 7.5 * (-(x * x + y * y)).exp()
    };
    // ~30% low-coherence noise in overlap bands to test robust median rejection.
    let coh_fn = |r: usize, c: usize| -> f32 {
        if ((r * 7 + c * 13) % 10) < 3 {
            0.20
        } else {
            0.82
        }
    };

    let iw1 = synth_subswath_geo(w, h, 0, 38, 3, 0.015, coh_fn, phase_fn);
    let iw2 = synth_subswath_geo(w, h, 26, 64, 0, 0.0, coh_fn, phase_fn);
    let iw3 = synth_subswath_geo(w, h, 52, 90, -2, -0.012, coh_fn, phase_fn);

    let cfg = SubswathMergeConfig::default();
    let (m1, qc1) =
        merge_geocoded_subswaths(&[("IW3", &iw3), ("IW1", &iw1), ("IW2", &iw2)], wl, &cfg)
            .expect("merge unordered IW3/IW1/IW2");
    let (m2, qc2) =
        merge_geocoded_subswaths(&[("IW1", &iw1), ("IW2", &iw2), ("IW3", &iw3)], wl, &cfg)
            .expect("merge canonical IW1/IW2/IW3");

    assert_eq!(qc1.anchor_subswath, "IW2");
    assert_eq!(qc1.subswaths, vec!["IW1", "IW2", "IW3"]);
    assert!(
        qc1.warnings.is_empty(),
        "unexpected warnings: {:?}",
        qc1.warnings
    );
    assert_eq!(qc1, qc2, "QC report must be independent of input ordering");

    let s1 = qc1
        .seams
        .iter()
        .find(|s| s.target_subswath == "IW1")
        .unwrap();
    let s3 = qc1
        .seams
        .iter()
        .find(|s| s.target_subswath == "IW3")
        .unwrap();
    assert_eq!(s1.applied_integer_cycles, 3);
    assert_eq!(s3.applied_integer_cycles, -2);
    assert!(s1.post_align_residual_rad.abs() < 0.05);
    assert!(s3.post_align_residual_rad.abs() < 0.05);
    assert!(s1.aligned_ok && s3.aligned_ok);

    // Every pixel must be unified to conn_comp == 1 and match bit-deterministically.
    assert_eq!(m1.unwrapped_phase, m2.unwrapped_phase);
    assert_eq!(m1.wrapped_phase, m2.wrapped_phase);
    assert_eq!(m1.los_displacement_mm, m2.los_displacement_mm);
    assert!(m1.conn_comp.as_ref().unwrap().iter().all(|&v| v == 1));

    // Check wrapped phase continuity across IW1/IW2 seam (col 31..33) even across +/-pi wraps.
    for r in 0..h {
        let p_l = m1.wrapped_phase[r * w + 31] as f64;
        let p_r = m1.wrapped_phase[r * w + 32] as f64;
        let d_wrap = wrap_principal(p_r - p_l).abs();
        let expected_d = wrap_principal(phase_fn(r, 32) - phase_fn(r, 31)).abs();
        assert!(
            (d_wrap - expected_d).abs() < 0.08,
            "seam wrapped jump at row {r}: got {d_wrap:.4}, expected {expected_d:.4}"
        );
    }

    // Verify MidlineHardCut also succeeds cleanly.
    let (mh, qch) = merge_geocoded_subswaths(
        &[("IW1", &iw1), ("IW2", &iw2), ("IW3", &iw3)],
        wl,
        &SubswathMergeConfig {
            blend_mode: SeamBlendMode::MidlineHardCut,
            ..cfg
        },
    )
    .expect("MidlineHardCut merge");
    assert_eq!(qch.anchor_subswath, "IW2");
    assert!(mh.los_displacement_mm.iter().all(|v| v.is_finite()));
}

#[test]
fn merge_geocoded_subswaths_emits_low_overlap_and_high_residual_warnings() {
    let w = 60usize;
    let h = 20usize;
    let wl = 0.055_465_76_f64;
    let iw1 = synth_subswath_geo(w, h, 0, 34, 1, 0.9, |_, _| 0.85, |_, c| 0.05 * c as f64);
    let iw2 = synth_subswath_geo(w, h, 30, 60, 0, 0.0, |_, _| 0.85, |_, c| 0.05 * c as f64);
    let (_m, qc) = merge_geocoded_subswaths(
        &[("IW1", &iw1), ("IW2", &iw2)],
        wl,
        &SubswathMergeConfig {
            min_overlap_pixels: 200,
            residual_warn_rad: 0.35,
            ..SubswathMergeConfig::default()
        },
    )
    .expect("merge with warnings");
    assert!(qc
        .warnings
        .contains(&"SUBSWATH_LOW_OVERLAP_COHERENCE".to_string()));
    assert!(qc
        .warnings
        .contains(&"SUBSWATH_SEAM_RESIDUAL_HIGH".to_string()));
    assert!(qc.seams[0].post_align_residual_rad.abs() > 0.35);
    assert!(
        !qc.seams[0].aligned_ok,
        "low-overlap seam must fail closed as aligned_ok=false"
    );
    assert_eq!(qc.seams[0].applied_integer_cycles, 0);
}

#[test]
fn real_unwrap_subswaths_with_distinct_ref_wrapped_phase_merge_with_zero_subcycle_error() {
    // [Codex M1 / Dingri proof] Two subswaths unwrapped independently with very different
    // reference pixels (hence different fractional reference wrapped phases) must align to
    // < 0.05 rad residual using strict integer-cycle shifts (allow_subcycle_bias = false)!
    let w = 80usize;
    let h = 24usize;
    let wl = 0.055_465_76_f64;
    let res = DEFAULT_MULTI_SUBSWATH_GEOCODE_RESOLUTION_DEG;
    let true_phase = |r: usize, c: usize| -> f64 { 0.16 * (c as f64) + 0.09 * (r as f64) - 2.3 };
    let make_wrapped_and_coh = |c0: usize, c1: usize| -> (Vec<f32>, Vec<f32>) {
        let lw = c1 - c0;
        let mut wrap = vec![f32::NAN; lw * h];
        let mut coh = vec![f32::NAN; lw * h];
        for r in 0..h {
            for lc in 0..lw {
                let c = c0 + lc;
                wrap[r * lw + lc] = wrap_principal(true_phase(r, c)) as f32;
                coh[r * lw + lc] = 0.88;
            }
        }
        (wrap, coh)
    };

    // IW1 covers cols 0..48 (ref at [2, 3]), IW2 covers cols 30..80 (ref at [15, 25] -> global [15, 55]).
    let (w1, c1) = make_wrapped_and_coh(0, 48);
    let (w2, c2) = make_wrapped_and_coh(30, 80);
    let (u1, _, _) = unwrap_phase_2d(
        48,
        h,
        &w1,
        &c1,
        wl,
        &UnwrapConfig {
            method: UnwrapMethod::QualityGuided,
            reference_pixel: Some([2, 3]),
            ..UnwrapConfig::default()
        },
    )
    .expect("unwrap IW1");
    let (u2, _, _) = unwrap_phase_2d(
        50,
        h,
        &w2,
        &c2,
        wl,
        &UnwrapConfig {
            method: UnwrapMethod::QualityGuided,
            reference_pixel: Some([15, 25]),
            ..UnwrapConfig::default()
        },
    )
    .expect("unwrap IW2");
    assert!(
        (wrap_principal(u1.reference_wrapped_phase_rad - u2.reference_wrapped_phase_rad)).abs()
            > 0.8,
        "test fixture must have meaningfully different fractional ref wrapped phases"
    );

    let grid = TargetGrid {
        west_deg: 87.0,
        north_deg: 28.0,
        width: w,
        height: h,
        resolution_deg: res,
    };
    let cc1: Vec<u8> = u1.conn_comp.iter().map(|&v| v as u8).collect();
    let cc2: Vec<u8> = u2.conn_comp.iter().map(|&v| v as u8).collect();
    let (merged, qc) = merge_geocoded_subswath_inputs(
        &[
            GeocodedSubswathInput {
                subswath: "IW1",
                grid,
                row_offset: 0,
                col_offset: 0,
                local_height: h,
                local_width: 48,
                unwrapped_phase: &u1.unwrapped_phase,
                wrapped_phase: &w1,
                coherence: &c1,
                conn_comp: Some(&cc1),
                dem_hae_m: None,
                lv_theta_rad: None,
                lv_phi_rad: None,
                reference_wrapped_phase_rad: u1.reference_wrapped_phase_rad,
                inside_pixel_count: (48 * h) as u64,
                dem_fallback_count: 0,
            },
            GeocodedSubswathInput {
                subswath: "IW2",
                grid,
                row_offset: 0,
                col_offset: 30,
                local_height: h,
                local_width: 50,
                unwrapped_phase: &u2.unwrapped_phase,
                wrapped_phase: &w2,
                coherence: &c2,
                conn_comp: Some(&cc2),
                dem_hae_m: None,
                lv_theta_rad: None,
                lv_phi_rad: None,
                reference_wrapped_phase_rad: u2.reference_wrapped_phase_rad,
                inside_pixel_count: (50 * h) as u64,
                dem_fallback_count: 0,
            },
        ],
        wl,
        &SubswathMergeConfig::default(),
    )
    .expect("merge real-unwrapped subswaths");

    assert!(
        qc.warnings.is_empty(),
        "unexpected warnings: {:?}",
        qc.warnings
    );
    assert!(qc.seams[0].aligned_ok);
    assert!(
        qc.seams[0].post_align_residual_rad.abs() < 0.05,
        "expected < 0.05 rad residual, got {}",
        qc.seams[0].post_align_residual_rad
    );
    assert!(!qc.seams[0].used_subcycle_bias);
    assert!(merged.conn_comp.as_ref().unwrap().iter().all(|&v| v == 1));
    // Anchor is IW2 (50 > 48 px): merged phase at IW2's reference pixel (row 15, col 55) must be ~0!
    assert!(
        merged.unwrapped_phase[15 * w + 55].abs() < 1e-4,
        "merged mosaic must stay zeroed at anchor ref pixel"
    );
}

#[test]
fn merge_subswath_inputs_rejects_short_conn_comp_and_keeps_low_overlap_unaligned() {
    let grid = TargetGrid {
        west_deg: 87.0,
        north_deg: 28.0,
        width: 20,
        height: 10,
        resolution_deg: 0.001,
    };
    let good_u = vec![0.0f32; 200];
    let good_w = vec![0.0f32; 200];
    let good_c = vec![0.9f32; 200];
    let short_cc = vec![1u8; 50];
    // [Codex m3] Short optional conn_comp buffer must fail closed without panic.
    assert!(merge_geocoded_subswath_inputs(
        &[
            GeocodedSubswathInput {
                subswath: "IW1",
                grid,
                row_offset: 0,
                col_offset: 0,
                local_height: 10,
                local_width: 20,
                unwrapped_phase: &good_u,
                wrapped_phase: &good_w,
                coherence: &good_c,
                conn_comp: Some(&short_cc),
                dem_hae_m: None,
                lv_theta_rad: None,
                lv_phi_rad: None,
                reference_wrapped_phase_rad: 0.0,
                inside_pixel_count: 200,
                dem_fallback_count: 0,
            },
            GeocodedSubswathInput {
                subswath: "IW2",
                grid,
                row_offset: 0,
                col_offset: 0,
                local_height: 10,
                local_width: 20,
                unwrapped_phase: &good_u,
                wrapped_phase: &good_w,
                coherence: &good_c,
                conn_comp: None,
                dem_hae_m: None,
                lv_theta_rad: None,
                lv_phi_rad: None,
                reference_wrapped_phase_rad: 0.0,
                inside_pixel_count: 200,
                dem_fallback_count: 0,
            },
        ],
        0.05546576,
        &SubswathMergeConfig::default(),
    )
    .is_err());

    // Low-overlap seams (1 <= hi_count < min_overlap_pixels) must set aligned_ok=false, keep secondary cc >= 2, and NOT feather!
    let mut u1 = vec![f32::NAN; 10 * 12];
    let mut w1 = vec![f32::NAN; 10 * 12];
    let mut c1 = vec![f32::NAN; 10 * 12];
    let mut cc1 = vec![0u8; 10 * 12];
    for r in 0..10 {
        for lc in 0..12 {
            u1[r * 12 + lc] = 10.0; // Deliberately huge offset vs IW2=0.0
            w1[r * 12 + lc] = 0.0;
            c1[r * 12 + lc] = 0.85;
            cc1[r * 12 + lc] = 1;
        }
    }
    let mut u2 = vec![f32::NAN; 10 * 10];
    let mut w2 = vec![f32::NAN; 10 * 10];
    let mut c2 = vec![f32::NAN; 10 * 10];
    let mut cc2 = vec![0u8; 10 * 10];
    for r in 0..10 {
        for lc in 0..10 {
            u2[r * 10 + lc] = 0.0;
            w2[r * 10 + lc] = 0.0;
            c2[r * 10 + lc] = 0.85;
            cc2[r * 10 + lc] = 1;
        }
    }
    let (m, qc) = merge_geocoded_subswath_inputs(
        &[
            GeocodedSubswathInput {
                subswath: "IW1",
                grid,
                row_offset: 0,
                col_offset: 0,
                local_height: 10,
                local_width: 12,
                unwrapped_phase: &u1,
                wrapped_phase: &w1,
                coherence: &c1,
                conn_comp: Some(&cc1),
                dem_hae_m: None,
                lv_theta_rad: None,
                lv_phi_rad: None,
                reference_wrapped_phase_rad: 0.0,
                inside_pixel_count: 120,
                dem_fallback_count: 0,
            },
            GeocodedSubswathInput {
                subswath: "IW2",
                grid,
                row_offset: 0,
                col_offset: 10,
                local_height: 10,
                local_width: 10,
                unwrapped_phase: &u2,
                wrapped_phase: &w2,
                coherence: &c2,
                conn_comp: Some(&cc2),
                dem_hae_m: None,
                lv_theta_rad: None,
                lv_phi_rad: None,
                reference_wrapped_phase_rad: 0.0,
                inside_pixel_count: 100,
                dem_fallback_count: 0,
            },
        ],
        0.05546576,
        &SubswathMergeConfig {
            min_overlap_pixels: 50, // actual overlap = 20 px
            blend_mode: SeamBlendMode::CosineFeather { half_width_px: 6 },
            ..SubswathMergeConfig::default()
        },
    )
    .expect("low-overlap merge");
    assert!(!qc.seams[0].aligned_ok);
    assert!(qc
        .warnings
        .contains(&"SUBSWATH_LOW_OVERLAP_COHERENCE".to_string()));
    // Anchor is IW1 (120 px > 100 px): IW2 stays unaligned -> cc >= 2 on non-overlap col 15, and
    // NO linear feathering produces intermediate values strictly between 0.0 and 10.0!
    assert!(m.conn_comp.as_ref().unwrap()[5 * 20 + 15] >= 2);
    for &u in &m.unwrapped_phase {
        assert!(
            !u.is_finite() || (u - 0.0).abs() < 1e-4 || (u - 10.0).abs() < 1e-4,
            "unaligned low-overlap seam must hard-cut without feathering, found {u}"
        );
    }
}

#[test]
fn sbas_load_and_validate_rejects_non_empty_subswaths_fail_closed() {
    let base = make_temp_dir("sbas_sw_reject");
    let (mt, mx) = write_synthetic_burst_files(
        &base,
        "S1A",
        "IW1",
        "VV",
        "2026-10-19T11:50:24.000000",
        32,
        64,
        5,
    );
    let req = LocalSbasStackRequest {
        epochs: vec![
            LocalEpochBurstInput {
                date: None,
                tiff_path: mt.clone(),
                xml_path: mx.clone(),
                eof_path: None,
                burst_selector: None,
                subswaths: vec![LocalSubswathBursts {
                    subswath: "IW1".to_string(),
                    bursts: Vec::new(),
                }],
            },
            LocalEpochBurstInput {
                date: None,
                tiff_path: mt,
                xml_path: mx,
                eof_path: None,
                burst_selector: None,
                subswaths: Vec::new(),
            },
        ],
        dem_path: None,
        output_dir: base.join("out"),
        network: LocalStackNetworkConfig::default(),
    };
    let err = preflight_local_sbas_stack(&req).unwrap_err();
    assert!(
        err.to_string().to_ascii_lowercase().contains("mix")
            || err.to_string().contains("single-subswath"),
        "unexpected error: {err}"
    );
    assert!(!base.join("out").exists());
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn sbas_multi_subswath_contract_validation_and_unified_grid() {
    let base = make_temp_dir("sbas_ms_contract");
    let mk_b = |name: &str, sw: &str, pol: &str, iso: &str| {
        let d = base.join(name);
        fs::create_dir_all(&d).unwrap();
        write_synthetic_burst_files(&d, "S1A", sw, pol, iso, 32, 64, 9)
    };
    let (e1_iw2_t, e1_iw2_x) = mk_b("e1_iw2", "IW2", "VV", "2026-10-19T11:50:24.000000");
    let (e1_iw3_t, e1_iw3_x) = mk_b("e1_iw3", "IW3", "VV", "2026-10-19T11:50:28.000000");
    let (e2_iw2_t, e2_iw2_x) = mk_b("e2_iw2", "IW2", "VV", "2026-10-31T11:50:24.000000");
    let (e2_iw3_t, e2_iw3_x) = mk_b("e2_iw3", "IW3", "VV", "2026-10-31T11:50:28.000000");
    let (e1_vh_t, e1_vh_x) = mk_b("e1_vh", "IW3", "VH", "2026-10-19T11:50:28.000000");
    let (e1_late_t, e1_late_x) = mk_b("e1_late", "IW3", "VV", "2026-10-19T11:55:24.000000");
    let (e2_iw1_t, e2_iw1_x) = mk_b("e2_iw1", "IW1", "VV", "2026-10-31T11:50:20.000000");

    let mk_ep = |t2: &Path, x2: &Path, sw_b: &str, t3: &Path, x3: &Path| LocalEpochBurstInput {
        date: None,
        tiff_path: PathBuf::new(),
        xml_path: PathBuf::new(),
        eof_path: None,
        burst_selector: None,
        subswaths: vec![
            LocalSubswathBursts {
                subswath: "IW2".to_owned(),
                bursts: vec![LocalEpochBurstInput {
                    date: None,
                    tiff_path: t2.to_path_buf(),
                    xml_path: x2.to_path_buf(),
                    eof_path: None,
                    burst_selector: None,
                    subswaths: Vec::new(),
                }],
            },
            LocalSubswathBursts {
                subswath: sw_b.to_owned(),
                bursts: vec![LocalEpochBurstInput {
                    date: None,
                    tiff_path: t3.to_path_buf(),
                    xml_path: x3.to_path_buf(),
                    eof_path: None,
                    burst_selector: None,
                    subswaths: Vec::new(),
                }],
            },
        ],
    };

    // Valid IW2+IW3 stack uses default 0.00036° when not explicit.
    let valid_req = LocalSbasStackRequest {
        epochs: vec![
            mk_ep(&e1_iw2_t, &e1_iw2_x, "IW3", &e1_iw3_t, &e1_iw3_x),
            mk_ep(&e2_iw2_t, &e2_iw2_x, "IW3", &e2_iw3_t, &e2_iw3_x),
        ],
        dem_path: None,
        output_dir: base.join("out_ok"),
        network: LocalStackNetworkConfig::default(),
    };
    let plan = preflight_local_sbas_stack(&valid_req).expect("valid multi-subswath preflight");
    assert_eq!(plan.subswaths, vec!["IW2".to_owned(), "IW3".to_owned()]);
    assert!(
        (plan.effective_geocode_resolution_deg - DEFAULT_MULTI_SUBSWATH_GEOCODE_RESOLUTION_DEG)
            .abs()
            < 1e-12
    );

    // Cross-pol VH rejected.
    let mut vh_req = valid_req.clone();
    vh_req.epochs[0] = mk_ep(&e1_iw2_t, &e1_iw2_x, "IW3", &e1_vh_t, &e1_vh_x);
    assert!(preflight_local_sbas_stack(&vh_req).is_err());

    // >120s time spread rejected.
    let mut late_req = valid_req.clone();
    late_req.epochs[0] = mk_ep(&e1_iw2_t, &e1_iw2_x, "IW3", &e1_late_t, &e1_late_x);
    assert!(preflight_local_sbas_stack(&late_req).is_err());

    // Mismatched cross-epoch subswath set rejected.
    let mut mismatch_req = valid_req.clone();
    mismatch_req.epochs[1] = mk_ep(&e2_iw2_t, &e2_iw2_x, "IW1", &e2_iw1_t, &e2_iw1_x);
    assert!(preflight_local_sbas_stack(&mismatch_req).is_err());

    // Duplicate burst inside same subswath rejected.
    let mut dup_req = valid_req.clone();
    let dup_b = dup_req.epochs[0].subswaths[0].bursts[0].clone();
    dup_req.epochs[0].subswaths[0].bursts.push(dup_b);
    assert!(preflight_local_sbas_stack(&dup_req).is_err());

    // 64M pixel guard rejects oversized grid with valid geocode_resolution_deg = 5e-5 (0.3°x0.8° => 96M px).
    let mut fine_req = valid_req.clone();
    fine_req.network.geocode_resolution_deg = 5e-5;
    fine_req.network.geocode_resolution_explicit = true;
    let fine_err = preflight_local_sbas_stack(&fine_req).unwrap_err();
    assert!(
        fine_err
            .to_string()
            .contains("exceeds safety limit 64000000"),
        "expected 64M safety limit error, got: {fine_err}"
    );

    // Non-anchor subswath burst orbit insufficiency & conflicting per-epoch EOFs fail closed.
    let mut bad_orb_req = valid_req.clone();
    let (short_orb_t, short_orb_x) = {
        let d = base.join("e1_iw3_short_orb");
        fs::create_dir_all(&d).unwrap();
        write_synthetic_burst_files(
            &d,
            "S1A",
            "IW3",
            "VV",
            "2026-10-19T11:50:28.000000",
            32,
            64,
            5,
        )
    };
    bad_orb_req.epochs[0].subswaths[1].bursts[0].tiff_path = short_orb_t;
    bad_orb_req.epochs[0].subswaths[1].bursts[0].xml_path = short_orb_x;
    assert!(preflight_local_sbas_stack(&bad_orb_req).is_err());

    let mk_eof = |name: &str, mission: &str, start_iso: &str| {
        let p = base.join(name);
        let t0 = UtcTimestamp::parse(start_iso).unwrap();
        let mut osv = String::new();
        for i in 0..9 {
            let dt = (i as f64 - 4.0) * 10.0;
            let t = t0.add_seconds(dt).unwrap();
            osv.push_str(&format!(
                "<OSV><UTC>UTC={}</UTC><X unit=\"m\">168800</X><Y unit=\"m\">6243100</Y><Z unit=\"m\">3318600</Z><VX unit=\"m/s\">1570</VX><VY unit=\"m/s\">-3530</VY><VZ unit=\"m/s\">6540</VZ></OSV>",
                t.format_iso_micros()
            ));
        }
        let eof = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<Earth_Explorer_File>
  <Earth_Explorer_Header><Fixed_Header><Mission>{mission}</Mission></Fixed_Header></Earth_Explorer_Header>
  <Data_Block><List_of_OSVs count="9">{osv}</List_of_OSVs></Data_Block>
</Earth_Explorer_File>"#
        );
        fs::write(&p, eof).unwrap();
        p
    };
    let eof_a = mk_eof("s1a_e1_a.EOF", "Sentinel-1A", "2026-10-19T11:50:24.000000");
    let eof_b = mk_eof("s1a_e1_b.EOF", "Sentinel-1A", "2026-10-19T11:50:24.000000");
    let mut conflict_eof_req = valid_req.clone();
    conflict_eof_req.epochs[0].subswaths[0].bursts[0].eof_path = Some(eof_a.clone());
    conflict_eof_req.epochs[0].subswaths[1].bursts[0].eof_path = Some(eof_b);
    let conflict_err = preflight_local_sbas_stack(&conflict_eof_req).unwrap_err();
    assert!(
        conflict_err.to_string().contains("conflicting EOF"),
        "expected conflicting EOF error, got: {conflict_err}"
    );

    // Nested-only EOF converges onto the epoch and preflight succeeds without top-level eof_path.
    let mut nested_eof_req = valid_req;
    nested_eof_req.epochs[0].subswaths[0].bursts[0].eof_path = Some(eof_a.clone());
    let plan_eof = preflight_local_sbas_stack(&nested_eof_req).expect("nested-only EOF preflight");
    assert_eq!(plan_eof.epochs[0].orbit_source, "esa_pod_eof");

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn sbas_multi_subswath_e2e_run_resume_and_nested_eof_parity() {
    let base = make_temp_dir("sbas_ms_e2e");
    let mk_b = |name: &str, sw: &str, iso: &str| {
        let d = base.join(name);
        fs::create_dir_all(&d).unwrap();
        write_synthetic_burst_files(&d, "S1A", sw, "VV", iso, 32, 64, 9)
    };
    let (e1_iw1_t, e1_iw1_x) = mk_b("e1_iw1", "IW1", "2026-10-19T11:50:24.000000");
    let (e1_iw2_t, e1_iw2_x) = mk_b("e1_iw2", "IW2", "2026-10-19T11:50:26.000000");
    let (e2_iw1_t, e2_iw1_x) = mk_b("e2_iw1", "IW1", "2026-10-31T11:50:24.000000");
    let (e2_iw2_t, e2_iw2_x) = mk_b("e2_iw2", "IW2", "2026-10-31T11:50:26.000000");

    let mk_eof = |name: &str, start_iso: &str| {
        let p = base.join(name);
        let t0 = UtcTimestamp::parse(start_iso).unwrap();
        let mut osv = String::new();
        for i in 0..9 {
            let dt = (i as f64 - 4.0) * 10.0;
            let t = t0.add_seconds(dt).unwrap();
            osv.push_str(&format!(
                "<OSV><UTC>UTC={}</UTC><X unit=\"m\">168800</X><Y unit=\"m\">6243100</Y><Z unit=\"m\">3318600</Z><VX unit=\"m/s\">1570</VX><VY unit=\"m/s\">-3530</VY><VZ unit=\"m/s\">6540</VZ></OSV>",
                t.format_iso_micros()
            ));
        }
        let eof = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<Earth_Explorer_File>
  <Earth_Explorer_Header><Fixed_Header><Mission>Sentinel-1A</Mission></Fixed_Header></Earth_Explorer_Header>
  <Data_Block><List_of_OSVs count="9">{osv}</List_of_OSVs></Data_Block>
</Earth_Explorer_File>"#
        );
        fs::write(&p, eof).unwrap();
        p
    };
    let e1_eof = mk_eof("s1a_e1.EOF", "2026-10-19T11:50:24.000000");
    let e2_eof = mk_eof("s1a_e2.EOF", "2026-10-31T11:50:24.000000");
    let out_dir = base.join("stack_out");

    let req = LocalSbasStackRequest {
        epochs: vec![
            LocalEpochBurstInput {
                date: None,
                tiff_path: PathBuf::new(),
                xml_path: PathBuf::new(),
                eof_path: None, // Nested-only EOF must converge and reach solver!
                burst_selector: None,
                subswaths: vec![
                    LocalSubswathBursts {
                        subswath: "IW1".to_owned(),
                        bursts: vec![LocalEpochBurstInput {
                            date: None,
                            tiff_path: e1_iw1_t,
                            xml_path: e1_iw1_x,
                            eof_path: Some(e1_eof),
                            burst_selector: None,
                            subswaths: Vec::new(),
                        }],
                    },
                    LocalSubswathBursts {
                        subswath: "IW2".to_owned(),
                        bursts: vec![LocalEpochBurstInput {
                            date: None,
                            tiff_path: e1_iw2_t,
                            xml_path: e1_iw2_x,
                            eof_path: None,
                            burst_selector: None,
                            subswaths: Vec::new(),
                        }],
                    },
                ],
            },
            LocalEpochBurstInput {
                date: None,
                tiff_path: PathBuf::new(),
                xml_path: PathBuf::new(),
                eof_path: None,
                burst_selector: None,
                subswaths: vec![
                    LocalSubswathBursts {
                        subswath: "IW1".to_owned(),
                        bursts: vec![LocalEpochBurstInput {
                            date: None,
                            tiff_path: e2_iw1_t,
                            xml_path: e2_iw1_x,
                            eof_path: None,
                            burst_selector: None,
                            subswaths: Vec::new(),
                        }],
                    },
                    LocalSubswathBursts {
                        subswath: "IW2".to_owned(),
                        bursts: vec![LocalEpochBurstInput {
                            date: None,
                            tiff_path: e2_iw2_t,
                            xml_path: e2_iw2_x,
                            eof_path: Some(e2_eof),
                            burst_selector: None,
                            subswaths: Vec::new(),
                        }],
                    },
                ],
            },
        ],
        dem_path: None,
        output_dir: out_dir.clone(),
        network: LocalStackNetworkConfig {
            multilook_range: 4,
            multilook_azimuth: 2,
            geocode_resolution_deg: 0.01,
            geocode_resolution_explicit: true,
            merge: SubswathMergeConfig {
                min_overlap_pixels: 1,
                ..SubswathMergeConfig::default()
            },
            ..LocalStackNetworkConfig::default()
        },
    };

    let rep1 = insar_burst_l2::run_local_sbas_stack(&req, None, None).expect("run 1 succeeds");
    assert_eq!(rep1.completed_pairs, 1);
    assert_eq!(rep1.resumed_pairs, 0);
    assert_eq!(rep1.subswaths, vec!["IW1".to_owned(), "IW2".to_owned()]);
    assert_eq!(rep1.network.epochs[0].orbit_source, "esa_pod_eof");
    assert_eq!(rep1.network.epochs[1].orbit_source, "esa_pod_eof");
    assert!(rep1.pairs[0].subswath_merge_qc.is_some());

    let rep2 = insar_burst_l2::run_local_sbas_stack(&req, None, None).expect("run 2 resumes");
    assert_eq!(rep2.completed_pairs, 0);
    assert_eq!(rep2.resumed_pairs, 1);
    assert!(rep2.pairs[0].subswath_merge_qc.is_some());

    // R2-1: Permuted subswath order (IW2 with None listed BEFORE IW3 with Some(eof)) must
    // pre-converge epoch EOF so ZERO fallback warnings are emitted for IW2.
    let perm_plan = preflight_local_sbas_stack(&req).expect("permuted EOF preflight");
    assert!(
        !perm_plan
            .warnings
            .iter()
            .any(|w| w.contains("no .EOF supplied")),
        "unexpected annotation-orbit fallback warning: {:?}",
        perm_plan.warnings
    );

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn sbas_preflight_rejects_disjoint_non_anchor_pair_between_non_reference_epochs() {
    // R2-2: 3 epochs A, B, C. Anchor subswath IW2 overlaps across all 3 epochs.
    // Non-anchor subswath IW3: A spans [91.0..92.0], B spans [91.0..91.4], C spans [91.6..92.0].
    // B and C both overlap A (so reference checks pass), yet B and C are disjoint in IW3!
    let base = make_temp_dir("sbas_r2_2_disjoint_bc");
    let mk_geo = |name: &str, sw: &str, iso: &str, lon0: f64, lon1: f64| {
        let d = base.join(name);
        fs::create_dir_all(&d).unwrap();
        let (t, x) = write_synthetic_burst_files(&d, "S1A", sw, "VV", iso, 32, 64, 9);
        let xml = fs::read_to_string(&x).unwrap();
        let patched = xml
            .replace(
                "<longitude>91.2</longitude>",
                &format!("<longitude>{lon0}</longitude>"),
            )
            .replace(
                "<longitude>92.0</longitude>",
                &format!("<longitude>{lon1}</longitude>"),
            );
        fs::write(&x, patched).unwrap();
        (t, x)
    };
    let (a2t, a2x) = mk_geo("a_iw2", "IW2", "2026-10-07T11:50:24.000000", 91.0, 92.0);
    let (a3t, a3x) = mk_geo("a_iw3", "IW3", "2026-10-07T11:50:26.000000", 91.0, 92.0);
    let (b2t, b2x) = mk_geo("b_iw2", "IW2", "2026-10-19T11:50:24.000000", 91.0, 92.0);
    let (b3t, b3x) = mk_geo("b_iw3", "IW3", "2026-10-19T11:50:26.000000", 91.0, 91.4);
    let (c2t, c2x) = mk_geo("c_iw2", "IW2", "2026-10-31T11:50:24.000000", 91.0, 92.0);
    let (c3t, c3x) = mk_geo("c_iw3", "IW3", "2026-10-31T11:50:26.000000", 91.6, 92.0);
    let mk_ep = |t2: PathBuf, x2: PathBuf, t3: PathBuf, x3: PathBuf| LocalEpochBurstInput {
        date: None,
        tiff_path: PathBuf::new(),
        xml_path: PathBuf::new(),
        eof_path: None,
        burst_selector: None,
        subswaths: vec![
            LocalSubswathBursts {
                subswath: "IW2".to_owned(),
                bursts: vec![LocalEpochBurstInput {
                    date: None,
                    tiff_path: t2,
                    xml_path: x2,
                    eof_path: None,
                    burst_selector: None,
                    subswaths: Vec::new(),
                }],
            },
            LocalSubswathBursts {
                subswath: "IW3".to_owned(),
                bursts: vec![LocalEpochBurstInput {
                    date: None,
                    tiff_path: t3,
                    xml_path: x3,
                    eof_path: None,
                    burst_selector: None,
                    subswaths: Vec::new(),
                }],
            },
        ],
    };
    let req = LocalSbasStackRequest {
        epochs: vec![
            mk_ep(a2t, a2x, a3t, a3x),
            mk_ep(b2t, b2x, b3t, b3x),
            mk_ep(c2t, c2x, c3t, c3x),
        ],
        dem_path: None,
        output_dir: base.join("never_created"),
        network: LocalStackNetworkConfig {
            k_nearest: 2, // Selects A-B, A-C, AND B-C!
            max_temporal_baseline_days: 60.0,
            ..LocalStackNetworkConfig::default()
        },
    };
    let err = preflight_local_sbas_stack(&req).unwrap_err();
    assert!(
        err.to_string().contains("no geographic overlap") && err.to_string().contains("IW3"),
        "expected pairwise IW3 disjoint error, got: {err}"
    );
    assert!(!base.join("never_created").exists());
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn sbas_preflight_rejects_non_anchor_relative_burst_id_mismatch_across_selected_edge() {
    // R3-1: A has no relative_burst_id, B has 11, C has 12 on non-anchor IW3.
    // All 3 overlap geographically, so only the selected B-C edge catches 11 != 12!
    let base = make_temp_dir("sbas_r3_1_rel_id_bc");
    let mk_id = |name: &str, sw: &str, iso: &str, bid: Option<u32>| {
        let d = base.join(name);
        fs::create_dir_all(&d).unwrap();
        let (t, x) = write_synthetic_burst_files(&d, "S1A", sw, "VV", iso, 32, 64, 9);
        let xml = fs::read_to_string(&x).unwrap();
        let patched = match bid {
            Some(id) => xml.replace(
                "<burstId>305203</burstId>",
                &format!("<burstId>{id}</burstId>"),
            ),
            None => xml.replace("<burstId>305203</burstId>", ""),
        };
        fs::write(&x, patched).unwrap();
        (t, x)
    };
    let (a2t, a2x) = mk_id("a_iw2", "IW2", "2026-10-07T11:50:24.000000", Some(100));
    let (a3t, a3x) = mk_id("a_iw3", "IW3", "2026-10-07T11:50:26.000000", None);
    let (b2t, b2x) = mk_id("b_iw2", "IW2", "2026-10-19T11:50:24.000000", Some(100));
    let (b3t, b3x) = mk_id("b_iw3", "IW3", "2026-10-19T11:50:26.000000", Some(11));
    let (c2t, c2x) = mk_id("c_iw2", "IW2", "2026-10-31T11:50:24.000000", Some(100));
    let (c3t, c3x) = mk_id("c_iw3", "IW3", "2026-10-31T11:50:26.000000", Some(12));
    let mk_ep = |t2: PathBuf, x2: PathBuf, t3: PathBuf, x3: PathBuf| LocalEpochBurstInput {
        date: None,
        tiff_path: PathBuf::new(),
        xml_path: PathBuf::new(),
        eof_path: None,
        burst_selector: None,
        subswaths: vec![
            LocalSubswathBursts {
                subswath: "IW2".to_owned(),
                bursts: vec![LocalEpochBurstInput {
                    date: None,
                    tiff_path: t2,
                    xml_path: x2,
                    eof_path: None,
                    burst_selector: None,
                    subswaths: Vec::new(),
                }],
            },
            LocalSubswathBursts {
                subswath: "IW3".to_owned(),
                bursts: vec![LocalEpochBurstInput {
                    date: None,
                    tiff_path: t3,
                    xml_path: x3,
                    eof_path: None,
                    burst_selector: None,
                    subswaths: Vec::new(),
                }],
            },
        ],
    };
    let req = LocalSbasStackRequest {
        epochs: vec![
            mk_ep(a2t, a2x, a3t, a3x),
            mk_ep(b2t, b2x, b3t, b3x),
            mk_ep(c2t, c2x, c3t, c3x),
        ],
        dem_path: None,
        output_dir: base.join("never_created"),
        network: LocalStackNetworkConfig {
            k_nearest: 2,
            max_temporal_baseline_days: 60.0,
            ..LocalStackNetworkConfig::default()
        },
    };
    let err = preflight_local_sbas_stack(&req).unwrap_err();
    assert!(
        err.to_string().contains("relative_burst_id") && err.to_string().contains("IW3"),
        "expected IW3 relative_burst_id mismatch error, got: {err}"
    );
    assert!(!base.join("never_created").exists());
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn fill_dem_hae_holes_from_dem_fills_only_valid_insar_pixels() {
    let dir = make_temp_dir("fill_dem_holes");
    let dem_path = dir.join("dem.tif");
    let dem_bytes = build_synthetic_dem_tiff(
        16,
        16,
        DemSpec {
            tiled: false,
            deflate: false,
            sample_fmt: 3,
            bps: 32,
            predictor: 1,
            epsg: 4326,
            lon0: 98.0,
            lat0: 32.0,
            step: 0.01,
            nodata: None,
        },
        &vec![3250.0f32; 16 * 16],
        &[],
    );
    fs::write(&dem_path, dem_bytes).unwrap();
    let dem = GeoTiffDem::open(&dem_path).expect("open synthetic dem");
    let grid = TargetGrid {
        west_deg: 98.0,
        north_deg: 32.0,
        width: 4,
        height: 4,
        resolution_deg: 0.01,
    };
    let mut dem_hae = vec![3000.0f32; 16];
    let mut unw = vec![0.5f32; 16];
    let mut coh = vec![0.8f32; 16];
    // Pixel 5: valid InSAR pixel with NaN DEM hole -> MUST be filled to ~3250.0.
    dem_hae[5] = f32::NAN;
    // Pixel 6: invalid InSAR pixel (NaN unw & NaN coh) with NaN DEM -> MUST stay NaN.
    dem_hae[6] = f32::NAN;
    unw[6] = f32::NAN;
    coh[6] = f32::NAN;
    let filled = insar_burst_l2::geocode::fill_dem_hae_holes_from_dem(
        &mut dem_hae,
        &unw,
        &coh,
        grid,
        Some(&dem),
        None,
    );
    assert_eq!(filled, 1);
    assert!(dem_hae[5].is_finite() && (dem_hae[5] - 3250.0).abs() < 1.0);
    assert!(dem_hae[6].is_nan());
    assert_eq!(dem_hae[0], 3000.0);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn multi_subswath_preflight_rejects_date_mismatch_and_e2e_synthetic_disk_outputs() {
    let base = make_temp_dir("ms_e2e");
    let d1 = base.join("iw1_m");
    let d2 = base.join("iw1_s");
    let d3 = base.join("iw2_m");
    let d4 = base.join("iw2_s");
    let d5 = base.join("iw2_s_bad_date");
    for d in [&d1, &d2, &d3, &d4, &d5] {
        fs::create_dir_all(d).unwrap();
    }
    let (m1t, m1x) = write_synthetic_burst_files(
        &d1,
        "S1A",
        "IW1",
        "VV",
        "2026-10-19T11:50:24.000000",
        32,
        64,
        9,
    );
    let (s1t, s1x) = write_synthetic_burst_files(
        &d2,
        "S1A",
        "IW1",
        "VV",
        "2026-10-31T11:50:24.000000",
        32,
        64,
        9,
    );
    let (m2t, m2x) = write_synthetic_burst_files(
        &d3,
        "S1A",
        "IW2",
        "VV",
        "2026-10-19T11:50:26.000000",
        32,
        64,
        9,
    );
    let (s2t, s2x) = write_synthetic_burst_files(
        &d4,
        "S1A",
        "IW2",
        "VV",
        "2026-10-31T11:50:26.000000",
        32,
        64,
        9,
    );
    let (s2bt, s2bx) = write_synthetic_burst_files(
        &d5,
        "S1A",
        "IW2",
        "VV",
        "2026-11-12T11:50:26.000000",
        32,
        64,
        9,
    );

    let bad_req = MultiSubswathIfgRequest {
        subswaths: vec![
            SubswathBurstPairInput {
                subswath: "IW1".to_string(),
                pairs: vec![BurstPairPaths {
                    master_tiff: m1t.clone(),
                    master_xml: m1x.clone(),
                    secondary_tiff: s1t.clone(),
                    secondary_xml: s1x.clone(),
                    master_burst_selector: None,
                    secondary_burst_selector: None,
                }],
            },
            SubswathBurstPairInput {
                subswath: "IW2".to_string(),
                pairs: vec![BurstPairPaths {
                    master_tiff: m2t.clone(),
                    master_xml: m2x.clone(),
                    secondary_tiff: s2bt,
                    secondary_xml: s2bx,
                    master_burst_selector: None,
                    secondary_burst_selector: None,
                }],
            },
        ],
        master_eof: None,
        secondary_eof: None,
        dem_path: None,
        output_dir: base.join("should_not_exist"),
        multilook_range: 4,
        multilook_azimuth: 2,
        coherence_window_range: None,
        coherence_window_azimuth: None,
        geometry_mode: insar_burst_l2::GeometryMode::default(),
        sinc_window: SincWindow::default(),
        allow_zero_temporal_baseline: false,
        overwrite: true,
        include_preview_legend: false,
        goldstein: insar_burst_l2::GoldsteinConfig::default(),
        unwrap: UnwrapConfig::default(),
        geocode: insar_burst_l2::GeocodeConfig {
            enabled: true,
            resolution_deg: 0.01,
            export_mintpy_geometry: true,
            target_grid: None,
        },
        esd: insar_burst_l2::EsdConfig::default(),
        merge: SubswathMergeConfig::default(),
        export_mintpy_compat: false,
        mintpy_pair_dir: None,
    };
    let date_err = preflight_multi_subswath_pair(&bad_req).unwrap_err();
    assert!(
        date_err.to_string().contains("secondary date"),
        "got: {date_err}"
    );
    assert!(!base.join("should_not_exist").exists());

    // Valid IW1+IW2 duplicate burst inside multi-burst subswath must fail preflight.
    let mut dup_mb = bad_req.clone();
    dup_mb.subswaths[1].pairs = vec![
        BurstPairPaths {
            master_tiff: m2t.clone(),
            master_xml: m2x.clone(),
            secondary_tiff: s2t.clone(),
            secondary_xml: s2x.clone(),
            master_burst_selector: None,
            secondary_burst_selector: None,
        },
        BurstPairPaths {
            master_tiff: m2t.clone(),
            master_xml: m2x.clone(),
            secondary_tiff: s2t.clone(),
            secondary_xml: s2x.clone(),
            master_burst_selector: None,
            secondary_burst_selector: None,
        },
    ];
    let dup_err = preflight_multi_subswath_pair(&dup_mb).unwrap_err();
    assert!(
        dup_err.to_string().contains("duplicate master burst TIFF"),
        "got: {dup_err}"
    );

    // Now write matching geometry real-phase IW1+IW2 fixtures and run full run_multi_subswath_dinsar to disk.
    let (m_meta, s_meta) = make_synthetic_pair_meta(45.0, 0.0, 32, 64);
    let m_orb = m_meta.build_orbit_interpolator().unwrap();
    let s_orb = s_meta.build_orbit_interpolator().unwrap();
    let mut iw1_m = m_meta.clone();
    iw1_m.subswath = Subswath::IW1;
    let mut iw1_s = s_meta.clone();
    iw1_s.subswath = Subswath::IW1;
    let mut iw2_m = m_meta.clone();
    iw2_m.subswath = Subswath::IW2;
    let mut iw2_s = s_meta.clone();
    iw2_s.subswath = Subswath::IW2;
    let e2e_dir = base.join("e2e_real");
    let mp_dir = base.join("mintpy_pair");
    fs::create_dir_all(&e2e_dir).unwrap();
    for (name, mm, sm) in [("iw1", &iw1_m, &iw1_s), ("iw2", &iw2_m, &iw2_s)] {
        let sub = e2e_dir.join(name);
        fs::create_dir_all(&sub).unwrap();
        let mt = sub.join("m.tiff");
        let mx = sub.join("m.xml");
        let st = sub.join("s.tiff");
        let sx = sub.join("s.xml");
        write_meta_xml(&mx, mm);
        write_meta_xml(&sx, sm);
        let spec = MeasurementTiffSpec::new(64, 32);
        let mut mw =
            MeasurementTiffWriter::new(BufWriter::new(File::create(&mt).unwrap()), &spec).unwrap();
        let mut sw =
            MeasurementTiffWriter::new(BufWriter::new(File::create(&st).unwrap()), &spec).unwrap();
        let lut = TwoStageGeometryLut::build(mm, &m_orb, sm, &s_orb, 0.0, 100.0).unwrap();
        let _ = lut;
        for r in 0..32 {
            let mut mb = Vec::with_capacity(64 * 4);
            let mut sb = Vec::with_capacity(64 * 4);
            for c in 0..64 {
                let phi = 0.05 * (c as f64) + 0.03 * (r as f64);
                let amp = 800.0_f64;
                let mre = (amp * phi.cos()).round() as i16;
                let mim = (amp * phi.sin()).round() as i16;
                mb.extend_from_slice(&mre.to_le_bytes());
                mb.extend_from_slice(&mim.to_le_bytes());
                sb.extend_from_slice(&mre.to_le_bytes());
                sb.extend_from_slice(&mim.to_le_bytes());
            }
            mw.write_row(&mb).unwrap();
            sw.write_row(&sb).unwrap();
        }
        mw.finish().unwrap();
        sw.finish().unwrap();
    }
    let out_dir = e2e_dir.join("out");
    let ok_req = MultiSubswathIfgRequest {
        subswaths: vec![
            SubswathBurstPairInput {
                subswath: "IW1".to_string(),
                pairs: vec![BurstPairPaths {
                    master_tiff: e2e_dir.join("iw1/m.tiff"),
                    master_xml: e2e_dir.join("iw1/m.xml"),
                    secondary_tiff: e2e_dir.join("iw1/s.tiff"),
                    secondary_xml: e2e_dir.join("iw1/s.xml"),
                    master_burst_selector: None,
                    secondary_burst_selector: None,
                }],
            },
            SubswathBurstPairInput {
                subswath: "IW2".to_string(),
                pairs: vec![BurstPairPaths {
                    master_tiff: e2e_dir.join("iw2/m.tiff"),
                    master_xml: e2e_dir.join("iw2/m.xml"),
                    secondary_tiff: e2e_dir.join("iw2/s.tiff"),
                    secondary_xml: e2e_dir.join("iw2/s.xml"),
                    master_burst_selector: None,
                    secondary_burst_selector: None,
                }],
            },
        ],
        master_eof: None,
        secondary_eof: None,
        dem_path: None,
        output_dir: out_dir.clone(),
        multilook_range: 4,
        multilook_azimuth: 2,
        coherence_window_range: None,
        coherence_window_azimuth: None,
        geometry_mode: insar_burst_l2::GeometryMode::default(),
        sinc_window: SincWindow::default(),
        allow_zero_temporal_baseline: false,
        overwrite: true,
        include_preview_legend: false,
        goldstein: insar_burst_l2::GoldsteinConfig::default(),
        unwrap: UnwrapConfig::default(),
        geocode: insar_burst_l2::GeocodeConfig {
            enabled: true,
            resolution_deg: 0.01,
            export_mintpy_geometry: true,
            target_grid: None,
        },
        esd: insar_burst_l2::EsdConfig::default(),
        merge: SubswathMergeConfig {
            min_overlap_pixels: 1,
            ..SubswathMergeConfig::default()
        },
        export_mintpy_compat: true,
        mintpy_pair_dir: Some(mp_dir.clone()),
    };
    let res = run_multi_subswath_dinsar(&ok_req, None).expect("e2e run_multi_subswath_dinsar");
    assert!(out_dir.join("burst_ifg_qc.json").is_file());
    assert!(out_dir.join("los_displacement_wgs84.tif").is_file());
    assert!(out_dir.join("wrapped_phase_wgs84.tif").is_file());
    assert!(mp_dir.exists(), "MintPy compat pair dir must be written");
    let mqc = res.qc_report.subswath_merge_qc.expect("subswath_merge_qc");
    assert_eq!(mqc.total_burst_count, 2);
    assert_eq!(mqc.subswaths, vec!["IW1", "IW2"]);
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn merge_zero_width_crop_fails_closed_without_panic() {
    let grid = TargetGrid {
        west_deg: 87.0,
        north_deg: 28.0,
        width: 24,
        height: 16,
        resolution_deg: DEFAULT_MULTI_SUBSWATH_GEOCODE_RESOLUTION_DEG,
    };
    let ok_buf = vec![0.0f32; 12 * 16];
    let ok_coh = vec![0.9f32; 12 * 16];
    let empty: Vec<f32> = Vec::new();
    let err = merge_geocoded_subswath_inputs(
        &[
            GeocodedSubswathInput {
                subswath: "IW1",
                grid,
                row_offset: 0,
                col_offset: 0,
                local_height: 16,
                local_width: 0,
                unwrapped_phase: &empty,
                wrapped_phase: &empty,
                coherence: &empty,
                conn_comp: None,
                dem_hae_m: None,
                lv_theta_rad: None,
                lv_phi_rad: None,
                reference_wrapped_phase_rad: 0.0,
                inside_pixel_count: 0,
                dem_fallback_count: 0,
            },
            GeocodedSubswathInput {
                subswath: "IW2",
                grid,
                row_offset: 0,
                col_offset: 12,
                local_height: 16,
                local_width: 12,
                unwrapped_phase: &ok_buf,
                wrapped_phase: &ok_buf,
                coherence: &ok_coh,
                conn_comp: None,
                dem_hae_m: None,
                lv_theta_rad: None,
                lv_phi_rad: None,
                reference_wrapped_phase_rad: 0.0,
                inside_pixel_count: 192,
                dem_fallback_count: 0,
            },
        ],
        0.055_465_76,
        &SubswathMergeConfig::default(),
    )
    .err()
    .expect("zero-width crop must fail closed");
    assert!(
        matches!(err, BurstL2Error::InvalidRequest(_)),
        "expected InvalidRequest, got: {err}"
    );
}

#[test]
fn congruent_bilinear_phase_and_secondary_component_isolation() {
    // [Codex R2-1] Neighbors 0 and 2 rad at weight 0.25 must yield exact 0.5 rad (mod 2*pi),
    // NOT unit-vector chord-biased atan2(0.25*sin(2), 0.75 + 0.25*cos(2)) ~= 0.328 rad.
    let unwrapped = [0.0f32, 2.0, 0.0, 2.0];
    let wrapped = [0.0f32, 2.0, 0.0, 2.0];
    let cc = [1u32, 1, 1, 1];
    let ref_w = 0.75f64;
    let w_val = insar_burst_l2::sample_phase_congruent_bilinear(
        &wrapped,
        &unwrapped,
        Some(&cc),
        2,
        2,
        0.0,
        0.25,
        ref_w,
    );
    let expected = 0.5 + ref_w;
    assert!(
        ((w_val as f64) - expected).abs() < 1e-5,
        "expected exact congruent phase {expected}, got {w_val}"
    );

    // [Codex R2-2] Overlapping secondary components (conn_comp == 2) must keep their own
    // local reference frame and MUST NOT receive primary shifts or linear feather blending.
    let w = 24usize;
    let h = 8usize;
    let grid = TargetGrid {
        west_deg: 87.0,
        north_deg: 28.0,
        width: w,
        height: h,
        resolution_deg: DEFAULT_MULTI_SUBSWATH_GEOCODE_RESOLUTION_DEG,
    };
    let n = 16 * h;
    let mut u1 = vec![0.0f32; n];
    let mut u2 = vec![0.0f32; n];
    let wr1 = vec![0.0f32; n];
    let wr2 = vec![0.0f32; n];
    let coh = vec![0.95f32; n];
    let mut cc1 = vec![1u8; n];
    let mut cc2 = vec![1u8; n];
    for r in 0..h {
        for lc in 0..16 {
            let idx = r * 16 + lc;
            if r >= 5 {
                // Distinct local secondary-component values that must never be shifted/feathered.
                cc1[idx] = 2;
                cc2[idx] = 2;
                u1[idx] = 1.25;
                u2[idx] = -3.75;
            } else {
                // Primary component differs by exact +1 cycle (+2*pi).
                u1[idx] = 0.0;
                u2[idx] = (2.0 * std::f64::consts::PI) as f32;
            }
        }
    }
    let (merged, qc) = merge_geocoded_subswath_inputs(
        &[
            GeocodedSubswathInput {
                subswath: "IW1",
                grid,
                row_offset: 0,
                col_offset: 0,
                local_height: h,
                local_width: 16,
                unwrapped_phase: &u1,
                wrapped_phase: &wr1,
                coherence: &coh,
                conn_comp: Some(&cc1),
                dem_hae_m: None,
                lv_theta_rad: None,
                lv_phi_rad: None,
                reference_wrapped_phase_rad: 0.4,
                inside_pixel_count: n as u64,
                dem_fallback_count: 0,
            },
            GeocodedSubswathInput {
                subswath: "IW2",
                grid,
                row_offset: 0,
                col_offset: 8,
                local_height: h,
                local_width: 16,
                unwrapped_phase: &u2,
                wrapped_phase: &wr2,
                coherence: &coh,
                conn_comp: Some(&cc2),
                dem_hae_m: None,
                lv_theta_rad: None,
                lv_phi_rad: None,
                reference_wrapped_phase_rad: 1.1,
                inside_pixel_count: n as u64,
                dem_fallback_count: 0,
            },
        ],
        0.055_465_76,
        &SubswathMergeConfig {
            min_overlap_pixels: 8,
            blend_mode: SeamBlendMode::CosineFeather { half_width_px: 4 },
            ..SubswathMergeConfig::default()
        },
    )
    .expect("merge with secondary components");
    assert!(qc.seams[0].aligned_ok);
    let m_cc = merged.conn_comp.as_ref().unwrap();
    for r in 5..h {
        for gc in 8..16 {
            let u = merged.unwrapped_phase[r * w + gc];
            let lbl = m_cc[r * w + gc];
            assert!(lbl >= 2, "secondary label must stay >= 2, got {lbl}");
            assert!(
                (u - 1.25).abs() < 1e-5 || (u - (-3.75)).abs() < 1e-5,
                "secondary pixel ({r},{gc}) was shifted or feathered to {u}"
            );
        }
    }
}

#[test]
fn single_burst_interferogram_exports_full_res_dem_denominators() {
    let (m_meta, s_meta) = make_synthetic_pair_meta(45.0, 0.0, 24, 48);
    let m_orb = m_meta.build_orbit_interpolator().unwrap();
    let s_orb = s_meta.build_orbit_interpolator().unwrap();
    let m_slc = vec![[100i16, 0i16]; 24 * 48];
    let s_slc = vec![[100i16, 0i16]; 24 * 48];
    let lut = TwoStageGeometryLut::build(&m_meta, &m_orb, &s_meta, &s_orb, 0.0, 100.0).unwrap();
    let cfg = insar_burst_l2::IfgKernelConfig {
        multilook_range: 4,
        multilook_azimuth: 2,
        coherence_window_range: 4,
        coherence_window_azimuth: 2,
        geometry_mode: insar_burst_l2::GeometryMode::default(),
        sinc_window: SincWindow::default(),
        capture_rslc: false,
        azimuth_offset_correction_px: 0.0,
    };
    let ifg = insar_burst_l2::compute_interferogram(
        &m_slc, &s_slc, &m_meta, &m_orb, &s_meta, &s_orb, &lut, None, cfg,
    )
    .expect("compute_interferogram");
    // Full-res checked count must be strictly larger than multilooked pixel count (12 * 12 = 144).
    assert!(
        ifg.dem_checked_pixels > (ifg.width * ifg.height) as u64,
        "expected full-res dem_checked_pixels ({}) > multilooked ({})",
        ifg.dem_checked_pixels,
        ifg.width * ifg.height
    );
    assert_eq!(ifg.dem_used_pixels, 0);
}
