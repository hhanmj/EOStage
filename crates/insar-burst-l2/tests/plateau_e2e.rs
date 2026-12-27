use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use insar_burst_l2::atomic_io::compute_file_artifact;
use insar_burst_l2::{run_single_burst_dinsar, BurstIfgRequest};

fn env_path(key: &str) -> Option<PathBuf> {
    env::var_os(key)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn verify_outputs(out_dir: &Path, report_json_path: &Path) {
    let raw = fs::read_to_string(report_json_path).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&raw).unwrap();
    let artifacts = parsed["artifacts"].as_array().expect("artifacts array");
    assert!(
        artifacts.len() >= 15,
        "expected >= 15 artifacts, got {}",
        artifacts.len()
    );
    for a in artifacts {
        let rel = a["rel_path"].as_str().unwrap();
        let expected_sha = a["sha256"].as_str().unwrap();
        let expected_bytes = a["bytes"].as_u64().unwrap();
        let p = out_dir.join(rel);
        assert!(p.is_file(), "missing artifact {}", p.display());
        let actual = compute_file_artifact(&p, rel).unwrap();
        assert_eq!(actual.bytes, expected_bytes, "size mismatch for {rel}");
        assert_eq!(actual.sha256, expected_sha, "sha256 mismatch for {rel}");
    }
    let parent = out_dir.parent().unwrap();
    for entry in fs::read_dir(parent).unwrap() {
        let name = entry.unwrap().file_name().to_string_lossy().into_owned();
        assert!(
            !name.starts_with(".tmp_eostage_"),
            "leftover staging directory: {name}"
        );
    }
}

#[test]
#[ignore = "requires real burst pair paths injected via EOSTAGE_TEST_* env vars"]
fn plateau_burst_e2e() {
    let master_tiff = env_path("EOSTAGE_TEST_MASTER_TIFF").expect("EOSTAGE_TEST_MASTER_TIFF");
    let master_xml = env_path("EOSTAGE_TEST_MASTER_XML").expect("EOSTAGE_TEST_MASTER_XML");
    let secondary_tiff =
        env_path("EOSTAGE_TEST_SECONDARY_TIFF").expect("EOSTAGE_TEST_SECONDARY_TIFF");
    let secondary_xml = env_path("EOSTAGE_TEST_SECONDARY_XML").expect("EOSTAGE_TEST_SECONDARY_XML");
    let out_base = env_path("EOSTAGE_TEST_OUT_DIR")
        .unwrap_or_else(|| env::temp_dir().join("eostage_plateau_e2e_out"));
    let dem_path = env_path("EOSTAGE_TEST_DEM_TIF");
    let master_eof = env_path("EOSTAGE_TEST_MASTER_EOF");
    let secondary_eof = env_path("EOSTAGE_TEST_SECONDARY_EOF");

    fs::create_dir_all(&out_base).unwrap();

    // 1. No-DEM geogrid fallback run (always executed).
    let nodem_dir = out_base.join("no_dem");
    let mut nodem_req = BurstIfgRequest::new(
        master_tiff.clone(),
        master_xml.clone(),
        secondary_tiff.clone(),
        secondary_xml.clone(),
        nodem_dir.clone(),
    );
    nodem_req.master_eof = master_eof.clone();
    nodem_req.secondary_eof = secondary_eof.clone();
    nodem_req.overwrite = true;

    let nodem_res = run_single_burst_dinsar(&nodem_req, None).expect("no-DEM run failed");
    println!(
        "=== NO-DEM RUN ===\n{}",
        serde_json::to_string_pretty(&nodem_res.qc_report).unwrap()
    );
    assert_eq!(nodem_res.qc_report.dem_source, "xml_geogrid_fallback");
    assert!(nodem_res
        .qc_report
        .warnings
        .iter()
        .any(|w| w == "NO_EXTERNAL_DEM_TOPO_PHASE_UNREMOVED"));
    assert!(
        nodem_res.qc_report.valid_pixel_ratio >= 0.70,
        "no-DEM valid_pixel_ratio too low: {}",
        nodem_res.qc_report.valid_pixel_ratio
    );
    assert!(
        nodem_res.qc_report.mean_coherence >= 0.45,
        "no-DEM mean_coherence too low: {}",
        nodem_res.qc_report.mean_coherence
    );
    verify_outputs(&nodem_dir, &nodem_res.qc_json_path);

    // 2. External DEM run (when EOSTAGE_TEST_DEM_TIF is supplied).
    if let Some(dem) = dem_path {
        let dem_dir = out_base.join("with_dem");
        let mut dem_req = BurstIfgRequest::new(
            master_tiff,
            master_xml,
            secondary_tiff,
            secondary_xml,
            dem_dir.clone(),
        );
        dem_req.dem_path = Some(dem);
        dem_req.master_eof = master_eof;
        dem_req.secondary_eof = secondary_eof;
        dem_req.overwrite = true;

        let dem_res = run_single_burst_dinsar(&dem_req, None).expect("external-DEM run failed");
        println!(
            "=== WITH-DEM RUN ===\n{}",
            serde_json::to_string_pretty(&dem_res.qc_report).unwrap()
        );
        assert_eq!(dem_res.qc_report.dem_source, "external_geotiff");
        assert!(dem_res.qc_report.dem_coverage_ratio >= 0.01);
        assert!(
            dem_res.qc_report.valid_pixel_ratio >= 0.70,
            "with-DEM valid_pixel_ratio too low: {}",
            dem_res.qc_report.valid_pixel_ratio
        );
        assert!(
            dem_res.qc_report.mean_coherence >= 0.45,
            "with-DEM mean_coherence too low: {}",
            dem_res.qc_report.mean_coherence
        );
        assert!(dem_res.qc_report.total_elapsed_ms < 30_000);
        let uqc = dem_res
            .qc_report
            .unwrap_qc
            .as_ref()
            .expect("unwrap_qc must be present");
        assert!(
            uqc.re_wrapped_rmse_rad < 1e-5,
            "re_wrapped_rmse_rad too high: {}",
            uqc.re_wrapped_rmse_rad
        );
        assert!(
            uqc.unwrapped_valid_ratio > 0.70,
            "unwrapped_valid_ratio too low: {}",
            uqc.unwrapped_valid_ratio
        );
        let gqc = dem_res
            .qc_report
            .geocode_qc
            .as_ref()
            .expect("geocode_qc must be present");
        assert_eq!(gqc.crs_epsg, 4326);
        assert!(gqc.width > 0 && gqc.height > 0);
        verify_outputs(&dem_dir, &dem_res.qc_json_path);
    }
}
