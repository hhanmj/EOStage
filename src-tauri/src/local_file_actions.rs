//! Desktop-shell boundary for opening or revealing a local exported file with
//! the operating system. Kept out of the typed command adapters so the adapters
//! never own a process spawn; the commands only validate the target and call
//! these helpers (the same split `external_url.rs` uses for the browser
//! opener).

use std::path::Path;

/// Safe non-executable extensions allowed for `application_open_local_file`.
/// NEVER allow .app/.exe/.sh/.bat/.cmd/.ps1/.command/.dmg/.pkg or any
/// executable/binary format.
const SAFE_OPEN_EXTENSIONS: &[&str] = &[
    "csv", "xlsx", "json", "md", "txt", "geojson", "kml", "kmz", "shp", "tif", "tiff", "png",
    "jpg", "jpeg", "gif", "bmp", "webp", "pdf", "zip", "nc", "h5", "hdf", "gpkg", "xml", "html",
];

/// Authorized root directories for local file open/reveal actions.
/// These are the export/download/workspace roots where Agent tools write files.
fn authorized_roots() -> Vec<std::path::PathBuf> {
    let mut roots = Vec::new();
    // Export directory (from download policy settings).
    if let Some(dir) = crate::agent::default_agent_export_root() {
        roots.push(std::path::PathBuf::from(dir));
    }
    // Home Downloads and Documents as fallback authorized roots.
    if let Some(home) = std::env::var_os("HOME") {
        let home = std::path::PathBuf::from(home);
        roots.push(home.join("Downloads"));
        roots.push(home.join("Documents"));
    }
    if let Some(home) = std::env::var_os("USERPROFILE") {
        let home = std::path::PathBuf::from(home);
        roots.push(home.join("Downloads"));
        roots.push(home.join("Documents"));
    }
    roots
}

/// Validate a user-clicked local file action target: must be an existing
/// absolute regular file inside an authorized export/download/workspace root,
/// with a safe non-executable extension for open_local_file. Rejects
/// symlinks outside roots and sensitive system/credential locations.
pub fn validate_local_file_action_target(
    path: &str,
    for_open: bool,
) -> Result<std::path::PathBuf, String> {
    let trimmed = path.trim();
    if trimmed.is_empty() || trimmed.len() > 1024 || trimmed.chars().any(char::is_control) {
        return Err("V3_LOCAL_FILE_INVALID_PATH".to_string());
    }
    let resolved = std::path::PathBuf::from(trimmed);
    if !resolved.is_absolute() || !resolved.is_file() {
        return Err("V3_LOCAL_FILE_NOT_FOUND".to_string());
    }
    // Reject symlinks: the resolved path must not differ from the literal
    // path (symlinks would escape the authorized root).
    let canonical =
        std::fs::canonicalize(&resolved).map_err(|_| "V3_LOCAL_FILE_NOT_FOUND".to_string())?;
    if canonical != resolved {
        return Err("V3_LOCAL_FILE_SYMLINK_DENIED".to_string());
    }
    // Reject sensitive system/credential locations.
    let lower = trimmed.to_ascii_lowercase();
    for sensitive in [
        "/etc/",
        "/usr/",
        "/bin/",
        "/sbin/",
        "/system/",
        "/dev/",
        "/proc/",
        "/sys/",
        "\\windows\\",
        "\\program files\\",
        "\\programdata\\",
        "/.ssh/",
        "/.aws/",
        "/.gnupg/",
        "/.env",
    ] {
        if lower.contains(sensitive) {
            return Err("V3_LOCAL_FILE_SENSITIVE_DENIED".to_string());
        }
    }
    // For open_local_file: allowlist only safe non-executable extensions.
    if for_open {
        let ext = resolved
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if !SAFE_OPEN_EXTENSIONS.contains(&ext.as_str()) {
            return Err("V3_LOCAL_FILE_EXTENSION_DENIED".to_string());
        }
    }
    // Verify the file is inside an authorized root.
    let roots = authorized_roots();
    let is_authorized = roots
        .iter()
        .any(|root| canonical.starts_with(root) || resolved.starts_with(root));
    if !is_authorized {
        return Err("V3_LOCAL_FILE_ROOT_DENIED".to_string());
    }
    Ok(resolved)
}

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
