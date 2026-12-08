//! Desktop-shell boundary for opening or revealing a local exported file with
//! the operating system. Kept out of the typed command adapters so the adapters
//! never own a process spawn; the commands only validate the target and call
//! these helpers (the same split `external_url.rs` uses for the browser
//! opener).

use std::path::Path;

/// Hand an existing local file to the operating system's default app
/// (Preview/Numbers/Excel/QGIS/Google Earth) without a shell in between.
pub fn open_local_file(path: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let result = std::process::Command::new("open")
        .arg(path)
        .output()
        .map_err(|error| error.to_string())?;
    #[cfg(target_os = "windows")]
    let result = std::process::Command::new("explorer.exe")
        .arg(format!("{}", path.as_path().to_str().unwrap_or_default()))
        .output()
        .map_err(|error| error.to_string())?;
    #[cfg(all(unix, not(target_os = "macos")))]
    let result = std::process::Command::new("xdg-open")
        .arg(path)
        .output()
        .map_err(|error| error.to_string())?;
    if result.status.success() {
        Ok(())
    } else {
        Err(format!(
            "the operating system could not open the file (exit {:?})",
            result.status.code()
        ))
    }
}

/// Reveal one file in Finder (macOS) / Explorer (Windows) / the file manager.
pub fn reveal_local_file(path: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let result = std::process::Command::new("open")
        .arg("-R")
        .arg(path)
        .output()
        .map_err(|error| error.to_string())?;
    #[cfg(target_os = "windows")]
    let result = std::process::Command::new("explorer.exe")
        .arg(format!("/select,{}", path.to_str().unwrap_or("")))
        .output()
        .map_err(|error| error.to_string())?;
    #[cfg(all(unix, not(target_os = "macos")))]
    let result = std::process::Command::new("xdg-open")
        .arg(path.parent().unwrap_or(path))
        .output()
        .map_err(|error| error.to_string())?;
    if result.status.success() {
        Ok(())
    } else {
        Err(format!(
            "the file manager could not reveal the folder (exit {:?})",
            result.status.code()
        ))
    }
}
