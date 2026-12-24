use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use insar_burst_l2::{run_single_burst_dinsar, BurstIfgRequest};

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
            other => return Err(format!("unknown argument: {other}")),
        }
        i += 1;
    }

    let mut req = BurstIfgRequest::new(
        master_tiff.ok_or("missing --master-tiff")?,
        master_xml.ok_or("missing --master-xml")?,
        secondary_tiff.ok_or("missing --secondary-tiff")?,
        secondary_xml.ok_or("missing --secondary-xml")?,
        out_dir.ok_or("missing --out-dir")?,
    );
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

    let res = run_single_burst_dinsar(
        &req,
        Some(&|p| eprintln!("[{:>5.1}%] {}: {}", p.fraction * 100.0, p.stage, p.message)),
    )
    .map_err(|e| e.to_string())?;

    let summary = serde_json::to_string_pretty(&res.qc_report).map_err(|e| e.to_string())?;
    println!("{summary}");
    Ok(())
}

fn print_usage() {
    println!(
        "Usage: burst_ifg_cli --master-tiff <PATH> --master-xml <PATH> \\\n  \
         --secondary-tiff <PATH> --secondary-xml <PATH> --out-dir <PATH> \\\n  \
         [--dem <PATH>] [--master-eof <PATH>] [--secondary-eof <PATH>] [--rslc-dir <PATH>] \\\n  \
         [--multilook-range N] [--multilook-azimuth N] [--overwrite] [--allow-zero-temporal]"
    );
}
