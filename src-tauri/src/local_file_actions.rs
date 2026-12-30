//! Desktop-shell boundary for opening or revealing a local exported file with
//! the operating system. Commands validate the target; only these helpers own
//! the process spawn.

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

/// Canonicalization is the only comparison used for authorization. Both sides
/// are canonicalized, which resolves macOS /var aliases and Windows verbatim
/// prefixes instead of rejecting every normal Windows path.
fn canonical(path: &Path) -> Option<PathBuf> {
    std::fs::canonicalize(path).ok()
}

pub(crate) fn sensitive_reason(path: &Path) -> bool {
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

pub(crate) fn authorized_roots(configured: Option<&str>) -> Vec<PathBuf> {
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

fn current_home_dirs() -> Vec<PathBuf> {
    ["HOME", "USERPROFILE"]
        .into_iter()
        .filter_map(std::env::var_os)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .collect()
}

/// Resolve a candidate export directory path even when one or more trailing
/// subdirectories have not been created yet.
///
/// Rejects relative paths, `.`/`..` traversal segments, control characters,
/// UNC/device paths, dangling symlinks, and non-directory existing ancestors,
/// then canonicalizes the nearest existing directory ancestor and re-appends
/// the uncreated tail segments.
fn canonicalize_directory_for_creation(path: &Path) -> Option<PathBuf> {
    let raw = path.to_string_lossy();
    if raw.is_empty()
        || raw.len() > 1024
        || raw.chars().any(char::is_control)
        || is_unc_or_device_path(&raw)
        || raw
            .split(['/', '\\'])
            .any(|segment| segment == "." || segment == "..")
    {
        return None;
    }
    if !path.is_absolute()
        || path
            .components()
            .any(|part| matches!(part, Component::CurDir | Component::ParentDir))
    {
        return None;
    }
    let mut existing_ancestor: &Path = path;
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    while !existing_ancestor.exists() {
        if std::fs::symlink_metadata(existing_ancestor).is_ok() {
            return None;
        }
        let name = existing_ancestor.file_name()?;
        tail.push(name.to_os_string());
        existing_ancestor = existing_ancestor.parent()?;
    }
    if !existing_ancestor.is_dir() {
        return None;
    }
    let mut resolved = canonical(existing_ancestor)?;
    if !resolved.is_dir() {
        return None;
    }
    for segment in tail.into_iter().rev() {
        resolved.push(segment);
    }
    Some(resolved)
}

fn authorized_export_roots_from_homes(configured: Option<&str>, homes: &[PathBuf]) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(root) = configured.map(str::trim).filter(|root| !root.is_empty()) {
        if let Some(resolved) = canonicalize_directory_for_creation(Path::new(root)) {
            roots.push(resolved);
        }
    }
    for home in homes {
        if !home.is_dir() {
            continue;
        }
        for sub in ["Downloads", "Documents"] {
            if let Some(resolved) = canonicalize_directory_for_creation(&home.join(sub)) {
                if !roots.contains(&resolved) {
                    roots.push(resolved);
                }
            }
        }
    }
    roots
}

fn default_workbench_export_root_from_homes(
    configured: Option<&str>,
    homes: &[PathBuf],
) -> Option<PathBuf> {
    if let Some(root) = configured.map(str::trim).filter(|root| !root.is_empty()) {
        return Some(PathBuf::from(root));
    }
    let mut fallback: Option<PathBuf> = None;
    for home in homes {
        if !home.is_dir() {
            continue;
        }
        let downloads = home.join("Downloads");
        if downloads.is_dir() {
            return Some(downloads);
        }
        let documents = home.join("Documents");
        if documents.is_dir() {
            return Some(documents);
        }
        if fallback.is_none() {
            if canonicalize_directory_for_creation(&downloads).is_some() {
                fallback = Some(downloads);
            } else if canonicalize_directory_for_creation(&documents).is_some() {
                fallback = Some(documents);
            }
        }
    }
    fallback
}

/// Resolve the default export directory for workbench one-click vector exports:
/// use the configured download/export root when present, otherwise fall back to
/// the user's Downloads directory (falling back to Documents) so clean installs
/// work out of the box and land inside the authorized export roots.
#[cfg(test)]
pub(crate) fn default_workbench_export_root(configured: Option<&str>) -> Option<PathBuf> {
    let homes = current_home_dirs();
    default_workbench_export_root_from_homes(configured, &homes)
}

fn resolve_workbench_export_directory_with_homes(
    requested_output_dir: Option<&str>,
    configured_root: Option<&str>,
    homes: &[PathBuf],
) -> Result<PathBuf, String> {
    let (requested, err_code) = match requested_output_dir
        .map(str::trim)
        .filter(|dir| !dir.is_empty())
    {
        Some(raw) => (PathBuf::from(raw), "V3_EXPORT_DIR_OUTSIDE_AUTHORIZED_ROOTS"),
        None => (
            default_workbench_export_root_from_homes(configured_root, homes)
                .ok_or_else(|| "V3_EXPORT_ROOT_UNAVAILABLE".to_string())?,
            "V3_EXPORT_ROOT_UNAVAILABLE",
        ),
    };
    let resolved =
        canonicalize_directory_for_creation(&requested).ok_or_else(|| err_code.to_string())?;
    let roots = authorized_export_roots_from_homes(configured_root, homes);
    if roots.is_empty() || !roots.iter().any(|root| resolved.starts_with(root)) {
        return Err(err_code.to_string());
    }
    Ok(windows_display_path(&resolved))
}

/// Confine workbench vector exports strictly to authorized export roots
/// (configured output root, plus `Downloads` and `Documents` under the user's
/// home directory), resolving uncreated roots through their existing directory
/// ancestors so the writer can create the selected root on first use.
///
/// Both the omitted (`None`) default root path and an explicit `Some(dir)` path
/// go through the same validation pipeline: reject `.`/`..` segments, dangling
/// symlinks, and non-directory ancestors, canonicalize the nearest existing
/// ancestor, verify containment, and strip Windows `\\?\` extended prefixes via
/// [`windows_display_path`].
pub(crate) fn resolve_workbench_export_directory(
    requested_output_dir: Option<&str>,
    configured_root: Option<&str>,
) -> Result<PathBuf, String> {
    let homes = current_home_dirs();
    resolve_workbench_export_directory_with_homes(requested_output_dir, configured_root, &homes)
}

/// Maximum number of local files accepted by a single atomic batch action
/// (e.g. clipboard multi-file copy or metadata refresh).
pub const MAX_LOCAL_FILE_BATCH: usize = 64;

/// Strip Windows verbatim drive prefix (`\\?\C:\...` -> `C:\...`) while
/// preserving non-drive device/UNC prefixes untouched so callers reject them.
#[cfg(any(windows, test))]
pub fn strip_verbatim_drive_prefix_str(raw: &str) -> String {
    if let Some(rest) = raw.strip_prefix(r"\\?\") {
        let bytes = rest.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            return rest.to_owned();
        }
    }
    raw.to_owned()
}

/// Convert a canonical path to a Win32 Shell-safe display path on Windows
/// (stripping `\\?\` for drive-letter paths). No-op on Unix.
pub fn windows_display_path(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        PathBuf::from(strip_verbatim_drive_prefix_str(&path.to_string_lossy()))
    }
    #[cfg(not(windows))]
    {
        path.to_path_buf()
    }
}

pub(crate) fn is_unc_or_device_path(trimmed: &str) -> bool {
    let norm = trimmed.replace('/', "\\");
    let lower = norm.to_ascii_lowercase();
    if lower.starts_with(r"\\?\unc\") || lower.starts_with(r"\\.\") || lower.starts_with(r"\??\") {
        return true;
    }
    if let Some(rest) = norm.strip_prefix(r"\\?\") {
        let bytes = rest.as_bytes();
        let is_drive = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
        return !is_drive;
    }
    trimmed.starts_with(r"\\") || trimmed.starts_with("//")
}

/// Validate an existing real directory before revealing it in the OS file manager.
///
/// The renderer cannot ask the host to open an arbitrary directory: the target
/// must be a real (non-symlink) directory outside sensitive trees, and it must
/// either live inside the configured export root / Downloads / Documents or be
/// an output directory this host itself recorded after a verified local write
/// ([`VerifiedLocalOutputDirectories`]).
pub fn validate_local_directory_action_target(
    path: &str,
    configured_root: Option<&str>,
    approved_directories: &[PathBuf],
) -> Result<PathBuf, String> {
    let trimmed = path.trim();
    if trimmed.is_empty()
        || trimmed.len() > 1024
        || trimmed.chars().any(char::is_control)
        || is_unc_or_device_path(trimmed)
    {
        return Err("V3_LOCAL_DIRECTORY_INVALID_PATH".to_string());
    }
    let requested = PathBuf::from(trimmed);
    if !requested.is_absolute() {
        return Err("V3_LOCAL_DIRECTORY_INVALID_PATH".to_string());
    }
    let link_meta = std::fs::symlink_metadata(&requested)
        .map_err(|_| "V3_LOCAL_DIRECTORY_NOT_FOUND".to_string())?;
    if link_meta.file_type().is_symlink() || !link_meta.is_dir() {
        return Err("V3_LOCAL_DIRECTORY_NOT_FOUND".to_string());
    }
    let resolved = canonical(&requested).ok_or("V3_LOCAL_DIRECTORY_NOT_FOUND")?;
    if sensitive_reason(&requested) || sensitive_reason(&resolved) {
        return Err("V3_LOCAL_DIRECTORY_SENSITIVE_DENIED".to_string());
    }
    let approved = approved_directories
        .iter()
        .any(|directory| resolved == *directory || resolved.starts_with(directory));
    let inside_export_root = authorized_roots(configured_root)
        .iter()
        .any(|root| resolved.starts_with(root));
    if !approved && !inside_export_root {
        return Err("V3_LOCAL_DIRECTORY_ROOT_DENIED".to_string());
    }
    Ok(windows_display_path(&resolved))
}

/// Directories this desktop host verified as the output of a local write. Only
/// these (plus the configured export roots) may be handed to the OS folder
/// opener by the renderer.
#[derive(Default)]
pub struct VerifiedLocalOutputDirectories {
    directories: std::sync::Mutex<Vec<PathBuf>>,
}

impl VerifiedLocalOutputDirectories {
    const MAX_ENTRIES: usize = 64;

    /// Records one directory the host just wrote into. Non-existent or
    /// uncanonicalizable paths are ignored rather than authorizing a guess.
    pub fn record(&self, directory: &Path) {
        let Some(canonical) = canonical(directory) else {
            return;
        };
        let Ok(mut directories) = self.directories.lock() else {
            return;
        };
        if directories.iter().any(|existing| existing == &canonical) {
            return;
        }
        if directories.len() >= Self::MAX_ENTRIES {
            directories.remove(0);
        }
        directories.push(canonical);
    }

    pub fn snapshot(&self) -> Vec<PathBuf> {
        self.directories
            .lock()
            .map(|directories| directories.clone())
            .unwrap_or_default()
    }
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
    if trimmed.is_empty()
        || trimmed.len() > 1024
        || trimmed.chars().any(char::is_control)
        || is_unc_or_device_path(trimmed)
    {
        return Err("V3_LOCAL_FILE_INVALID_PATH".to_string());
    }
    let requested = PathBuf::from(trimmed);
    if !requested.is_absolute() || !requested.is_file() {
        return Err("V3_LOCAL_FILE_NOT_FOUND".to_string());
    }
    let resolved = canonical(&requested).ok_or("V3_LOCAL_FILE_NOT_FOUND")?;
    if !resolved.is_file() {
        return Err("V3_LOCAL_FILE_NOT_FOUND".to_string());
    }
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
    Ok(windows_display_path(&resolved))
}

/// Atomically validate a batch of local file targets (`1..=64`), deduplicating
/// by canonical path while preserving input order. Fails closed if ANY path
/// fails validation.
pub fn validate_local_file_batch(
    paths: &[String],
    for_open: bool,
    configured_root: Option<&str>,
    approved_exports: &[PathBuf],
) -> Result<Vec<PathBuf>, String> {
    if paths.is_empty() {
        return Err("V3_LOCAL_FILE_EMPTY_BATCH".to_string());
    }
    if paths.len() > MAX_LOCAL_FILE_BATCH {
        return Err("V3_LOCAL_FILE_BATCH_TOO_LARGE".to_string());
    }
    let mut resolved_batch = Vec::with_capacity(paths.len());
    for raw in paths {
        let resolved =
            validate_local_file_action_target(raw, for_open, configured_root, approved_exports)?;
        if !resolved_batch.contains(&resolved) {
            resolved_batch.push(resolved);
        }
    }
    Ok(resolved_batch)
}

/// Resolve and validate a target directory from either a verified directory
/// path or a verified local file path (returning its real, non-symlink parent
/// directory outside sensitive trees).
pub fn resolve_parent_directory(
    path: &str,
    configured_root: Option<&str>,
    approved_exports: &[PathBuf],
    approved_directories: &[PathBuf],
) -> Result<PathBuf, String> {
    let trimmed = path.trim();
    if trimmed.is_empty()
        || trimmed.len() > 1024
        || trimmed.chars().any(char::is_control)
        || is_unc_or_device_path(trimmed)
    {
        return Err("V3_LOCAL_DIRECTORY_INVALID_PATH".to_string());
    }
    let requested = PathBuf::from(trimmed);
    if !requested.is_absolute() {
        return Err("V3_LOCAL_DIRECTORY_INVALID_PATH".to_string());
    }
    let link_meta = std::fs::symlink_metadata(&requested)
        .map_err(|_| "V3_LOCAL_DIRECTORY_NOT_FOUND".to_string())?;
    if link_meta.is_dir() && !link_meta.file_type().is_symlink() {
        return validate_local_directory_action_target(
            trimmed,
            configured_root,
            approved_directories,
        );
    }
    let resolved_file =
        validate_local_file_action_target(trimmed, false, configured_root, approved_exports)?;
    let parent = resolved_file
        .parent()
        .ok_or_else(|| "V3_LOCAL_DIRECTORY_NOT_FOUND".to_string())?;
    let parent_meta = std::fs::symlink_metadata(parent)
        .map_err(|_| "V3_LOCAL_DIRECTORY_NOT_FOUND".to_string())?;
    if parent_meta.file_type().is_symlink() || !parent_meta.is_dir() {
        return Err("V3_LOCAL_DIRECTORY_NOT_FOUND".to_string());
    }
    let canonical_parent = canonical(parent).ok_or("V3_LOCAL_DIRECTORY_NOT_FOUND")?;
    if sensitive_reason(&canonical_parent) {
        return Err("V3_LOCAL_DIRECTORY_SENSITIVE_DENIED".to_string());
    }
    Ok(windows_display_path(&canonical_parent))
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

fn preview_read_error(error: std::io::Error) -> String {
    match error.kind() {
        std::io::ErrorKind::PermissionDenied => "V3_LOCAL_FILE_PREVIEW_DENIED".to_string(),
        std::io::ErrorKind::NotFound => "V3_LOCAL_FILE_NOT_FOUND".to_string(),
        _ => "V3_LOCAL_FILE_PREVIEW_READ_FAILED".to_string(),
    }
}

/// Encode a Unix absolute path (raw bytes) as an RFC 3986 `file://` URI.
///
/// Only unreserved URI characters (`A-Z`, `a-z`, `0-9`, `-`, `.`, `_`, `~`) and
/// path separators (`/`) are emitted literally; all other bytes (spaces, UTF-8
/// multibyte sequences, quotes, commas, semicolons, `#`, `?`, `%`, etc.) are
/// uppercase percent-encoded (`%XX`). Control characters (including NUL, CR, LF)
/// and non-absolute paths are rejected so the output is safe for D-Bus GVariant
/// strings, `dbus-send` comma-delimited arrays, and `text/uri-list` payloads.
pub fn encode_unix_path_as_file_uri(path_bytes: &[u8]) -> Result<String, String> {
    if path_bytes.is_empty() || path_bytes[0] != b'/' {
        return Err("V3_LOCAL_FILE_INVALID_PATH".to_string());
    }
    let mut out = String::with_capacity("file://".len() + path_bytes.len() + 16);
    out.push_str("file://");
    for &byte in path_bytes {
        if byte < 0x20 || byte == 0x7F {
            return Err("V3_LOCAL_FILE_INVALID_PATH".to_string());
        }
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/') {
            out.push(byte as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(out, "%{byte:02X}");
        }
    }
    Ok(out)
}

/// Encode a filesystem `Path` as an RFC 3986 `file://` URI on Unix-like paths.
pub fn encode_path_as_file_uri(path: &Path) -> Result<String, String> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt as _;
        encode_unix_path_as_file_uri(path.as_os_str().as_bytes())
    }
    #[cfg(not(unix))]
    {
        let text = path.to_string_lossy();
        let normalized = text.replace('\\', "/");
        encode_unix_path_as_file_uri(normalized.as_bytes())
    }
}

/// Sanitize a Unix path argument for `xdg-open` (absolute, non-empty, no
/// control characters, never passed through a shell).
pub fn sanitize_linux_path_arg(path: &Path) -> Result<String, String> {
    let raw = path.to_string_lossy();
    if raw.is_empty() || !raw.starts_with('/') || raw.chars().any(char::is_control) {
        return Err("V3_LOCAL_FILE_INVALID_PATH".to_string());
    }
    Ok(raw.into_owned())
}

const APPIMAGE_SCRUB_REMOVE_KEYS: &[&str] = &[
    "GDK_BACKEND",
    "GTK_THEME",
    "GTK_PATH",
    "GTK_EXE_PREFIX",
    "GTK_DATA_PREFIX",
    "GTK_IM_MODULE_FILE",
    "GDK_PIXBUF_MODULE_FILE",
    "GDK_PIXBUF_MODULEDIR",
    "GI_TYPELIB_PATH",
    "GIO_EXTRA_MODULES",
    "GSETTINGS_SCHEMA_DIR",
    "GST_PLUGIN_SYSTEM_PATH",
    "GST_PLUGIN_SYSTEM_PATH_1_0",
    "QT_PLUGIN_PATH",
    "PYTHONHOME",
    "PYTHONPATH",
    "PERLLIB",
];

/// Environment mutations to apply before spawning a host Linux desktop tool so
/// AppImage-bundled libraries/plugins never leak into host binaries.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct LinuxAppImageEnvScrub {
    pub remove_keys: Vec<String>,
    pub set_vars: Vec<(String, String)>,
}

fn is_under_appdir(segment: &str, appdir: &str) -> bool {
    let normalized = segment.trim_end_matches('/');
    normalized == appdir
        || normalized
            .strip_prefix(appdir)
            .is_some_and(|rest| rest.starts_with('/'))
}

fn strip_appdir_colon_list(value: &str, appdir: &str) -> Option<String> {
    let mut kept = Vec::new();
    let mut stripped_any = false;
    for segment in value.split(':') {
        if segment.is_empty() {
            continue;
        }
        if is_under_appdir(segment, appdir) {
            stripped_any = true;
        } else {
            kept.push(segment);
        }
    }
    if !stripped_any {
        return None;
    }
    Some(kept.join(":"))
}

/// Compute the AppImage environment scrub plan from an arbitrary environment map.
/// Returns an empty no-op plan when neither `APPIMAGE` nor `APPDIR` is set.
pub fn compute_linux_appimage_env_scrub(
    env: &std::collections::BTreeMap<String, String>,
) -> LinuxAppImageEnvScrub {
    let has_appimage = env
        .get("APPIMAGE")
        .is_some_and(|value| !value.trim().is_empty());
    let appdir = env
        .get("APPDIR")
        .map(|value| value.trim().trim_end_matches('/'))
        .filter(|value| !value.is_empty());
    if !has_appimage && appdir.is_none() {
        return LinuxAppImageEnvScrub::default();
    }

    let mut plan = LinuxAppImageEnvScrub {
        remove_keys: APPIMAGE_SCRUB_REMOVE_KEYS
            .iter()
            .map(|key| (*key).to_string())
            .collect(),
        set_vars: Vec::new(),
    };

    if let Some(appdir_prefix) = appdir {
        for key in ["LD_LIBRARY_PATH", "XDG_DATA_DIRS", "PATH"] {
            if let Some(raw) = env.get(key) {
                if let Some(cleaned) = strip_appdir_colon_list(raw, appdir_prefix) {
                    if cleaned.is_empty() {
                        plan.remove_keys.push(key.to_string());
                    } else {
                        plan.set_vars.push((key.to_string(), cleaned));
                    }
                }
            }
        }
    }

    plan
}

/// Apply a computed AppImage environment scrub to a `Command` using the given map.
pub fn scrub_linux_appimage_env_with_map(
    cmd: &mut std::process::Command,
    env: &std::collections::BTreeMap<String, String>,
) {
    let plan = compute_linux_appimage_env_scrub(env);
    for key in plan.remove_keys {
        cmd.env_remove(key);
    }
    for (key, value) in plan.set_vars {
        cmd.env(key, value);
    }
}

/// Scrub AppImage runtime environment variables from `cmd` using the current
/// process environment before spawning a host Linux desktop tool.
#[allow(dead_code)]
pub(crate) fn scrub_linux_appimage_env(cmd: &mut std::process::Command) {
    let env: std::collections::BTreeMap<String, String> = std::env::vars().collect();
    scrub_linux_appimage_env_with_map(cmd, &env);
}

/// Spawn `xdg-open` on Linux with AppImage environment scrubbed, null stdio,
/// and a lightweight background reaper thread so callers never leak `<defunct>`
/// child processes or pollute host file managers with `$APPDIR` libraries.
#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) fn spawn_linux_xdg_open(target: &Path) -> std::io::Result<()> {
    let mut cmd = std::process::Command::new("xdg-open");
    cmd.arg(target)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    scrub_linux_appimage_env(&mut cmd);
    let mut child = cmd.spawn()?;
    let _ = std::thread::Builder::new()
        .name("linux-xdg-open-reaper".to_string())
        .spawn(move || {
            let _ = child.wait();
        });
    Ok(())
}

/// Build the ordered Linux reveal strategy for a file:
/// 1. D-Bus `org.freedesktop.FileManager1.ShowItems` via `gdbus` (preferred)
///    or `dbus-send`, highlighting the exact file in the user's file manager.
/// 2. Fallback to `xdg-open <parent_dir>`.
#[allow(dead_code)]
pub fn build_linux_reveal_commands(
    path: &Path,
    has_tool: impl Fn(&str) -> bool,
) -> Result<Vec<(String, Vec<String>)>, String> {
    let _ = sanitize_linux_path_arg(path)?;
    let uri = encode_path_as_file_uri(path)?;
    let parent = path.parent().unwrap_or(path);
    let parent_arg = sanitize_linux_path_arg(parent)?;

    let mut plan = Vec::with_capacity(2);
    if has_tool("gdbus") {
        plan.push((
            "gdbus".to_string(),
            vec![
                "call".to_string(),
                "--session".to_string(),
                "--timeout".to_string(),
                "5".to_string(),
                "--dest".to_string(),
                "org.freedesktop.FileManager1".to_string(),
                "--object-path".to_string(),
                "/org/freedesktop/FileManager1".to_string(),
                "--method".to_string(),
                "org.freedesktop.FileManager1.ShowItems".to_string(),
                format!("['{uri}']"),
                String::new(),
            ],
        ));
    } else if has_tool("dbus-send") {
        plan.push((
            "dbus-send".to_string(),
            vec![
                "--session".to_string(),
                "--dest=org.freedesktop.FileManager1".to_string(),
                "--type=method_call".to_string(),
                "--print-reply".to_string(),
                "--reply-timeout=5000".to_string(),
                "/org/freedesktop/FileManager1".to_string(),
                "org.freedesktop.FileManager1.ShowItems".to_string(),
                format!("array:string:{uri}"),
                "string:".to_string(),
            ],
        ));
    }
    plan.push(("xdg-open".to_string(), vec![parent_arg]));
    Ok(plan)
}

#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) fn linux_tool_in_path(tool: &str) -> bool {
    use std::os::unix::fs::PermissionsExt as _;

    if tool.is_empty() || tool.contains('/') {
        return false;
    }
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path_var).any(|dir| {
        let candidate = dir.join(tool);
        std::fs::metadata(&candidate)
            .map(|meta| meta.is_file() && (meta.permissions().mode() & 0o111) != 0)
            .unwrap_or(false)
    })
}

#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) fn spawn_linux_detached(
    program: &str,
    args: &[String],
    current_dir: Option<&Path>,
) -> Result<(), String> {
    let mut cmd = std::process::Command::new(program);
    scrub_linux_appimage_env(&mut cmd);
    cmd.args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    if let Some(dir) = current_dir {
        cmd.current_dir(dir);
    }
    let child = cmd
        .spawn()
        .map_err(|error| format!("failed to launch {program}: {error}"))?;
    let child_slot = std::sync::Arc::new(std::sync::Mutex::new(Some(child)));
    let reaper_slot = std::sync::Arc::clone(&child_slot);
    if std::thread::Builder::new()
        .name("linux-child-reaper".to_string())
        .spawn(move || {
            if let Ok(mut guard) = reaper_slot.lock() {
                if let Some(mut c) = guard.take() {
                    drop(guard);
                    let _ = c.wait();
                }
            }
        })
        .is_err()
    {
        if let Ok(mut guard) = child_slot.lock() {
            if let Some(mut c) = guard.take() {
                drop(guard);
                let _ = c.wait();
            }
        }
    }
    Ok(())
}

/// Hand an existing local file to the operating system's default app without
/// a shell in between.
pub fn open_local_file(path: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let result = std::process::Command::new("open")
            .arg("--")
            .arg(path)
            .output()
            .map_err(|error| error.to_string())?;
        command_result(result, "open the file")
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::ffi::OsStrExt as _;
        use windows_sys::Win32::System::Com::{
            CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
        };
        let display_path = windows_display_path(path);
        let wide_op: Vec<u16> = "open\0".encode_utf16().collect();
        let mut wide_path: Vec<u16> = display_path.as_os_str().encode_wide().collect();
        wide_path.push(0);
        let co_hr = unsafe {
            CoInitializeEx(
                std::ptr::null(),
                (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
            )
        };
        let should_uninit = co_hr == 0 || co_hr == 1;
        // SAFETY: Both strings are valid NUL-terminated UTF-16 buffers living
        // for the full duration of ShellExecuteW; no shell command interpolation occurs.
        let code = unsafe {
            windows_sys::Win32::UI::Shell::ShellExecuteW(
                std::ptr::null_mut(),
                wide_op.as_ptr(),
                wide_path.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL,
            )
        } as isize;
        if should_uninit {
            unsafe {
                CoUninitialize();
            }
        }
        if code > 32 {
            Ok(())
        } else {
            Err(format!(
                "the operating system could not open the file (ShellExecuteW code {code})"
            ))
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let arg = sanitize_linux_path_arg(path)?;
        spawn_linux_detached("xdg-open", &[arg], None)
    }
}

/// Reveal one file in Finder (macOS) / Explorer (Windows) / the file manager.
pub fn reveal_local_file(path: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let result = std::process::Command::new("open")
            .arg("-R")
            .arg("--")
            .arg(path)
            .output()
            .map_err(|error| error.to_string())?;
        command_result(result, "reveal the folder")
    }
    #[cfg(target_os = "windows")]
    {
        let result = std::process::Command::new("explorer.exe")
            .arg(format!("/select,{}", windows_display_path(path).display()))
            .output()
            .map_err(|error| error.to_string())?;
        command_result(result, "reveal the folder")
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let plan = build_linux_reveal_commands(path, linux_tool_in_path)?;
        let mut last_err = None;
        for (program, args) in plan {
            if program == "xdg-open" {
                return spawn_linux_detached(&program, &args, None);
            }
            let mut cmd = std::process::Command::new(&program);
            scrub_linux_appimage_env(&mut cmd);
            match cmd.args(&args).stdin(std::process::Stdio::null()).output() {
                Ok(out) if out.status.success() => return Ok(()),
                Ok(out) => {
                    last_err = Some(format!(
                        "{program} exited with status {:?}",
                        out.status.code()
                    ));
                }
                Err(error) => {
                    last_err = Some(format!("failed to launch {program}: {error}"));
                }
            }
        }
        Err(last_err.unwrap_or_else(|| "V3_LINUX_REVEAL_FAILED".to_string()))
    }
}

/// Reveal one directory in Finder (macOS) / Explorer (Windows) / the file manager.
pub fn reveal_local_directory(path: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let result = std::process::Command::new("open")
            .arg("--")
            .arg(path)
            .output()
            .map_err(|error| error.to_string())?;
        command_result(result, "open the folder")
    }
    #[cfg(target_os = "windows")]
    {
        let result = std::process::Command::new("explorer.exe")
            .arg(windows_display_path(path).to_string_lossy().as_ref())
            .output()
            .map_err(|error| error.to_string())?;
        command_result(result, "open the folder")
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let arg = sanitize_linux_path_arg(path)?;
        spawn_linux_detached("xdg-open", &[arg], None)
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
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
    fn windows_verbatim_drive_prefix_normalized_and_unc_rejected() {
        assert_eq!(
            strip_verbatim_drive_prefix_str(r"\\?\C:\Users\demo\plot.png"),
            r"C:\Users\demo\plot.png"
        );
        assert_eq!(
            strip_verbatim_drive_prefix_str(r"\\?\UNC\server\share\plot.png"),
            r"\\?\UNC\server\share\plot.png"
        );
        assert!(!is_unc_or_device_path(r"\\?\C:\Users\demo\plot.png"));
        assert!(is_unc_or_device_path(r"\\?\UNC\server\share\plot.png"));
        assert!(is_unc_or_device_path(r"\\.\PhysicalDrive0"));
        assert!(is_unc_or_device_path(r"\??\C:\Windows"));
        assert!(is_unc_or_device_path(r"\\server\share\file.png"));
        assert!(is_unc_or_device_path("//server/share/file.png"));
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
    fn folder_opener_only_accepts_verified_output_directories() {
        let root = std::env::temp_dir().join(format!(
            "eostage-folder-opener-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let output_dir = root.join("workbench-output");
        let other_dir = root.join("unrelated");
        std::fs::create_dir_all(&output_dir).unwrap();
        std::fs::create_dir_all(&other_dir).unwrap();
        let canonical_output = std::fs::canonicalize(&output_dir).unwrap();

        let registry = VerifiedLocalOutputDirectories::default();
        registry.record(&output_dir);
        registry.record(&output_dir);
        assert_eq!(registry.snapshot(), vec![canonical_output.clone()]);

        assert_eq!(
            validate_local_directory_action_target(
                &output_dir.to_string_lossy(),
                None,
                &registry.snapshot(),
            )
            .unwrap(),
            windows_display_path(&canonical_output)
        );
        // A recorded .SAFE inside the recorded output directory stays openable.
        let safe_dir = output_dir
            .join("S1A_IW_SLC__1SSV_20250501T000500_20250501T000502_052001_04A1B2_ABCD.SAFE");
        std::fs::create_dir_all(&safe_dir).unwrap();
        registry.record(&safe_dir);
        assert!(validate_local_directory_action_target(
            &safe_dir.to_string_lossy(),
            None,
            &registry.snapshot(),
        )
        .is_ok());

        // Without a recorded grant (and outside the export roots) the folder is refused.
        assert_eq!(
            validate_local_directory_action_target(
                &other_dir.to_string_lossy(),
                None,
                &registry.snapshot(),
            ),
            Err("V3_LOCAL_DIRECTORY_ROOT_DENIED".to_string())
        );
        // A regular file is not a directory target.
        let file = output_dir.join("manifest.safe");
        std::fs::write(&file, b"<x/>").unwrap();
        assert_eq!(
            validate_local_directory_action_target(
                &file.to_string_lossy(),
                None,
                &registry.snapshot(),
            ),
            Err("V3_LOCAL_DIRECTORY_NOT_FOUND".to_string())
        );
        // Sibling directories that merely share the recorded prefix are refused.
        let sibling = output_dir.with_file_name("workbench-output-other");
        std::fs::create_dir_all(&sibling).unwrap();
        assert_eq!(
            validate_local_directory_action_target(
                &sibling.to_string_lossy(),
                None,
                &registry.snapshot(),
            ),
            Err("V3_LOCAL_DIRECTORY_ROOT_DENIED".to_string())
        );

        let _ = std::fs::remove_dir_all(&root);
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
        assert_eq!(resolved, windows_display_path(&canonical(&file).unwrap()));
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
        assert_eq!(resolved, windows_display_path(&canonical(&file).unwrap()));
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

    #[test]
    fn linux_file_uri_encoder_percent_encodes_reserved_and_utf8_bytes() {
        assert_eq!(
            encode_unix_path_as_file_uri(b"/home/user/exports/scene_01-v2.0~final.tif").unwrap(),
            "file:///home/user/exports/scene_01-v2.0~final.tif"
        );
        assert_eq!(
            encode_unix_path_as_file_uri(b"/home/user/my data/a,b'c; $(id) #1?%2.png").unwrap(),
            "file:///home/user/my%20data/a%2Cb%27c%3B%20%24%28id%29%20%231%3F%252.png"
        );
        assert_eq!(
            encode_unix_path_as_file_uri("/home/user/数据/结果.csv".as_bytes()).unwrap(),
            "file:///home/user/%E6%95%B0%E6%8D%AE/%E7%BB%93%E6%9E%9C.csv"
        );
        assert_eq!(
            encode_unix_path_as_file_uri(b"relative/file.csv").unwrap_err(),
            "V3_LOCAL_FILE_INVALID_PATH"
        );
        assert_eq!(
            encode_unix_path_as_file_uri(b"").unwrap_err(),
            "V3_LOCAL_FILE_INVALID_PATH"
        );
        assert_eq!(
            encode_unix_path_as_file_uri(b"/tmp/bad\nline.csv").unwrap_err(),
            "V3_LOCAL_FILE_INVALID_PATH"
        );
        assert_eq!(
            encode_unix_path_as_file_uri(b"/tmp/bad\0nul.csv").unwrap_err(),
            "V3_LOCAL_FILE_INVALID_PATH"
        );
    }

    #[test]
    fn linux_reveal_command_prefers_gdbus_then_dbus_send_with_xdg_open_fallback() {
        let target = Path::new("/home/alice/exports/my file,1'2.tif");

        let gdbus_plan =
            build_linux_reveal_commands(target, |tool| matches!(tool, "gdbus" | "dbus-send"))
                .unwrap();
        assert_eq!(gdbus_plan.len(), 2);
        assert_eq!(gdbus_plan[0].0, "gdbus");
        assert!(gdbus_plan[0]
            .1
            .windows(2)
            .any(|pair| pair[0] == "--timeout" && pair[1] == "5"));
        assert!(gdbus_plan[0]
            .1
            .contains(&"org.freedesktop.FileManager1.ShowItems".to_string()));
        assert!(gdbus_plan[0]
            .1
            .contains(&"['file:///home/alice/exports/my%20file%2C1%272.tif']".to_string()));
        assert_eq!(gdbus_plan[1].0, "xdg-open");
        assert_eq!(gdbus_plan[1].1, vec!["/home/alice/exports".to_string()]);

        let dbus_send_plan =
            build_linux_reveal_commands(target, |tool| tool == "dbus-send").unwrap();
        assert_eq!(dbus_send_plan.len(), 2);
        assert_eq!(dbus_send_plan[0].0, "dbus-send");
        assert!(dbus_send_plan[0].1.contains(
            &"array:string:file:///home/alice/exports/my%20file%2C1%272.tif".to_string()
        ));
        assert_eq!(dbus_send_plan[1].0, "xdg-open");

        let fallback_only = build_linux_reveal_commands(target, |_| false).unwrap();
        assert_eq!(fallback_only.len(), 1);
        assert_eq!(fallback_only[0].0, "xdg-open");
        assert_eq!(fallback_only[0].1, vec!["/home/alice/exports".to_string()]);
    }

    #[test]
    fn linux_path_arg_sanitizer_rejects_relative_and_control_chars() {
        assert_eq!(
            sanitize_linux_path_arg(Path::new("/home/alice/file.tif")).unwrap(),
            "/home/alice/file.tif"
        );
        assert!(sanitize_linux_path_arg(Path::new("-rf")).is_err());
        assert!(sanitize_linux_path_arg(Path::new("relative/path.tif")).is_err());
        assert!(sanitize_linux_path_arg(Path::new("/tmp/a\nb.tif")).is_err());
    }

    #[test]
    fn linux_appimage_env_scrub_passes_through_outside_appimage() {
        let mut env = std::collections::BTreeMap::new();
        env.insert("LD_LIBRARY_PATH".to_string(), "/opt/host/lib".to_string());
        env.insert("GTK_PATH".to_string(), "/usr/lib/gtk-3.0".to_string());
        env.insert(
            "XDG_DATA_DIRS".to_string(),
            "/usr/local/share:/usr/share".to_string(),
        );

        let plan = compute_linux_appimage_env_scrub(&env);
        assert!(plan.remove_keys.is_empty());
        assert!(plan.set_vars.is_empty());

        // Empty/whitespace APPIMAGE & APPDIR also pass through untouched.
        env.insert("APPIMAGE".to_string(), "   ".to_string());
        env.insert("APPDIR".to_string(), "".to_string());
        let plan_empty = compute_linux_appimage_env_scrub(&env);
        assert!(plan_empty.remove_keys.is_empty());
        assert!(plan_empty.set_vars.is_empty());

        let mut cmd = std::process::Command::new("xdg-open");
        scrub_linux_appimage_env_with_map(&mut cmd, &env);
        assert_eq!(cmd.get_envs().count(), 0);
    }

    #[test]
    fn linux_appimage_env_scrub_strips_appdir_segments_and_runtime_vars() {
        let mut env = std::collections::BTreeMap::new();
        env.insert(
            "APPIMAGE".to_string(),
            "/home/alice/EOStage.AppImage".to_string(),
        );
        env.insert("APPDIR".to_string(), "/tmp/.mount_EOStag123/".to_string());
        env.insert(
            "LD_LIBRARY_PATH".to_string(),
            "/tmp/.mount_EOStag123/usr/lib:/opt/custom/lib:/tmp/.mount_EOStag123_other/lib:/tmp/.mount_EOStag123"
                .to_string(),
        );
        env.insert(
            "XDG_DATA_DIRS".to_string(),
            "/tmp/.mount_EOStag123/usr/share:/usr/local/share:/usr/share".to_string(),
        );

        let plan = compute_linux_appimage_env_scrub(&env);
        for key in APPIMAGE_SCRUB_REMOVE_KEYS {
            assert!(
                plan.remove_keys.iter().any(|k| k == key),
                "missing removal for {key}"
            );
        }
        assert!(!plan.remove_keys.iter().any(|k| k == "LD_LIBRARY_PATH"));
        assert_eq!(
            plan.set_vars,
            vec![
                (
                    "LD_LIBRARY_PATH".to_string(),
                    "/opt/custom/lib:/tmp/.mount_EOStag123_other/lib".to_string()
                ),
                (
                    "XDG_DATA_DIRS".to_string(),
                    "/usr/local/share:/usr/share".to_string()
                ),
            ]
        );

        let mut cmd = std::process::Command::new("xdg-open");
        scrub_linux_appimage_env_with_map(&mut cmd, &env);
        let applied: std::collections::BTreeMap<String, Option<String>> = cmd
            .get_envs()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.map(|val| val.to_string_lossy().into_owned()),
                )
            })
            .collect();
        for key in APPIMAGE_SCRUB_REMOVE_KEYS {
            assert_eq!(applied.get(*key), Some(&None), "expected {key} removed");
        }
        assert_eq!(
            applied.get("LD_LIBRARY_PATH"),
            Some(&Some(
                "/opt/custom/lib:/tmp/.mount_EOStag123_other/lib".to_string()
            ))
        );
        assert_eq!(
            applied.get("XDG_DATA_DIRS"),
            Some(&Some("/usr/local/share:/usr/share".to_string()))
        );
    }

    #[test]
    fn linux_appimage_env_scrub_removes_ld_library_path_when_empty_after_stripping() {
        let mut env = std::collections::BTreeMap::new();
        env.insert("APPDIR".to_string(), "/tmp/.mount_EOStagXYZ".to_string());
        env.insert(
            "LD_LIBRARY_PATH".to_string(),
            "/tmp/.mount_EOStagXYZ/usr/lib:/tmp/.mount_EOStagXYZ/usr/lib/x86_64-linux-gnu"
                .to_string(),
        );
        env.insert(
            "XDG_DATA_DIRS".to_string(),
            "/tmp/.mount_EOStagXYZ/usr/share".to_string(),
        );

        let plan = compute_linux_appimage_env_scrub(&env);
        assert!(plan.remove_keys.iter().any(|k| k == "LD_LIBRARY_PATH"));
        assert!(plan.remove_keys.iter().any(|k| k == "XDG_DATA_DIRS"));
        assert!(plan.set_vars.is_empty());
    }

    #[test]
    fn linux_appimage_env_scrub_handles_appimage_without_appdir() {
        let mut env = std::collections::BTreeMap::new();
        env.insert(
            "APPIMAGE".to_string(),
            "/home/alice/EOStage.AppImage".to_string(),
        );
        env.insert("LD_LIBRARY_PATH".to_string(), "/usr/local/lib".to_string());

        let plan = compute_linux_appimage_env_scrub(&env);
        for key in APPIMAGE_SCRUB_REMOVE_KEYS {
            assert!(plan.remove_keys.iter().any(|k| k == key));
        }
        assert!(!plan.remove_keys.iter().any(|k| k == "LD_LIBRARY_PATH"));
        assert!(plan.set_vars.is_empty());
    }

    #[test]
    fn linux_appimage_env_scrub_strips_appdir_entries_from_path() {
        let mut env = std::collections::BTreeMap::new();
        env.insert(
            "APPIMAGE".to_string(),
            "/opt/eostage/EOStage.AppImage".to_string(),
        );
        env.insert("APPDIR".to_string(), "/tmp/.mount_EOStag77".to_string());
        env.insert(
            "PATH".to_string(),
            "/tmp/.mount_EOStag77/usr/bin:/usr/local/bin:/usr/bin:/tmp/.mount_EOStag77/bin"
                .to_string(),
        );

        let plan = compute_linux_appimage_env_scrub(&env);
        assert!(plan
            .set_vars
            .contains(&("PATH".to_string(), "/usr/local/bin:/usr/bin".to_string())));
    }

    #[test]
    fn workbench_export_directory_falls_back_to_authorized_root_and_rejects_escape() {
        let configured =
            std::env::temp_dir().join(format!("eostage-wb-export-root-{}", std::process::id()));
        let outside =
            std::env::temp_dir().join(format!("eostage-wb-export-outside-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&configured);
        let _ = std::fs::remove_dir_all(&outside);
        std::fs::create_dir_all(&configured).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let configured_str = configured.to_string_lossy().to_string();

        // 1. Clean install (configured_root = None) falls back to Downloads or Documents
        if let Some(fallback) = default_workbench_export_root(None) {
            let file_name = fallback.file_name().and_then(|n| n.to_str()).unwrap_or("");
            assert!(file_name == "Downloads" || file_name == "Documents");
        }

        // 2. Omitted output_dir uses canonical configured_root when present
        let expected_configured = windows_display_path(&canonical(&configured).unwrap());
        let default_dir = resolve_workbench_export_directory(None, Some(&configured_str)).unwrap();
        assert_eq!(default_dir, expected_configured);

        // 3. Subdirectory inside configured_root is allowed (even if not yet created)
        let sub = configured.join("aoi_exports");
        let sub_resolved =
            resolve_workbench_export_directory(Some(&sub.to_string_lossy()), Some(&configured_str))
                .unwrap();
        assert_eq!(sub_resolved, expected_configured.join("aoi_exports"));

        // 4. Arbitrary directory outside authorized roots is rejected
        let outside_err = resolve_workbench_export_directory(
            Some(&outside.to_string_lossy()),
            Some(&configured_str),
        );
        assert_eq!(
            outside_err.unwrap_err(),
            "V3_EXPORT_DIR_OUTSIDE_AUTHORIZED_ROOTS"
        );

        // 5. Parent traversal and CurDir segments are rejected
        let traversal = format!("{}/../escape", configured_str);
        let traversal_err =
            resolve_workbench_export_directory(Some(&traversal), Some(&configured_str));
        assert_eq!(
            traversal_err.unwrap_err(),
            "V3_EXPORT_DIR_OUTSIDE_AUTHORIZED_ROOTS"
        );
        let curdir_interior = format!("{}/./aoi_exports", configured_str);
        let curdir_interior_err =
            resolve_workbench_export_directory(Some(&curdir_interior), Some(&configured_str));
        assert_eq!(
            curdir_interior_err.unwrap_err(),
            "V3_EXPORT_DIR_OUTSIDE_AUTHORIZED_ROOTS"
        );
        let curdir_trailing = format!("{}/.", configured_str);
        let curdir_trailing_err =
            resolve_workbench_export_directory(Some(&curdir_trailing), Some(&configured_str));
        assert_eq!(
            curdir_trailing_err.unwrap_err(),
            "V3_EXPORT_DIR_OUTSIDE_AUTHORIZED_ROOTS"
        );

        // 6. Exported file inside configured_root passes reveal validation
        let sample_file = configured.join("honghe.geojson");
        std::fs::write(
            &sample_file,
            b"{\"type\":\"FeatureCollection\",\"features\":[]}",
        )
        .unwrap();
        let validated = validate_local_file_action_target(
            &sample_file.to_string_lossy(),
            false,
            Some(&configured_str),
            &[],
        );
        assert!(validated.is_ok());

        let _ = std::fs::remove_dir_all(&configured);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    fn workbench_export_directory_rejects_dangling_symlink_and_canonicalizes_symlinked_default() {
        let base = std::env::temp_dir().join(format!(
            "eostage-wb-symlink-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let real_root = base.join("real_root");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&real_root).unwrap();

        #[cfg(unix)]
        {
            let symlinked_root = base.join("symlinked_root");
            let uncreated_outside = base.join("uncreated_outside_target");
            std::os::unix::fs::symlink(&real_root, &symlinked_root).unwrap();
            let dangling = real_root.join("dangling_escape");
            std::os::unix::fs::symlink(&uncreated_outside, &dangling).unwrap();
            let real_root_str = real_root.to_string_lossy().to_string();

            // Dangling symlink pointing to an uncreated outside directory MUST be rejected
            let direct_err = resolve_workbench_export_directory(
                Some(&dangling.to_string_lossy()),
                Some(&real_root_str),
            );
            assert_eq!(
                direct_err.unwrap_err(),
                "V3_EXPORT_DIR_OUTSIDE_AUTHORIZED_ROOTS"
            );
            let nested_err = resolve_workbench_export_directory(
                Some(&dangling.join("nested").to_string_lossy()),
                Some(&real_root_str),
            );
            assert_eq!(
                nested_err.unwrap_err(),
                "V3_EXPORT_DIR_OUTSIDE_AUTHORIZED_ROOTS"
            );
            assert!(!uncreated_outside.exists());

            // Symlinked default root (requested_output_dir = None) canonicalizes cleanly
            let resolved_default =
                resolve_workbench_export_directory(None, Some(&symlinked_root.to_string_lossy()))
                    .unwrap();
            assert_eq!(
                resolved_default,
                windows_display_path(&canonical(&real_root).unwrap())
            );
        }

        // Verify Windows verbatim drive prefix normalization helper
        assert_eq!(
            strip_verbatim_drive_prefix_str(r"\\?\C:\Users\demo\Downloads\aoi_exports"),
            r"C:\Users\demo\Downloads\aoi_exports"
        );
        let display_noop = windows_display_path(&real_root);
        #[cfg(not(windows))]
        assert_eq!(display_noop, real_root);
        #[cfg(windows)]
        assert!(!display_noop.to_string_lossy().starts_with(r"\\?\"));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn workbench_export_directory_allows_uncreated_configured_root_and_clean_home_while_blocking_escapes(
    ) {
        let base = std::env::temp_dir().join(format!(
            "eostage-wb-uncreated-root-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let canonical_base = windows_display_path(&canonical(&base).unwrap());

        // (a) Nonexistent configured output root beneath an existing parent succeeds
        let uncreated_configured = base.join("new_exports").join("nested");
        let uncreated_configured_str = uncreated_configured.to_string_lossy().to_string();
        assert!(!uncreated_configured.exists());
        let resolved_default = resolve_workbench_export_directory_with_homes(
            None,
            Some(&uncreated_configured_str),
            &[],
        )
        .unwrap();
        assert_eq!(
            resolved_default,
            canonical_base.join("new_exports").join("nested")
        );

        // Subdirectory under the uncreated configured root also succeeds
        let sub_under_uncreated = uncreated_configured.join("batch_01");
        let resolved_sub = resolve_workbench_export_directory_with_homes(
            Some(&sub_under_uncreated.to_string_lossy()),
            Some(&uncreated_configured_str),
            &[],
        )
        .unwrap();
        assert_eq!(
            resolved_sub,
            canonical_base
                .join("new_exports")
                .join("nested")
                .join("batch_01")
        );

        // Parent or sibling outside the uncreated configured root is still rejected
        assert_eq!(
            resolve_workbench_export_directory_with_homes(
                Some(&base.to_string_lossy()),
                Some(&uncreated_configured_str),
                &[],
            )
            .unwrap_err(),
            "V3_EXPORT_DIR_OUTSIDE_AUTHORIZED_ROOTS"
        );
        assert_eq!(
            resolve_workbench_export_directory_with_homes(
                Some(&base.join("new_exports_other").to_string_lossy()),
                Some(&uncreated_configured_str),
                &[],
            )
            .unwrap_err(),
            "V3_EXPORT_DIR_OUTSIDE_AUTHORIZED_ROOTS"
        );
        assert_eq!(
            resolve_workbench_export_directory_with_homes(
                Some(&format!("{}/../escape", uncreated_configured_str)),
                Some(&uncreated_configured_str),
                &[],
            )
            .unwrap_err(),
            "V3_EXPORT_DIR_OUTSIDE_AUTHORIZED_ROOTS"
        );

        // Regular file ancestor MUST be rejected
        let blocking_file = base.join("not_a_dir");
        std::fs::write(&blocking_file, b"file").unwrap();
        assert_eq!(
            resolve_workbench_export_directory_with_homes(
                None,
                Some(&blocking_file.join("exports").to_string_lossy()),
                &[],
            )
            .unwrap_err(),
            "V3_EXPORT_ROOT_UNAVAILABLE"
        );

        // (b) Clean home directory with neither Downloads nor Documents existing yet
        let clean_home = base.join("clean_home");
        std::fs::create_dir_all(&clean_home).unwrap();
        let canonical_clean_home = windows_display_path(&canonical(&clean_home).unwrap());
        assert!(!clean_home.join("Downloads").exists());
        assert!(!clean_home.join("Documents").exists());

        let clean_default = resolve_workbench_export_directory_with_homes(
            None,
            None,
            std::slice::from_ref(&clean_home),
        )
        .unwrap();
        assert_eq!(clean_default, canonical_clean_home.join("Downloads"));

        // Explicit target under clean home's uncreated Documents also succeeds,
        // while arbitrary folders under clean home outside Downloads/Documents fail
        let clean_docs_sub = clean_home.join("Documents").join("aoi");
        let resolved_docs_sub = resolve_workbench_export_directory_with_homes(
            Some(&clean_docs_sub.to_string_lossy()),
            None,
            std::slice::from_ref(&clean_home),
        )
        .unwrap();
        assert_eq!(
            resolved_docs_sub,
            canonical_clean_home.join("Documents").join("aoi")
        );
        assert_eq!(
            resolve_workbench_export_directory_with_homes(
                Some(&clean_home.join("Desktop").to_string_lossy()),
                None,
                std::slice::from_ref(&clean_home),
            )
            .unwrap_err(),
            "V3_EXPORT_DIR_OUTSIDE_AUTHORIZED_ROOTS"
        );

        // (c) Dangling symlink & symlink escape protections still hold for uncreated roots
        #[cfg(unix)]
        {
            let uncreated_outside = base.join("uncreated_outside_target");
            let dangling_root = base.join("dangling_configured_root");
            std::os::unix::fs::symlink(&uncreated_outside, &dangling_root).unwrap();
            assert_eq!(
                resolve_workbench_export_directory_with_homes(
                    None,
                    Some(&dangling_root.join("nested").to_string_lossy()),
                    &[],
                )
                .unwrap_err(),
                "V3_EXPORT_ROOT_UNAVAILABLE"
            );

            // Symlink inside an authorized root pointing outside is rejected even for nested uncreated path
            let real_inside = base.join("real_inside");
            let real_outside = base.join("real_outside");
            std::fs::create_dir_all(&real_inside).unwrap();
            std::fs::create_dir_all(&real_outside).unwrap();
            let escape_link = real_inside.join("escape_link");
            std::os::unix::fs::symlink(&real_outside, &escape_link).unwrap();
            assert_eq!(
                resolve_workbench_export_directory_with_homes(
                    Some(&escape_link.join("nested").to_string_lossy()),
                    Some(&real_inside.to_string_lossy()),
                    &[],
                )
                .unwrap_err(),
                "V3_EXPORT_DIR_OUTSIDE_AUTHORIZED_ROOTS"
            );

            // Clean home where Downloads is a dangling symlink rejects Downloads and falls back to Documents
            let tainted_home = base.join("tainted_home");
            std::fs::create_dir_all(&tainted_home).unwrap();
            let canonical_tainted = windows_display_path(&canonical(&tainted_home).unwrap());
            let tainted_downloads = tainted_home.join("Downloads");
            std::os::unix::fs::symlink(&uncreated_outside, &tainted_downloads).unwrap();
            assert_eq!(
                resolve_workbench_export_directory_with_homes(
                    Some(&tainted_downloads.to_string_lossy()),
                    None,
                    std::slice::from_ref(&tainted_home),
                )
                .unwrap_err(),
                "V3_EXPORT_DIR_OUTSIDE_AUTHORIZED_ROOTS"
            );
            let fallback_docs = resolve_workbench_export_directory_with_homes(
                None,
                None,
                std::slice::from_ref(&tainted_home),
            )
            .unwrap();
            assert_eq!(fallback_docs, canonical_tainted.join("Documents"));
        }

        let _ = std::fs::remove_dir_all(&base);
    }
}
