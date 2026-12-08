//! Desktop-shell boundary for opening or revealing a local exported file with
//! the operating system. Commands validate the target; only these helpers own
//! the process spawn.

use std::path::{Component, Path, PathBuf};

/// Safe non-executable extensions produced or consumed by the export tools.
/// HTML is deliberately excluded: opening it creates an active script context.
const SAFE_OPEN_EXTENSIONS: &[&str] = &[
    "csv", "xlsx", "json", "md", "txt", "geojson", "kml", "kmz", "shp", "shx", "dbf", "prj", "cpg",
    "tif", "tiff", "png", "jpg", "jpeg", "gif", "bmp", "webp", "pdf", "zip", "nc", "h5", "hdf",
    "gpkg", "xml",
];

/// Canonicalization is the only comparison used for authorization. Both sides
/// are canonicalized, which resolves macOS /var aliases and Windows verbatim
/// prefixes instead of rejecting every normal Windows path.
fn canonical(path: &Path) -> Option<PathBuf> {
    std::fs::canonicalize(path).ok()
}

fn sensitive_reason(path: &Path) -> bool {
    #[cfg(not(windows))]
    let normalized = path.to_string_lossy().replace('\\', "/");
    #[cfg(windows)]
    let normalized = path.to_string_lossy().into_owned();
    let path = Path::new(&normalized);
    let mut components: Vec<String> = path
        .components()
        .filter_map(|part| match part {
            Component::Normal(inner) => Some(inner.to_string_lossy().to_ascii_lowercase()),
            _ => None,
        })
        .collect();
    if components.first().is_some_and(|part| {
        part.len() == 2 && part.as_bytes()[1] == b':' && part.as_bytes()[0].is_ascii_alphabetic()
    }) {
        components.remove(0);
    }
    if components.is_empty() {
        return true;
    }
    for root in [
        "windows",
        "program files",
        "program files (x86)",
        "programdata",
        "system",
        "etc",
        "usr",
        "bin",
        "sbin",
        "dev",
        "proc",
        "sys",
    ] {
        if components.first().is_some_and(|first| first == root) {
            return true;
        }
    }
    if components
        .windows(2)
        .any(|pair| pair[0] == "private" && pair[1] == "etc")
    {
        return true;
    }
    for (index, part) in components.iter().enumerate() {
        if matches!(
            part.as_str(),
            ".ssh" | ".aws" | ".gnupg" | ".kube" | ".docker" | ".env"
        ) || part.ends_with(".env")
            || part.contains("id_rsa")
            || part.contains("id_ed25519")
        {
            return true;
        }
        if part == "library"
            && components
                .get(index + 1)
                .is_some_and(|next| matches!(next.as_str(), "keychains" | "application support"))
        {
            return true;
        }
    }
    false
}

fn authorized_roots(configured: Option<&str>) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(root) = configured.map(str::trim).filter(|root| !root.is_empty()) {
        roots.push(PathBuf::from(root));
    }
    for variable in ["HOME", "USERPROFILE"] {
        if let Some(home) = std::env::var_os(variable) {
            let home = PathBuf::from(home);
            roots.push(home.join("Downloads"));
            roots.push(home.join("Documents"));
        }
    }
    roots
        .into_iter()
        .filter_map(|root| canonical(&root))
        .collect()
}

/// Validate an existing regular file inside the configured export root or the
/// user's Downloads/Documents. Canonical containment permits in-root aliases
/// but rejects symlinks escaping those roots.
pub fn validate_local_file_action_target(
    path: &str,
    for_open: bool,
    configured_root: Option<&str>,
) -> Result<PathBuf, String> {
    let trimmed = path.trim();
    if trimmed.is_empty() || trimmed.len() > 1024 || trimmed.chars().any(char::is_control) {
        return Err("V3_LOCAL_FILE_INVALID_PATH".to_string());
    }
    let requested = PathBuf::from(trimmed);
    if !requested.is_absolute() || !requested.is_file() {
        return Err("V3_LOCAL_FILE_NOT_FOUND".to_string());
    }
    let resolved = canonical(&requested).ok_or("V3_LOCAL_FILE_NOT_FOUND")?;
    if sensitive_reason(&requested) || sensitive_reason(&resolved) {
        return Err("V3_LOCAL_FILE_SENSITIVE_DENIED".to_string());
    }
    if for_open {
        let ext = resolved
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if !SAFE_OPEN_EXTENSIONS.contains(&ext.as_str()) {
            return Err("V3_LOCAL_FILE_EXTENSION_DENIED".to_string());
        }
    }
    if !authorized_roots(configured_root)
        .iter()
        .any(|root| resolved.starts_with(root))
    {
        return Err("V3_LOCAL_FILE_ROOT_DENIED".to_string());
    }
    Ok(resolved)
}

/// Hand an existing local file to the operating system's default app without
/// a shell in between.
pub fn open_local_file(path: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let result = std::process::Command::new("open")
        .arg(path)
        .output()
        .map_err(|error| error.to_string())?;
    #[cfg(target_os = "windows")]
    let result = std::process::Command::new("explorer.exe")
        .arg(path.to_string_lossy().as_ref())
        .output()
        .map_err(|error| error.to_string())?;
    #[cfg(all(unix, not(target_os = "macos")))]
    let result = std::process::Command::new("xdg-open")
        .arg(path)
        .output()
        .map_err(|error| error.to_string())?;
    command_result(result, "open the file")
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
        .arg(format!("/select,{}", path.display()))
        .output()
        .map_err(|error| error.to_string())?;
    #[cfg(all(unix, not(target_os = "macos")))]
    let result = std::process::Command::new("xdg-open")
        .arg(path.parent().unwrap_or(path))
        .output()
        .map_err(|error| error.to_string())?;
    command_result(result, "reveal the folder")
}

fn command_result(result: std::process::Output, action: &str) -> Result<(), String> {
    if result.status.success() {
        Ok(())
    } else {
        Err(format!(
            "the operating system could not {action} (exit {:?})",
            result.status.code()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sensitive_roots_include_macos_library_and_windows_spellings() {
        for path in [
            "/Users/alice/Library/Keychains",
            "/Users/alice/Library/Application Support/EOStage/store.sqlite3",
            "/private/etc/ssh",
            "C:/Windows/System32/config",
            "C:/ProgramData/secret",
            "C:/Users/alice/.ssh/id_rsa",
            "C:/Users/alice/.aws/credentials",
            "C:/Users/alice/.env",
        ] {
            assert!(sensitive_reason(Path::new(path)), "{path}");
        }
        assert!(!SAFE_OPEN_EXTENSIONS.contains(&"html"));
    }

    #[test]
    fn configured_root_is_canonicalized_before_containment() {
        let dir = std::env::temp_dir().join(format!("eostage-open-root-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("scene.csv");
        std::fs::write(&file, b"id\n1\n").unwrap();
        let resolved =
            validate_local_file_action_target(file.to_str().unwrap(), true, dir.to_str()).unwrap();
        assert_eq!(resolved, canonical(&file).unwrap());
        let outside =
            std::env::temp_dir().join(format!("eostage-outside-{}.csv", std::process::id()));
        std::fs::write(&outside, b"id\n").unwrap();
        assert!(
            validate_local_file_action_target(outside.to_str().unwrap(), true, dir.to_str())
                .is_err()
        );
        let _ = std::fs::remove_file(outside);
        let _ = std::fs::remove_dir_all(dir);
    }
}
