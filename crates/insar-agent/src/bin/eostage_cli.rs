//! Headless EO Harness CLI binary (`eostage-cli`) with zero Tauri dependency.

use std::process::ExitCode;

fn main() -> ExitCode {
    let code = insar_agent::headless_cli::run_cli_from_args(std::env::args().skip(1));
    let byte = u8::try_from(code).unwrap_or(1);
    ExitCode::from(byte)
}
