//! Desktop-shell boundary for opening or revealing a local exported file with
//! the operating system. Commands validate the target; only these helpers own
//! the process spawn.

use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use std::{
    io::Read as _,
    path::{Component, Path, PathBuf},
};

/// Safe non-executable extensions produced or consumed by the export tools.
/// HTML is deliberately excluded: opening it creates an active script context.
const SAFE_OPEN_EXTENSIONS: &[&str] = &[
    "csv", "xlsx", "json", "md", "markdown", "txt", "geojson", "kml", "kmz", "shp", "shx", "dbf",
    "prj", "cpg", "tif", "tiff", "png", "jpg", "jpeg", "gif", "bmp", "webp", "pdf", "zip", "nc",
    "h5", "hdf", "gpkg", "xml",
];

/// Text formats that can be inspected safely without executing or rendering
/// active content. XLSX and archive/geospatial bundles deliberately use the
/// external-open fallback instead of a pretend preview.
const TEXT_PREVIEW_EXTENSIONS: &[&str] = &[
    "csv", "json", "md", "markdown", "txt", "geojson", "kml", "xml",
];

/// Bound memory and IPC payloads while keeping the preview useful for large
/// tables and reports. The UI states clearly when this cap is reached.
pub const MAX_LOCAL_FILE_PREVIEW_BYTES: usize = 1024 * 1024;

/// Image formats that may be returned as a data URL for in-app preview. Only
/// raster images whose bytes pass a magic-number check are accepted; SVG is
/// deliberately excluded because it can carry active script content.
const IMAGE_PREVIEW_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "webp", "gif", "bmp"];

/// Bound for image preview payloads (the IPC data URL is ~4/3 of this).
pub const MAX_LOCAL_IMAGE_PREVIEW_BYTES: usize = 12 * 1024 * 1024;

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

/// Validate an existing regular file inside the configured export root, the
/// user's Downloads/Documents, or an exact successfully exported file.
/// Canonical containment permits in-root aliases but rejects symlinks escaping
/// those roots. The exported-file exception never admits a whole directory.
pub fn validate_local_file_action_target(
    path: &str,
    for_open: bool,
    configured_root: Option<&str>,
    approved_exports: &[PathBuf],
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
    let approved_export = approved_exports.contains(&resolved);
    if !approved_export
        && !authorized_roots(configured_root)
            .iter()
            .any(|root| resolved.starts_with(root))
    {
        return Err("V3_LOCAL_FILE_ROOT_DENIED".to_string());
    }
    Ok(resolved)
}

/// Canonicalize a file the user explicitly picked in a native file dialog.
/// Only existing regular files with a safe, non-executable extension inside a
/// non-sensitive location are admitted; the caller records the canonical path
/// so later preview/open commands may read it even outside the default roots.
pub fn canonicalize_user_picked_file(path: &str) -> Result<PathBuf, String> {
    let trimmed = path.trim();
    if trimmed.is_empty() || trimmed.len() > 1024 || trimmed.chars().any(char::is_control) {
        return Err("V3_LOCAL_FILE_INVALID_PATH".to_string());
    }
    let requested = PathBuf::from(trimmed);
    if !requested.is_absolute() {
        return Err("V3_LOCAL_FILE_INVALID_PATH".to_string());
    }
    let resolved = canonical(&requested).ok_or("V3_LOCAL_FILE_NOT_FOUND")?;
    let metadata = std::fs::symlink_metadata(&requested).map_err(preview_read_error)?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err("V3_LOCAL_FILE_NOT_FOUND".to_string());
    }
    if sensitive_reason(&requested) || sensitive_reason(&resolved) {
        return Err("V3_LOCAL_FILE_SENSITIVE_DENIED".to_string());
    }
    let ext = resolved
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if !SAFE_OPEN_EXTENSIONS.contains(&ext.as_str()) {
        return Err("V3_LOCAL_FILE_EXTENSION_DENIED".to_string());
    }
    Ok(resolved)
}

/// Parse a desktop dialog filter string like `"Images (*.png;*.jpg)"` into a
/// display name and extension list. Returns `None` for malformed filters.
pub fn parse_dialog_filter(filter: &str) -> Option<(String, Vec<String>)> {
    let open = filter.find('(')?;
    let close = filter.rfind(')')?;
    if close <= open + 1 || !filter[close + 1..].trim().is_empty() {
        return None;
    }
    let name = filter[..open].trim();
    if name.is_empty() {
        return None;
    }
    let mut extensions = Vec::new();
    for raw in filter[open + 1..close].split(';') {
        let pattern = raw.trim();
        // `*.*` is the desktop dialog's "all files" wildcard (same mapping as
        // the frontend `parseDialogFilters`).
        if pattern == "*.*" {
            extensions.push("*".to_string());
            continue;
        }
        let ext = pattern
            .strip_prefix("*.")
            .or_else(|| pattern.strip_prefix('.'))
            .unwrap_or(pattern);
        let mut chars = ext.chars();
        let Some(first) = chars.next() else {
            return None;
        };
        if !first.is_ascii_alphanumeric()
            || !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        {
            return None;
        }
        extensions.push(ext.to_ascii_lowercase());
    }
    if extensions.is_empty() {
        return None;
    }
    Some((name.to_owned(), extensions))
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct LocalFilePreview {
    pub content: String,
    pub truncated: bool,
    pub size_bytes: u64,
}

/// Read a bounded UTF-8 preview from an already-authorized regular file.
/// This helper never opens a process and never resolves paths itself; callers
/// must pass the canonical path returned by
/// `validate_local_file_action_target`.
pub fn read_local_file_preview(path: &Path) -> Result<LocalFilePreview, String> {
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if !TEXT_PREVIEW_EXTENSIONS.contains(&extension.as_str()) {
        return Err("V3_LOCAL_FILE_PREVIEW_UNSUPPORTED".to_string());
    }
    let metadata = std::fs::metadata(path).map_err(preview_read_error)?;
    if !metadata.is_file() {
        return Err("V3_LOCAL_FILE_NOT_FOUND".to_string());
    }
    let file = std::fs::File::open(path).map_err(preview_read_error)?;
    let mut bytes =
        Vec::with_capacity(metadata.len().min(MAX_LOCAL_FILE_PREVIEW_BYTES as u64) as usize);
    file.take(MAX_LOCAL_FILE_PREVIEW_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(preview_read_error)?;
    let truncated = bytes.len() > MAX_LOCAL_FILE_PREVIEW_BYTES;
    let mut end = bytes.len().min(MAX_LOCAL_FILE_PREVIEW_BYTES);
    // If the byte cap splits a UTF-8 sequence, backtrack to its leading byte.
    // This is bounded by the UTF-8 continuation run and does not repeatedly
    // validate the whole prefix for malformed text files.
    while end > 0 && end < bytes.len() && (bytes[end] & 0xC0) == 0x80 {
        end -= 1;
    }
    bytes.truncate(end);
    let mut content = String::from_utf8_lossy(&bytes).into_owned();
    if let Some(stripped) = content.strip_prefix('\u{FEFF}') {
        content = stripped.to_owned();
    }
    Ok(LocalFilePreview {
        content,
        truncated,
        size_bytes: metadata.len(),
    })
}

/// Detect the image format from its magic bytes; returns the MIME type when
/// the content matches one of the allowed raster formats (never trusts the
/// file extension alone).
fn image_mime_from_magic(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return Some("image/png");
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some("image/jpeg");
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some("image/gif");
    }
    if bytes.starts_with(b"BM") {
        return Some("image/bmp");
    }
    None
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct LocalImagePreview {
    pub mime_type: String,
    pub data_base64: String,
    pub size_bytes: u64,
}

/// Read a bounded image preview from an already-authorized regular file.
/// The caller must have run `validate_local_file_action_target` first; this
/// helper never resolves paths or follows symlinks.
pub fn read_local_file_image_preview(path: &Path) -> Result<LocalImagePreview, String> {
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if !IMAGE_PREVIEW_EXTENSIONS.contains(&extension.as_str()) {
        return Err("V3_LOCAL_FILE_PREVIEW_UNSUPPORTED".to_string());
    }
    let metadata = std::fs::symlink_metadata(path).map_err(preview_read_error)?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err("V3_LOCAL_FILE_NOT_FOUND".to_string());
    }
    if metadata.len() == 0 || metadata.len() > MAX_LOCAL_IMAGE_PREVIEW_BYTES as u64 {
        return Err("V3_LOCAL_FILE_PREVIEW_TOO_LARGE".to_string());
    }
    let file = std::fs::File::open(path).map_err(preview_read_error)?;
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(MAX_LOCAL_IMAGE_PREVIEW_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(preview_read_error)?;
    if bytes.len() > MAX_LOCAL_IMAGE_PREVIEW_BYTES {
        return Err("V3_LOCAL_FILE_PREVIEW_TOO_LARGE".to_string());
    }
    let Some(mime_type) = image_mime_from_magic(&bytes) else {
        return Err("V3_LOCAL_FILE_PREVIEW_UNSUPPORTED".to_string());
    };
    Ok(LocalImagePreview {
        mime_type: mime_type.to_owned(),
        data_base64: B64.encode(&bytes),
        size_bytes: metadata.len(),
    })
}

fn preview_read_error(error: std::io::Error) -> String {
    match error.kind() {
        std::io::ErrorKind::PermissionDenied => "V3_LOCAL_FILE_PREVIEW_DENIED".to_string(),
        std::io::ErrorKind::NotFound => "V3_LOCAL_FILE_NOT_FOUND".to_string(),
        _ => "V3_LOCAL_FILE_PREVIEW_READ_FAILED".to_string(),
    }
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
    fn dialog_filter_parsing_rejects_malformed_input() {
        assert_eq!(
            parse_dialog_filter("Images (*.png;*.JPG)"),
            Some((
                "Images".to_string(),
                vec!["png".to_string(), "jpg".to_string()]
            ))
        );
        assert_eq!(
            parse_dialog_filter("All (*.*)"),
            Some(("All".to_string(), vec!["*".to_string()]))
        );
        assert!(parse_dialog_filter("Images").is_none());
        assert!(parse_dialog_filter("Images ()").is_none());
        assert!(parse_dialog_filter("Images (*.png) trailing").is_none());
        assert!(parse_dialog_filter("Images (*.p ng)").is_none());
    }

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
    fn text_preview_is_bounded_and_strips_utf8_bom() {
        let dir = std::env::temp_dir().join(format!("eostage-preview-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("preview.csv");
        std::fs::write(&file, "\u{FEFF}id,name\n1,alpha\n").unwrap();
        let preview = read_local_file_preview(&file).unwrap();
        assert_eq!(preview.content, "id,name\n1,alpha\n");
        assert!(!preview.truncated);
        assert_eq!(
            preview.size_bytes,
            "\u{FEFF}id,name\n1,alpha\n".len() as u64
        );

        let large = dir.join("large.txt");
        std::fs::write(&large, vec![b'a'; MAX_LOCAL_FILE_PREVIEW_BYTES + 32]).unwrap();
        let preview = read_local_file_preview(&large).unwrap();
        assert!(preview.truncated);
        assert_eq!(preview.content.len(), MAX_LOCAL_FILE_PREVIEW_BYTES);

        let mut split_utf8 = vec![b'a'; MAX_LOCAL_FILE_PREVIEW_BYTES - 1];
        split_utf8.extend_from_slice("é".as_bytes());
        let multibyte = dir.join("multibyte.txt");
        std::fs::write(&multibyte, split_utf8).unwrap();
        let preview = read_local_file_preview(&multibyte).unwrap();
        assert!(preview.truncated);
        assert_eq!(preview.content.len(), MAX_LOCAL_FILE_PREVIEW_BYTES - 1);

        let spreadsheet = dir.join("preview.xlsx");
        std::fs::write(&spreadsheet, b"not text").unwrap();
        assert_eq!(
            read_local_file_preview(&spreadsheet).unwrap_err(),
            "V3_LOCAL_FILE_PREVIEW_UNSUPPORTED"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn image_preview_requires_magic_bytes_and_bounded_size() {
        let dir = std::env::temp_dir().join(format!("eostage-img-preview-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // A minimal PNG signature is enough for the magic check.
        let png = dir.join("scene.png");
        let mut bytes = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        bytes.extend_from_slice(&[0u8; 16]);
        std::fs::write(&png, &bytes).unwrap();
        let preview = read_local_file_image_preview(&png).unwrap();
        assert_eq!(preview.mime_type, "image/png");
        assert_eq!(preview.size_bytes, bytes.len() as u64);
        assert!(!preview.data_base64.is_empty());

        // Extension says PNG, content is not an image: refused (no script/HTML sniffing).
        let fake = dir.join("fake.png");
        std::fs::write(&fake, b"<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>").unwrap();
        assert_eq!(
            read_local_file_image_preview(&fake).unwrap_err(),
            "V3_LOCAL_FILE_PREVIEW_UNSUPPORTED"
        );
        // SVG is not an accepted preview extension at all.
        let svg = dir.join("a.svg");
        std::fs::write(&svg, b"<svg/>").unwrap();
        assert_eq!(
            read_local_file_image_preview(&svg).unwrap_err(),
            "V3_LOCAL_FILE_PREVIEW_UNSUPPORTED"
        );
        // Empty file and oversized file are refused.
        let empty = dir.join("empty.png");
        std::fs::write(&empty, b"").unwrap();
        assert_eq!(
            read_local_file_image_preview(&empty).unwrap_err(),
            "V3_LOCAL_FILE_PREVIEW_TOO_LARGE"
        );
        let big = dir.join("big.png");
        let mut big_bytes = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        big_bytes.extend(std::iter::repeat(0u8).take(MAX_LOCAL_IMAGE_PREVIEW_BYTES));
        std::fs::write(&big, &big_bytes).unwrap();
        assert_eq!(
            read_local_file_image_preview(&big).unwrap_err(),
            "V3_LOCAL_FILE_PREVIEW_TOO_LARGE"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn preview_permission_denied_is_distinct_from_missing() {
        assert_eq!(
            preview_read_error(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "denied",
            )),
            "V3_LOCAL_FILE_PREVIEW_DENIED"
        );
        assert_eq!(
            preview_read_error(std::io::Error::new(std::io::ErrorKind::NotFound, "missing")),
            "V3_LOCAL_FILE_NOT_FOUND"
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let dir = std::env::temp_dir().join(format!("eostage-denied-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let file = dir.join("denied.txt");
            std::fs::write(&file, b"secret").unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
            // Root can read mode-000 files; the mapper regression above still
            // covers the platform error without making the test root-dependent.
            if std::fs::read(&file).is_err() {
                assert_eq!(
                    read_local_file_preview(&file).unwrap_err(),
                    "V3_LOCAL_FILE_PREVIEW_DENIED"
                );
            }
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn authorized_non_canonical_alias_returns_the_canonical_identity() {
        let dir = std::env::temp_dir().join(format!("eostage-alias-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("scene.csv");
        std::fs::write(&file, b"id\n1\n").unwrap();
        let alias = dir.join("alias.csv");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&file, &alias).unwrap();
        #[cfg(windows)]
        if std::os::windows::fs::symlink_file(&file, &alias).is_err() {
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        let resolved = validate_local_file_action_target(
            alias.to_str().unwrap(),
            true,
            Some(dir.to_str().unwrap()),
            &[],
        )
        .unwrap();
        assert_eq!(resolved, canonical(&file).unwrap());
        assert_ne!(alias, resolved);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn configured_root_is_canonicalized_before_containment() {
        let dir = std::env::temp_dir().join(format!("eostage-open-root-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("scene.csv");
        std::fs::write(&file, b"id\n1\n").unwrap();
        let resolved =
            validate_local_file_action_target(file.to_str().unwrap(), true, dir.to_str(), &[])
                .unwrap();
        assert_eq!(resolved, canonical(&file).unwrap());
        let outside =
            std::env::temp_dir().join(format!("eostage-outside-{}.csv", std::process::id()));
        std::fs::write(&outside, b"id\n").unwrap();
        assert!(validate_local_file_action_target(
            outside.to_str().unwrap(),
            true,
            dir.to_str(),
            &[]
        )
        .is_err());
        let sibling = std::env::temp_dir().join(format!(
            "eostage-outside-sibling-{}.csv",
            std::process::id()
        ));
        std::fs::write(&sibling, b"id\n").unwrap();
        let approved = vec![canonical(&outside).unwrap(), canonical(&sibling).unwrap()];
        assert!(validate_local_file_action_target(
            outside.to_str().unwrap(),
            true,
            dir.to_str(),
            &approved
        )
        .is_ok());
        assert!(validate_local_file_action_target(
            sibling.to_str().unwrap(),
            true,
            dir.to_str(),
            &approved
        )
        .is_ok());
        assert!(validate_local_file_action_target(
            dir.to_str().unwrap(),
            true,
            dir.to_str(),
            &approved
        )
        .is_err());
        let _ = std::fs::remove_file(sibling);
        let _ = std::fs::remove_file(outside);
        let _ = std::fs::remove_dir_all(dir);
    }
}
