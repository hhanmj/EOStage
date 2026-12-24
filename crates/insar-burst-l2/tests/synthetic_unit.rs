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
use insar_burst_l2::{preflight_burst_pair, run_single_burst_dinsar};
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
        let (g_lut, _) = lut.solve_pixel_with_dem(l, s, 5_100.0, |_, _| Some(h));
        let (g_ex, _) =
            solve_pixel_exact(&m_meta, &m_orb, &s_meta, &s_orb, l, s, |_, _| Some(h)).unwrap();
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
        let rr = ramp.reramp_sample(dr, l as f64, 0.0);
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
        let phi_r = s_ramp.phi_ramp_continuous(l, s);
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
            let s_coreg = s_ramp.reramp_sample(sd, sl, ss);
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
        .unwrap();
    assert!(
        (got - expected).abs() < 1e-4,
        "strip f32: got {got}, expected {expected}"
    );
    // Corner (0, 0) is NoData; nearby sample falls back to valid neighbor rather than -9999.
    let near_nd = dem1
        .sample_bilinear(34.0 - 0.5 * 0.01, 91.0 + 0.5 * 0.01)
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
