//! Offline replay CLI entrypoint for the GeoAgent evaluation harness.
//!
//! Usage:
//!   eval_replay --cases-dir evals/cases --out-dir evals/results/transcripts
//!   eval_replay --case evals/cases/cred_01_bearer_token_redacted.json --out-dir /tmp/out

use insar_agent::eval_harness::{run_replay_file, validate_case_id};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::ExitCode,
};

fn collect_case_files(cases_dir: &Path) -> Result<Vec<PathBuf>, String> {
    let entries = fs::read_dir(cases_dir)
        .map_err(|e| format!("failed to read cases dir '{}': {e}", cases_dir.display()))?;
    let mut files = Vec::new();
    for entry in entries {
        let path = entry
            .map_err(|e| format!("failed to read directory entry: {e}"))?
            .path();
        if path.is_file() && path.extension().and_then(|e| e.to_str()) == Some("json") {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

fn main() -> ExitCode {
    let mut args = env::args().skip(1);
    let mut cases_dir: Option<PathBuf> = None;
    let mut single_case: Option<PathBuf> = None;
    let mut out_dir: Option<PathBuf> = None;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--cases-dir" => {
                let Some(val) = args.next() else {
                    eprintln!("missing value for --cases-dir");
                    return ExitCode::from(2);
                };
                cases_dir = Some(PathBuf::from(val));
            }
            "--case" => {
                let Some(val) = args.next() else {
                    eprintln!("missing value for --case");
                    return ExitCode::from(2);
                };
                single_case = Some(PathBuf::from(val));
            }
            "--out-dir" => {
                let Some(val) = args.next() else {
                    eprintln!("missing value for --out-dir");
                    return ExitCode::from(2);
                };
                out_dir = Some(PathBuf::from(val));
            }
            "--help" | "-h" => {
                println!("Usage: eval_replay (--cases-dir <DIR> | --case <FILE>) --out-dir <DIR>");
                return ExitCode::SUCCESS;
            }
            other => {
                eprintln!("unknown argument: {other}");
                return ExitCode::from(2);
            }
        }
    }

    let Some(out_dir) = out_dir else {
        eprintln!("--out-dir is required");
        return ExitCode::from(2);
    };

    let files = if let Some(file) = single_case {
        vec![file]
    } else if let Some(dir) = cases_dir {
        match collect_case_files(&dir) {
            Ok(files) => {
                if files.is_empty() {
                    eprintln!(
                        "no .json eval case files found in '{}'; refusing to succeed with nothing to replay",
                        dir.display()
                    );
                    return ExitCode::from(2);
                }
                files
            }
            Err(msg) => {
                eprintln!("{msg}");
                return ExitCode::from(2);
            }
        }
    } else {
        eprintln!("either --cases-dir or --case must be provided");
        return ExitCode::from(2);
    };

    if let Err(err) = fs::create_dir_all(&out_dir) {
        eprintln!("failed to create output dir '{}': {err}", out_dir.display());
        return ExitCode::from(2);
    }

    for path in files {
        match run_replay_file(&path) {
            Ok(transcript) => {
                // The transcript id is the only input to the output file name;
                // re-check it here so a write can never leave `--out-dir`.
                if let Err(err) = validate_case_id(&transcript.case_id) {
                    eprintln!("refusing to write transcript: {err}");
                    return ExitCode::from(2);
                }
                let target = out_dir.join(format!("{}.transcript.json", transcript.case_id));
                match serde_json::to_string_pretty(&transcript) {
                    Ok(json_text) => {
                        if let Err(err) = fs::write(&target, json_text) {
                            eprintln!("failed to write transcript '{}': {err}", target.display());
                            return ExitCode::from(2);
                        }
                    }
                    Err(err) => {
                        eprintln!(
                            "failed to serialize transcript for {}: {err}",
                            path.display()
                        );
                        return ExitCode::from(2);
                    }
                }
            }
            Err(err) => {
                eprintln!("replay failed for '{}': {err}", path.display());
                return ExitCode::from(2);
            }
        }
    }

    ExitCode::SUCCESS
}
