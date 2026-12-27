use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

use insar_burst_l2::{
    preflight_local_sbas_stack, preflight_multi_subswath_pair, preflight_nisar_gslc_pair,
    preflight_nisar_gslc_sbas, run_local_sbas_stack, run_multi_burst_dinsar,
    run_multi_subswath_dinsar, run_nisar_gslc_pair, run_nisar_gslc_sbas, run_single_burst_dinsar,
    BurstIfgRequest, BurstPairPaths, EsdConfig, LocalSbasStackRequest, MultiBurstIfgRequest,
    MultiSubswathIfgRequest, NisarGslcIfgRequest, NisarGslcSbasRequest, UnwrapConfig, UnwrapMethod,
};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("error: {msg}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() || args.iter().any(|a| a == "--help" || a == "-h") {
        print_usage();
        return Ok(());
    }
    if args[0] == "sbas" {
        return run_sbas_subcommand(&args[1..]);
    }
    if args[0] == "subswath" {
        return run_subswath_subcommand(&args[1..]);
    }
    if args[0] == "nisar-gslc" {
        return run_nisar_gslc_subcommand(&args[1..]);
    }

    let mut master_tiff: Option<PathBuf> = None;
    let mut master_xml: Option<PathBuf> = None;
    let mut secondary_tiff: Option<PathBuf> = None;
    let mut secondary_xml: Option<PathBuf> = None;
    let mut out_dir: Option<PathBuf> = None;
    let mut dem_path: Option<PathBuf> = None;
    let mut master_eof: Option<PathBuf> = None;
    let mut secondary_eof: Option<PathBuf> = None;
    let mut rslc_dir: Option<PathBuf> = None;
    let mut ml_rg: usize = 10;
    let mut ml_az: usize = 2;
    let mut overwrite = false;
    let mut allow_zero_temporal = false;
    let mut esd_enabled = true;
    let mut unwrap_method = UnwrapMethod::default();
    let mut extra_pairs: Vec<BurstPairPaths> = Vec::new();

    let mut i = 0usize;
    while i < args.len() {
        let flag = args[i].as_str();
        let next = |idx: &mut usize| -> Result<String, String> {
            *idx += 1;
            args.get(*idx)
                .cloned()
                .ok_or_else(|| format!("missing value for {flag}"))
        };
        match flag {
            "--master-tiff" => master_tiff = Some(PathBuf::from(next(&mut i)?)),
            "--master-xml" => master_xml = Some(PathBuf::from(next(&mut i)?)),
            "--secondary-tiff" => secondary_tiff = Some(PathBuf::from(next(&mut i)?)),
            "--secondary-xml" => secondary_xml = Some(PathBuf::from(next(&mut i)?)),
            "--out-dir" => out_dir = Some(PathBuf::from(next(&mut i)?)),
            "--dem" => dem_path = Some(PathBuf::from(next(&mut i)?)),
            "--master-eof" => master_eof = Some(PathBuf::from(next(&mut i)?)),
            "--secondary-eof" => secondary_eof = Some(PathBuf::from(next(&mut i)?)),
            "--rslc-dir" => rslc_dir = Some(PathBuf::from(next(&mut i)?)),
            "--multilook-range" => {
                ml_rg = next(&mut i)?
                    .parse::<usize>()
                    .map_err(|_| "invalid --multilook-range".to_string())?;
            }
            "--multilook-azimuth" => {
                ml_az = next(&mut i)?
                    .parse::<usize>()
                    .map_err(|_| "invalid --multilook-azimuth".to_string())?;
            }
            "--overwrite" => overwrite = true,
            "--allow-zero-temporal" => allow_zero_temporal = true,
            "--no-esd" => esd_enabled = false,
            "--unwrap-method" => {
                unwrap_method = UnwrapMethod::parse(&next(&mut i)?).map_err(|e| e.to_string())?;
            }
            "--extra-pair" => {
                let raw = next(&mut i)?;
                let parts: Vec<&str> = raw.split(',').collect();
                if parts.len() != 4 {
                    return Err(
                        "--extra-pair expects master_tiff,master_xml,secondary_tiff,secondary_xml"
                            .to_string(),
                    );
                }
                extra_pairs.push(BurstPairPaths {
                    master_tiff: PathBuf::from(parts[0]),
                    master_xml: PathBuf::from(parts[1]),
                    secondary_tiff: PathBuf::from(parts[2]),
                    secondary_xml: PathBuf::from(parts[3]),
                    master_burst_selector: None,
                    secondary_burst_selector: None,
                });
            }
            other => return Err(format!("unknown argument: {other}")),
        }
        i += 1;
    }

    let m_tif = master_tiff.ok_or("missing --master-tiff")?;
    let m_xml = master_xml.ok_or("missing --master-xml")?;
    let s_tif = secondary_tiff.ok_or("missing --secondary-tiff")?;
    let s_xml = secondary_xml.ok_or("missing --secondary-xml")?;
    let out = out_dir.ok_or("missing --out-dir")?;

    let progress = |p: insar_burst_l2::StageProgress| {
        eprintln!("[{:>5.1}%] {}: {}", p.fraction * 100.0, p.stage, p.message);
    };

    let res = if extra_pairs.is_empty() {
        let mut req = BurstIfgRequest::new(m_tif, m_xml, s_tif, s_xml, out);
        req.dem_path = dem_path;
        req.master_eof = master_eof;
        req.secondary_eof = secondary_eof;
        if let Some(dir) = rslc_dir {
            req.rslc_output_dir = Some(dir);
            req.write_rslc = true;
        }
        req.multilook_range = ml_rg;
        req.multilook_azimuth = ml_az;
        req.overwrite = overwrite;
        req.allow_zero_temporal_baseline = allow_zero_temporal;
        req.unwrap = UnwrapConfig {
            method: unwrap_method,
            ..UnwrapConfig::default()
        };
        run_single_burst_dinsar(&req, Some(&progress)).map_err(|e| e.to_string())?
    } else {
        let mut pairs = Vec::with_capacity(1 + extra_pairs.len());
        pairs.push(BurstPairPaths {
            master_tiff: m_tif,
            master_xml: m_xml,
            secondary_tiff: s_tif,
            secondary_xml: s_xml,
            master_burst_selector: None,
            secondary_burst_selector: None,
        });
        pairs.extend(extra_pairs);
        let req = MultiBurstIfgRequest {
            pairs,
            master_eof,
            secondary_eof,
            dem_path,
            output_dir: out,
            rslc_output_dir: rslc_dir,
            multilook_range: ml_rg,
            multilook_azimuth: ml_az,
            coherence_window_range: None,
            coherence_window_azimuth: None,
            geometry_mode: insar_burst_l2::GeometryMode::default(),
            sinc_window: insar_burst_l2::SincWindow::default(),
            allow_zero_temporal_baseline: allow_zero_temporal,
            overwrite,
            write_rslc: false,
            include_preview_legend: true,
            goldstein: insar_burst_l2::GoldsteinConfig::default(),
            unwrap: UnwrapConfig {
                method: unwrap_method,
                ..UnwrapConfig::default()
            },
            geocode: insar_burst_l2::GeocodeConfig::default(),
            run_unwrap: true,
            esd: EsdConfig {
                enabled: esd_enabled,
                ..EsdConfig::default()
            },
        };
        run_multi_burst_dinsar(&req, Some(&progress)).map_err(|e| e.to_string())?
    };

    let summary = serde_json::to_string_pretty(&res.qc_report).map_err(|e| e.to_string())?;
    println!("{summary}");
    Ok(())
}

fn run_sbas_subcommand(args: &[String]) -> Result<(), String> {
    let mut config_path: Option<PathBuf> = None;
    let mut preflight_only = false;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--config" => {
                i += 1;
                config_path = args.get(i).map(PathBuf::from);
            }
            "--preflight" => preflight_only = true,
            other => return Err(format!("unknown sbas argument: {other}")),
        }
        i += 1;
    }
    let cfg_path = config_path.ok_or("missing --config <PATH> for sbas subcommand")?;
    let raw = fs::read_to_string(&cfg_path)
        .map_err(|e| format!("read sbas config '{}': {e}", cfg_path.display()))?;
    let raw_val: serde_json::Value =
        serde_json::from_str(&raw).map_err(|e| format!("parse sbas config JSON: {e}"))?;
    let explicit_geo_res = raw_val
        .get("network")
        .and_then(|n| n.get("geocode_resolution_deg"))
        .is_some();
    let mut req: LocalSbasStackRequest =
        serde_json::from_value(raw_val).map_err(|e| format!("parse sbas config JSON: {e}"))?;
    if explicit_geo_res {
        req.network.geocode_resolution_explicit = true;
    }
    if preflight_only {
        let plan = preflight_local_sbas_stack(&req).map_err(|e| e.to_string())?;
        let out = serde_json::to_string_pretty(&plan).map_err(|e| e.to_string())?;
        println!("{out}");
        return Ok(());
    }
    let progress = |p: insar_burst_l2::SbasStackProgress| {
        eprintln!(
            "[{:>5.1}%] [{}/{}] {} {}: {}",
            p.pct,
            p.pair_index + 1,
            p.total_pairs,
            p.pair_slug,
            p.stage,
            p.message
        );
    };
    let report = run_local_sbas_stack(&req, None, Some(&progress)).map_err(|e| e.to_string())?;
    let out = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?;
    println!("{out}");
    Ok(())
}

fn run_subswath_subcommand(args: &[String]) -> Result<(), String> {
    let mut config_path: Option<PathBuf> = None;
    let mut preflight_only = false;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--config" => {
                i += 1;
                config_path = args.get(i).map(PathBuf::from);
            }
            "--preflight" => preflight_only = true,
            other => return Err(format!("unknown subswath argument: {other}")),
        }
        i += 1;
    }
    let cfg_path = config_path.ok_or("missing --config <JSON_PATH> for subswath subcommand")?;
    let raw = fs::read_to_string(&cfg_path)
        .map_err(|e| format!("read subswath config '{}': {e}", cfg_path.display()))?;
    let req: MultiSubswathIfgRequest =
        serde_json::from_str(&raw).map_err(|e| format!("parse subswath config JSON: {e}"))?;
    if preflight_only {
        let plan = preflight_multi_subswath_pair(&req).map_err(|e| e.to_string())?;
        let out = serde_json::to_string_pretty(&plan).map_err(|e| e.to_string())?;
        println!("{out}");
        return Ok(());
    }
    let progress = |p: insar_burst_l2::StageProgress| {
        eprintln!("[{:>5.1}%] {}: {}", p.fraction * 100.0, p.stage, p.message);
    };
    let result = run_multi_subswath_dinsar(&req, Some(&progress)).map_err(|e| e.to_string())?;
    let out = serde_json::to_string_pretty(&result.qc_report).map_err(|e| e.to_string())?;
    println!("{out}");
    Ok(())
}

fn print_json<T: serde::Serialize>(v: &T) -> Result<(), String> {
    println!(
        "{}",
        serde_json::to_string_pretty(v).map_err(|e| e.to_string())?
    );
    Ok(())
}

fn run_nisar_gslc_subcommand(args: &[String]) -> Result<(), String> {
    let (mut cfg, mut preflight, mut i) = (None::<PathBuf>, false, 0usize);
    while i < args.len() {
        match args[i].as_str() {
            "--config" => {
                i += 1;
                cfg = args.get(i).map(PathBuf::from);
            }
            "--preflight" => preflight = true,
            other => return Err(format!("unknown nisar-gslc argument: {other}")),
        }
        i += 1;
    }
    let path = cfg.ok_or("missing --config <JSON_PATH> for nisar-gslc subcommand")?;
    let md = fs::symlink_metadata(&path).map_err(|e| format!("stat '{}': {e}", path.display()))?;
    if md.file_type().is_symlink() || !md.file_type().is_file() {
        return Err(format!(
            "config '{}' must be a regular non-symlink file",
            path.display()
        ));
    }
    if md.len() == 0 || md.len() > 16 * 1024 * 1024 {
        return Err(format!(
            "config '{}' size {} bytes exceeds 16 MiB limit or is empty",
            path.display(),
            md.len()
        ));
    }
    let raw = fs::read_to_string(&path).map_err(|e| format!("read '{}': {e}", path.display()))?;
    let val: serde_json::Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
    let def = if val.get("epochs").is_some() {
        "sbas"
    } else {
        "single_pair"
    };
    let mode = val.get("mode").and_then(|v| v.as_str()).unwrap_or(def);
    let cb = |p: insar_burst_l2::StageProgress| {
        eprintln!("[{:>5.1}%] {}: {}", p.fraction * 100.0, p.stage, p.message);
    };
    match (mode, preflight) {
        ("single_pair", true) => {
            let r: NisarGslcIfgRequest = serde_json::from_value(val).map_err(|e| e.to_string())?;
            print_json(&preflight_nisar_gslc_pair(&r).map_err(|e| e.to_string())?)
        }
        ("single_pair", false) => {
            let r: NisarGslcIfgRequest = serde_json::from_value(val).map_err(|e| e.to_string())?;
            print_json(
                &run_nisar_gslc_pair(&r, Some(&cb))
                    .map_err(|e| e.to_string())?
                    .qc_report,
            )
        }
        ("sbas", true) => {
            let r: NisarGslcSbasRequest = serde_json::from_value(val).map_err(|e| e.to_string())?;
            print_json(&preflight_nisar_gslc_sbas(&r).map_err(|e| e.to_string())?)
        }
        ("sbas", false) => {
            let r: NisarGslcSbasRequest = serde_json::from_value(val).map_err(|e| e.to_string())?;
            print_json(&run_nisar_gslc_sbas(&r, Some(&cb)).map_err(|e| e.to_string())?)
        }
        (other, _) => Err(format!("unsupported nisar-gslc mode '{other}'")),
    }
}

fn print_usage() {
    println!(
        "Usage:\n  \
         burst_ifg_cli --master-tiff <PATH> --master-xml <PATH> \\\n    \
         --secondary-tiff <PATH> --secondary-xml <PATH> --out-dir <PATH> \\\n    \
         [--dem <PATH>] [--master-eof <PATH>] [--secondary-eof <PATH>] [--rslc-dir <PATH>] \\\n    \
         [--multilook-range N] [--multilook-azimuth N] [--unwrap-method mcf|quality_guided] \\\n    \
         [--extra-pair m_tif,m_xml,s_tif,s_xml] [--no-esd] [--overwrite] [--allow-zero-temporal]\n  \
         burst_ifg_cli sbas --config <JSON_PATH> [--preflight]\n  \
         burst_ifg_cli subswath --config <JSON_PATH> [--preflight]\n  \
         burst_ifg_cli nisar-gslc --config <JSON_PATH> [--preflight]"
    );
}
