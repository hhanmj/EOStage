//! Pure-Rust sandboxed local file tools for the Agent.
//!
//! Slice 1 of the Agent-controlled local file tools:
//! - `scan_local_directory` (read-only),
//! - `export_local_table` (csv / xlsx / json / md),
//! - `write_local_document` (md / txt),
//! - `export_spatial_vector` (geojson / kml / kmz / shp).
//!
//! Security rules enforced here for every tool:
//! - no shell, no interpreter, no arbitrary process: only `std::fs` calls;
//! - strict path sandbox: rooted absolute grammar, `.`/`..` traversal rejected,
//!   symlink escape rejected by canonicalizing existing ancestors, sensitive
//!   system/credential locations rejected;
//! - non-destructive writes only: a new file is allocated with an automatic
//!   `_1`, `_2`, ... suffix when the name is taken, so nothing is ever
//!   silently overwritten;
//! - exports land atomically: the payload is written to a hidden temp file in
//!   the same directory and renamed into place, so an interrupted export can
//!   never leave a half-written CSV/XLSX/KMZ/SHP;
//! - no delete / move / overwrite of existing user files in this slice.

use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::{
    collections::HashMap,
    fs, io,
    io::Write as _,
    path::{Path, PathBuf},
    time::SystemTime,
};
use thiserror::Error;

/// One tool error the host maps to an `ErrorClass` (the model gets a plain
/// reason plus a recovery hint; nothing is executed before the rejection).
#[derive(Debug, Error)]
pub enum LocalFileError {
    #[error("{0}: {1}")]
    Invalid(&'static str, String),
    #[error("{0}")]
    PathDenied(String),
    #[error("{0}")]
    Sensitive(String),
    #[error("{0}: {1}")]
    Empty(&'static str, String),
    #[error("io: {0}")]
    Io(#[from] io::Error),
    #[error("archive write failed: {0}")]
    Zip(#[from] zip::result::ZipError),
}

impl LocalFileError {
    /// Host-facing class: grammar/unicode problems are `InvalidParameters`,
    /// sandbox refusals are `Permission`, everything else is `Unsupported`.
    pub fn error_class(&self) -> crate::executor::ErrorClass {
        match self {
            Self::Invalid(_, _) | Self::Empty(_, _) => {
                crate::executor::ErrorClass::InvalidParameters
            }
            Self::PathDenied(_) | Self::Sensitive(_) => crate::executor::ErrorClass::Permission,
            Self::Io(_) | Self::Zip(_) => crate::executor::ErrorClass::Unsupported,
        }
    }
}

/// Hard caps so a hostile or accidental input cannot exhaust memory or disk.
pub const MAX_SCAN_ENTRIES: usize = 500;
pub const MAX_TABLE_ROWS: usize = 10_000;
pub const MAX_TABLE_COLUMNS: usize = 64;
pub const MAX_CELL_CHARS: usize = 32_768;
pub const MAX_DOCUMENT_CHARS: usize = 2_000_000;
pub const MAX_VECTOR_FEATURES: usize = 5_000;
pub const MAX_FILENAME_CHARS: usize = 128;
pub const MAX_FILENAME_BYTES: usize = 240;
pub const MAX_CANDIDATE_FILENAME_BYTES: usize = 255;
pub const MAX_SUFFIX_ATTEMPTS: u32 = 1_000;

pub const TABLE_FORMATS: &[&str] = &["csv", "xlsx", "json", "md"];
pub const DOCUMENT_FORMATS: &[&str] = &["md", "txt"];
pub const VECTOR_FORMATS: &[&str] = &["geojson", "kml", "kmz", "shp"];
const KNOWN_EXPORT_EXTENSIONS: &[&str] = &[
    "geojson", "json", "kml", "kmz", "shp", "zip", "gpkg", "csv", "xlsx", "md", "txt",
];

/// EO / remote-sensing extensions the scan recognizes.
pub const EO_EXTENSIONS: &[&str] = &[
    "zip", "safe", "tif", "tiff", "nc", "h5", "hdf", "geojson", "kml", "kmz", "shp", "gpkg", "csv",
    "xlsx",
];

// ---------------------------------------------------------------------------
// Path sandbox
// ---------------------------------------------------------------------------

/// Sensitivity scan of a cleaned path: system trees, credential stores and
/// the well-known secret file names are refused on every platform. Component
/// matching is case-insensitive so `C:\Windows` cannot be spelled `c:\WINDOws`.
fn is_sensitive_eostage_filename(seg: &str) -> bool {
    let lower = seg.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "tasks.sqlite3"
            | "store.sqlite3"
            | "vault.json"
            | "gee_credentials.json"
            | "credentials.json"
    ) || lower.ends_with(".key")
        || lower.ends_with(".sqlite3")
}

/// Returns true only when components after `Library/Application Support` point
/// strictly inside EOStage's managed workspace Zone W subtree
/// (`(EOStage|org.eostage.desktop|ScenePort|InSAR Studio|insar-studio)/v3/workspaces/<workspace_id>/(scripts|scratch)(/...)?`)
/// and do not reference any protected EOStage database, vault, credential, or key file.
fn is_managed_eostage_workspace_subpath(components: &[String], app_support_index: usize) -> bool {
    let rest = &components[app_support_index + 1..];
    if rest.len() < 5 {
        return false;
    }
    let app_dir_ok = rest[0].eq_ignore_ascii_case("eostage")
        || rest[0].eq_ignore_ascii_case("org.eostage.desktop")
        || rest[0].eq_ignore_ascii_case("sceneport")
        || rest[0].eq_ignore_ascii_case("insar studio")
        || rest[0].eq_ignore_ascii_case("insar-studio");
    let v3_ok = rest[1].eq_ignore_ascii_case("v3");
    let workspaces_ok = rest[2].eq_ignore_ascii_case("workspaces");
    let ws_id = &rest[3];
    let ws_id_ok = !ws_id.is_empty() && !ws_id.starts_with('.');
    let zone_ok =
        rest[4].eq_ignore_ascii_case("scripts") || rest[4].eq_ignore_ascii_case("scratch");
    if !(app_dir_ok && v3_ok && workspaces_ok && ws_id_ok && zone_ok) {
        return false;
    }
    !rest[4..]
        .iter()
        .any(|seg| is_sensitive_eostage_filename(seg))
}

fn sensitive_reason(path: &Path) -> Option<String> {
    sensitive_reason_with_options(path, false)
}

fn sensitive_reason_with_options(path: &Path, allow_managed_app_support: bool) -> Option<String> {
    let components: Vec<String> = path
        .components()
        .filter_map(|part| match part {
            std::path::Component::Normal(inner) => Some(inner.to_string_lossy().to_string()),
            _ => None,
        })
        .collect();
    if components.is_empty() {
        return Some("the filesystem root".to_owned());
    }
    #[cfg(windows)]
    let windows_roots: &[&str] = &[
        "windows",
        "program files",
        "program files (x86)",
        "programdata",
    ];
    #[cfg(not(windows))]
    let windows_roots: &[&str] = &[];
    for root in windows_roots {
        if components
            .first()
            .is_some_and(|first| first.eq_ignore_ascii_case(root))
        {
            return Some(format!("{root} is a protected system location"));
        }
    }
    #[cfg(not(windows))]
    for root in ["system", "etc", "usr", "bin", "sbin", "dev", "proc", "sys"] {
        if components
            .first()
            .is_some_and(|first| first.eq_ignore_ascii_case(root))
        {
            return Some(format!("{root} is a protected system location"));
        }
    }
    for part in &components {
        let lower = part.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            ".ssh" | ".aws" | ".gnupg" | ".kube" | ".docker"
        ) || lower == ".env"
            || lower.ends_with(".env")
            || lower.contains("id_rsa")
            || lower.contains("id_ed25519")
        {
            return Some(format!("{part} is a credential location"));
        }
    }
    // macOS sensitive roots
    // macOS aliases /private/var -> /var and the user's Library both need
    // component-aware checks; raw substring checks miss nested credential roots.
    if components
        .iter()
        .any(|part| part.eq_ignore_ascii_case("private"))
        && components.windows(2).any(|pair| {
            pair[0].eq_ignore_ascii_case("private") && pair[1].eq_ignore_ascii_case("etc")
        })
    {
        return Some("private/etc is a protected system location".to_owned());
    }
    for (index, part) in components.iter().enumerate() {
        if part.eq_ignore_ascii_case("library") {
            for sensitive in ["keychains", "application support"] {
                if components
                    .get(index + 1)
                    .is_some_and(|next| next.to_ascii_lowercase().eq_ignore_ascii_case(sensitive))
                {
                    if allow_managed_app_support
                        && sensitive == "application support"
                        && is_managed_eostage_workspace_subpath(&components, index + 1)
                    {
                        continue;
                    }
                    return Some(format!(
                        "~/Library/{} is a protected credential location",
                        sensitive
                    ));
                }
            }
        }
    }
    None
}

/// One invalid/tool error with a concise recovery hint for the model.
fn denied(what: &'static str, why: &str, hint: &str) -> LocalFileError {
    LocalFileError::Invalid(what, format!("{why}; {hint}"))
}

/// The strict path sandbox entry point shared by every local file tool.
///
/// `requested` is the host-resolved candidate directory (already trimmed by
/// the caller). It must:
/// - be an absolute rooted path of the host platform (`/...` on Unix,
///   `C:\...` on Windows) with no `.`/`..` segments, no control characters,
///   no backslashes on Unix and at most 1024 bytes;
/// - not be, or live under, a sensitive system/credential location;
/// - survive canonicalization of its existing ancestors without escaping:
///   each existing prefix is canonicalized (resolving symlinks) and the
///   result must still be the requested path, which blocks `..` traversal and
///   symlink escapes in one rule.
///
/// `create_if_missing` only applies to write tools, which may create the
/// validated directory; reads require it to exist.
pub fn resolve_scoped_directory(
    requested: &str,
    _create_if_missing: bool,
) -> Result<PathBuf, LocalFileError> {
    let trimmed = requested.trim();
    if trimmed.is_empty() {
        return Err(denied(
            "directory",
            "must not be empty",
            "pass the absolute directory you want to inspect, for example the folder that holds the downloaded scenes",
        ));
    }
    if trimmed.len() > 1024 {
        return Err(denied(
            "directory",
            "must be at most 1024 bytes",
            "shorten the directory path",
        ));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(denied(
            "directory",
            "must not contain control characters",
            "remove control characters from the directory path",
        ));
    }
    #[cfg(windows)]
    let rooted = {
        let bytes = trimmed.as_bytes();
        bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && matches!(bytes[2], b'\\' | b'/')
            && !trimmed.starts_with("\\\\")
    };
    #[cfg(not(windows))]
    let rooted = trimmed.starts_with('/') && !trimmed.starts_with("//");
    if !rooted {
        return Err(denied(
            "directory",
            "must be an absolute directory of this computer",
            "use an absolute path such as /Users/you/Downloads/scenes or C:\\Users\\you\\Downloads\\scenes; relative paths and file:// links are not accepted",
        ));
    }
    #[cfg(not(windows))]
    if trimmed.contains('\\') {
        return Err(denied(
            "directory",
            "backslashes are not valid on this platform",
            "use forward slashes on macOS/Linux or a drive-letter path on Windows",
        ));
    }
    let cleaned = PathBuf::from(trimmed);
    if trimmed
        .split(['/', '\\'])
        .any(|segment| segment == "." || segment == "..")
        || cleaned.components().any(|part| {
            matches!(
                part,
                std::path::Component::CurDir | std::path::Component::ParentDir
            )
        })
    {
        return Err(denied(
            "directory",
            "must not contain . or .. segments",
            "give the final directory path; the tool never walks above the directory you name",
        ));
    }
    if let Some(reason) = sensitive_reason(&cleaned) {
        return Err(LocalFileError::Sensitive(format!(
            "{reason}; exports and scans never touch system or credential locations"
        )));
    }
    // Canonicalize the longest existing ancestor, then re-attach the tail.
    // When the whole path exists (the common case) the canonical form is used
    // directly, so every symlink and `..` is resolved before the sensitivity
    // scan; a missing tail keeps its literal spelling, which the grammar
    // check above already guaranteed carries no traversal segment.
    let mut existing: Option<PathBuf> = None;
    for prefix in cleaned.ancestors() {
        if prefix.exists() {
            existing = Some(prefix.to_path_buf());
            break;
        }
        if fs::symlink_metadata(prefix).is_ok() {
            return Err(LocalFileError::PathDenied(format!(
                "{} contains a dangling symlink at {}",
                trimmed,
                prefix.to_string_lossy()
            )));
        }
    }
    let raw_final_path = if cleaned.exists() {
        fs::canonicalize(&cleaned)?
    } else if let Some(prefix) = existing {
        let canonical = fs::canonicalize(&prefix)?;
        let tail = cleaned
            .strip_prefix(&prefix)
            .map_err(|_| LocalFileError::PathDenied(trimmed.to_owned()))?;
        let mut joined = canonical;
        for part in tail.components() {
            joined.push(part.as_os_str());
        }
        joined
    } else {
        cleaned.clone()
    };
    let final_path = normalize_canonical_scoped_path(&raw_final_path)?;
    if final_path != cleaned {
        // A symlink shifted the path: only root-level links (macOS /var ->
        // /private/var) are system equivalence; any other link escapes the
        // directory the user named and is refused.
        let mut escaped = false;
        for ancestor in cleaned.ancestors() {
            let is_link = fs::symlink_metadata(ancestor)
                .map(|meta| meta.file_type().is_symlink())
                .unwrap_or(false);
            if is_link {
                let root_level =
                    ancestor.parent().is_none() || ancestor.parent() == Some(Path::new("/"));
                if !root_level {
                    escaped = true;
                }
                break;
            }
        }
        if escaped {
            return Err(LocalFileError::PathDenied(format!(
                "{} resolves through a symlink to {}",
                trimmed,
                final_path.to_string_lossy()
            )));
        }
    }
    if let Some(reason) = sensitive_reason(&final_path) {
        return Err(LocalFileError::Sensitive(format!(
            "{reason}; exports and scans never touch system or credential locations"
        )));
    }
    if final_path.as_os_str().is_empty() {
        return Err(denied(
            "directory",
            "the directory resolves to the filesystem root",
            "choose a real folder inside your home or a data drive",
        ));
    }
    Ok(final_path)
}

/// Sanitize a user/agent-chosen file stem and bind it to the tool's format.
/// The result always carries the format's extension; an existing extension
/// of another format is refused rather than silently rewritten.
pub fn sanitize_export_filename(
    raw: &str,
    format: &str,
    allowed: &[&str],
) -> Result<String, LocalFileError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(denied(
            "filename",
            "must not be empty",
            "give a file name such as scenes_summary; the extension is added automatically",
        ));
    }
    if trimmed.chars().count() > MAX_FILENAME_CHARS || trimmed.len() > MAX_FILENAME_BYTES {
        return Err(denied(
            "filename",
            "must be at most 128 characters and 240 UTF-8 bytes",
            "shorten the file name",
        ));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(denied(
            "filename",
            "must not contain control characters",
            "remove control characters from the file name",
        ));
    }
    if trimmed.contains('/') || trimmed.contains('\\') || trimmed == "." || trimmed == ".." {
        return Err(denied(
            "filename",
            "must be a bare file name, not a path",
            "give only the file name; the export directory comes from output_dir or the default export folder",
        ));
    }
    if trimmed.starts_with('.') {
        return Err(denied(
            "filename",
            "must not start with a dot",
            "dot-prefixed names are reserved for hidden or system files; pick a plain name",
        ));
    }
    let stem = match trimmed.rfind('.') {
        Some(idx) if idx > 0 => {
            let ext = trimmed[idx + 1..].to_ascii_lowercase();
            let is_known_format_ext = ext.eq_ignore_ascii_case(format)
                || allowed
                    .iter()
                    .any(|candidate| candidate.eq_ignore_ascii_case(&ext))
                || KNOWN_EXPORT_EXTENSIONS.contains(&ext.as_str());
            if is_known_format_ext {
                trimmed[..idx].to_owned()
            } else {
                trimmed.to_owned()
            }
        }
        _ => trimmed.to_owned(),
    };
    let stem = stem
        .trim()
        .trim_matches(|ch| ch == '-' || ch == '.')
        .trim()
        .to_owned();
    if stem.is_empty() {
        return Err(denied(
            "filename",
            "must not be only dots or dashes",
            "give a readable file name such as report",
        ));
    }
    let mut name = stem;
    name.push('.');
    name.push_str(format);
    if !allowed.iter().any(|ext| name.ends_with(&format!(".{ext}"))) {
        return Err(denied(
            "filename",
            "extension does not match the format",
            "omit the extension or keep the one the format implies",
        ));
    }
    Ok(name)
}

fn split_name(filename: &str) -> (String, String) {
    match filename.rfind('.') {
        Some(idx) if idx > 0 => (filename[..idx].to_owned(), filename[idx + 1..].to_owned()),
        _ => (filename.to_owned(), String::new()),
    }
}

static TEMP_SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn write_temp_file(dir: &Path, target: &Path, payload: &[u8]) -> Result<PathBuf, LocalFileError> {
    use std::io::Write as _;
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let sequence = TEMP_SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let base_name = target
        .file_name()
        .and_then(|part| part.to_str())
        .unwrap_or("export");
    let mut prefix_end = base_name.len().min(120);
    while prefix_end > 0 && !base_name.is_char_boundary(prefix_end) {
        prefix_end -= 1;
    }
    let safe_prefix = if prefix_end > 0 {
        &base_name[..prefix_end]
    } else {
        "export"
    };
    let temp_name = format!(
        ".{safe_prefix}.tmp-{}-{nonce}-{sequence}",
        std::process::id()
    );
    let temp = dir.join(temp_name);
    let mut file = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&temp)?;
    let result = (|| -> Result<(), LocalFileError> {
        file.write_all(payload)?;
        file.flush()?;
        Ok(())
    })();
    drop(file);
    if let Err(error) = result {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    Ok(temp)
}

/// Claim a candidate without replacing an existing path. Hard-link publication
/// is atomic and keeps the fully written temp inode visible under its final
/// name. The fallback is only for filesystems without hard-link support; the
/// temp is in the same directory, so normal macOS/Linux/Windows NTFS exports
/// never take that path.
fn claim_temp_file(temp: &Path, candidate: &Path) -> Result<(), LocalFileError> {
    match fs::hard_link(temp, candidate) {
        Ok(()) => {
            fs::remove_file(temp)?;
            return Ok(());
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => return Err(error.into()),
        Err(_) => {}
    }

    use std::io::Write as _;
    let mut source = fs::File::open(temp)?;
    let mut created = match fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(candidate)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => return Err(error.into()),
        Err(error) => return Err(error.into()),
    };
    let result = (|| -> Result<(), LocalFileError> {
        std::io::copy(&mut source, &mut created)?;
        created.flush()?;
        Ok(())
    })();
    drop(created);
    if let Err(error) = result {
        let _ = fs::remove_file(candidate);
        return Err(error);
    }
    fs::remove_file(temp)?;
    Ok(())
}

/// Publish bytes at exactly `target`, refusing to overwrite any existing path.
pub fn write_atomic(dir: &Path, target: &Path, payload: Vec<u8>) -> Result<(), LocalFileError> {
    let temp = write_temp_file(dir, target, &payload)?;
    let result = claim_temp_file(&temp, target);
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

/// Dual-zone workspace filesystem policy.
///
/// Enforces physical read/write boundaries independent of permission mode:
/// - Zone F (`Forbidden`): system directories, credential files/dirs, `.git/`,
///   and `.eostage/lineage.jsonl` (permanently blocked for read/write/delete).
/// - Zone W (`WritableScripts` / `WritableScratch`): workspace `scripts/` and
///   `scratch/` (in-place atomic overwrite allowed).
/// - Zone R (`ReadOnlyMount`): mounted read-only datasets and unmounted
///   external directories (never writable or deletable).
#[derive(Debug, Clone)]
pub struct WorkspacePathPolicy {
    pub workspace_root: PathBuf,
    pub scripts_dir: PathBuf,
    pub scratch_dir: PathBuf,
    pub read_only_mounts: Vec<PathBuf>,
    pub lineage_log: PathBuf,
}

impl WorkspacePathPolicy {
    pub fn from_workspace_root(workspace_root: PathBuf, read_only_mounts: Vec<PathBuf>) -> Self {
        let scripts_dir = workspace_root.join("scripts");
        let scratch_dir = workspace_root.join("scratch");
        let lineage_log = workspace_root.join(".eostage").join("lineage.jsonl");
        Self {
            workspace_root,
            scripts_dir,
            scratch_dir,
            read_only_mounts,
            lineage_log,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceZone {
    ReadOnlyMount,
    WritableScripts,
    WritableScratch,
    Forbidden,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteInPlaceOutcome {
    pub path: PathBuf,
    pub overwritten: bool,
    pub bytes_written: usize,
}

fn canonicalize_existing_prefix(path: &Path) -> Result<PathBuf, LocalFileError> {
    canonicalize_existing_prefix_depth(path, 0)
}

/// Lexically collapses `.` and `..` components without touching the filesystem.
fn normalize_lexical_path(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut prefix: Option<std::ffi::OsString> = None;
    let mut has_root = false;
    let mut parts: Vec<Component<'_>> = Vec::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => {
                prefix = Some(p.as_os_str().to_os_string());
            }
            Component::RootDir => {
                has_root = true;
            }
            Component::CurDir => {}
            Component::ParentDir => match parts.last() {
                Some(Component::Normal(_)) => {
                    parts.pop();
                }
                _ if has_root => {}
                _ => parts.push(Component::ParentDir),
            },
            Component::Normal(_) => parts.push(comp),
        }
    }
    let mut out = PathBuf::new();
    if let Some(pref) = prefix {
        out.push(pref);
    }
    if has_root {
        out.push(std::path::MAIN_SEPARATOR_STR);
    }
    for part in parts {
        out.push(part.as_os_str());
    }
    out
}

fn canonicalize_existing_prefix_depth(path: &Path, depth: u8) -> Result<PathBuf, LocalFileError> {
    if depth > 16 {
        return Err(LocalFileError::PathDenied(format!(
            "symlink depth exceeded while resolving {}",
            path.display()
        )));
    }
    if path.exists() {
        return Ok(fs::canonicalize(path)?);
    }
    // Handle dangling symlinks (where `exists()` is false because the target
    // does not exist yet) so a symlink inside Zone W cannot escape to Zone R/F.
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            let link_target = fs::read_link(path)?;
            let raw_joined = if link_target.is_absolute() {
                link_target
            } else {
                path.parent().unwrap_or(Path::new("/")).join(link_target)
            };
            let joined = normalize_lexical_path(&raw_joined);
            return canonicalize_existing_prefix_depth(&joined, depth + 1);
        }
    }
    for ancestor in path.ancestors() {
        if ancestor == path {
            continue;
        }
        if ancestor.exists() {
            let canon = fs::canonicalize(ancestor)?;
            let tail = path
                .strip_prefix(ancestor)
                .map_err(|_| LocalFileError::PathDenied(path.to_string_lossy().into_owned()))?;
            let mut out = canon;
            for part in tail.components() {
                out.push(part.as_os_str());
            }
            return Ok(normalize_lexical_path(&out));
        }
        if let Ok(meta) = fs::symlink_metadata(ancestor) {
            if meta.file_type().is_symlink() {
                let tail = path
                    .strip_prefix(ancestor)
                    .map_err(|_| LocalFileError::PathDenied(path.to_string_lossy().into_owned()))?;
                let resolved_ancestor = canonicalize_existing_prefix_depth(ancestor, depth + 1)?;
                let mut out = resolved_ancestor;
                for part in tail.components() {
                    out.push(part.as_os_str());
                }
                return Ok(normalize_lexical_path(&out));
            }
        }
    }
    Ok(normalize_lexical_path(path))
}

fn workspace_forbidden_reason(
    path: &Path,
    lineage_canon: &Path,
    allow_managed_app_support: bool,
) -> Option<String> {
    if path == lineage_canon {
        return Some("lineage audit log is immutable and forbidden".to_owned());
    }
    if let Some(reason) = sensitive_reason_with_options(path, allow_managed_app_support) {
        return Some(reason);
    }
    let components: Vec<String> = path
        .components()
        .filter_map(|part| match part {
            std::path::Component::Normal(inner) => {
                Some(inner.to_string_lossy().to_ascii_lowercase())
            }
            _ => None,
        })
        .collect();
    for part in &components {
        if matches!(part.as_str(), ".git" | ".netrc" | ".earthengine") {
            return Some(format!("{part} is permanently forbidden"));
        }
    }
    for pair in components.windows(2) {
        if pair[0] == ".config" && pair[1] == "gcloud" {
            return Some(".config/gcloud is a protected credential location".to_owned());
        }
        if pair[0] == ".eostage" && pair[1] == "lineage.jsonl" {
            return Some(".eostage/lineage.jsonl is immutable and forbidden".to_owned());
        }
    }
    None
}

fn has_non_root_symlink(path: &Path) -> bool {
    for ancestor in path.ancestors() {
        let is_link = fs::symlink_metadata(ancestor)
            .map(|meta| meta.file_type().is_symlink())
            .unwrap_or(false);
        if is_link {
            let root_level =
                ancestor.parent().is_none() || ancestor.parent() == Some(Path::new("/"));
            if !root_level {
                return true;
            }
            return false;
        }
    }
    false
}

fn normalize_canonical_scoped_path(path: &Path) -> Result<PathBuf, LocalFileError> {
    let raw = path.to_string_lossy();
    if is_unc_or_device_path(&raw) || has_disallowed_windows_prefix(path) {
        return Err(LocalFileError::PathDenied(format!(
            "UNC and device paths are not permitted: {raw}"
        )));
    }
    Ok(PathBuf::from(strip_verbatim_drive_prefix(&raw)))
}

fn strip_verbatim_drive_prefix(raw: &str) -> String {
    let norm_prefix = raw.as_bytes();
    if norm_prefix.len() >= 7
        && matches!(norm_prefix[0], b'\\' | b'/')
        && matches!(norm_prefix[1], b'\\' | b'/')
        && norm_prefix[2] == b'?'
        && matches!(norm_prefix[3], b'\\' | b'/')
        && norm_prefix[4].is_ascii_alphabetic()
        && norm_prefix[5] == b':'
        && matches!(norm_prefix[6], b'\\' | b'/')
    {
        return raw[4..].to_owned();
    }
    raw.to_owned()
}

fn is_unc_or_device_path(raw: &str) -> bool {
    let norm = raw.replace('/', "\\");
    let lower = norm.to_ascii_lowercase();
    if lower.starts_with(r"\\?\unc\") || lower.starts_with(r"\\.\") || lower.starts_with(r"\??\") {
        return true;
    }
    if let Some(rest) = norm.strip_prefix(r"\\?\") {
        let bytes = rest.as_bytes();
        let is_drive = bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && bytes[2] == b'\\';
        if !is_drive {
            return true;
        }
        return false;
    }
    norm.starts_with(r"\\")
}

#[cfg(windows)]
fn has_disallowed_windows_prefix(path: &Path) -> bool {
    use std::path::Prefix;
    for comp in path.components() {
        if let std::path::Component::Prefix(prefix_comp) = comp {
            match prefix_comp.kind() {
                Prefix::Disk(_) | Prefix::VerbatimDisk(_) => return false,
                Prefix::UNC(_, _)
                | Prefix::VerbatimUNC(_, _)
                | Prefix::DeviceNS(_)
                | Prefix::Verbatim(_) => return true,
            }
        }
    }
    false
}

#[cfg(not(windows))]
fn has_disallowed_windows_prefix(_path: &Path) -> bool {
    false
}

fn normalized_path_segments(path: &Path) -> Vec<String> {
    let raw = strip_verbatim_drive_prefix(&path.to_string_lossy());
    let mut segs: Vec<String> = Vec::new();
    for seg in raw.split(['/', '\\']) {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            let can_pop = match segs.as_slice() {
                [] => false,
                [only] if is_windows_drive_segment(only) => false,
                _ => true,
            };
            if can_pop {
                segs.pop();
            }
            continue;
        }
        segs.push(seg.to_owned());
    }
    segs
}

fn is_windows_drive_segment(seg: &str) -> bool {
    let bytes = seg.as_bytes();
    bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn path_starts_with_normalized(candidate: &Path, prefix: &Path) -> bool {
    let cand_segs = normalized_path_segments(candidate);
    let pref_segs = normalized_path_segments(prefix);
    if pref_segs.len() > cand_segs.len() {
        return false;
    }
    let both_windows_drives = cand_segs
        .first()
        .is_some_and(|seg| is_windows_drive_segment(seg))
        && pref_segs
            .first()
            .is_some_and(|seg| is_windows_drive_segment(seg));
    let case_insensitive = cfg!(any(windows, target_os = "macos")) || both_windows_drives;
    cand_segs.iter().zip(pref_segs.iter()).all(|(c, p)| {
        if case_insensitive {
            c.eq_ignore_ascii_case(p)
        } else {
            c == p
        }
    })
}

/// Classifies `path` into `ReadOnlyMount`, `WritableScripts`, `WritableScratch`,
/// or `Forbidden`, protecting against traversal, UNC/device paths, symlink
/// escapes, and case-variation mismatches.
pub fn classify_workspace_path(
    path: &Path,
    policy: &WorkspacePathPolicy,
) -> Result<WorkspaceZone, LocalFileError> {
    let raw = path.to_string_lossy();
    if raw.trim().is_empty() || raw.chars().any(char::is_control) {
        return Err(denied(
            "path",
            "must not be empty or contain control characters",
            "provide a valid absolute path",
        ));
    }
    if is_unc_or_device_path(&raw) || has_disallowed_windows_prefix(path) {
        return Err(LocalFileError::PathDenied(format!(
            "UNC and device paths are not permitted: {raw}"
        )));
    }
    #[cfg(not(windows))]
    if raw.contains('\\') || raw.starts_with("//") {
        return Err(denied(
            "path",
            "contains invalid separator or leading double slash",
            "use standard forward-slash Unix paths",
        ));
    }
    if !path.is_absolute() {
        return Err(denied(
            "path",
            "must be absolute",
            "provide an absolute filesystem path",
        ));
    }
    if path.components().any(|part| {
        matches!(
            part,
            std::path::Component::CurDir | std::path::Component::ParentDir
        )
    }) {
        return Err(denied(
            "path",
            "must not contain . or .. segments",
            "normalize the path before accessing the workspace",
        ));
    }

    let lineage_canon = canonicalize_existing_prefix(&policy.lineage_log)
        .unwrap_or_else(|_| policy.lineage_log.clone());
    let scripts_canon = canonicalize_existing_prefix(&policy.scripts_dir)
        .unwrap_or_else(|_| policy.scripts_dir.clone());
    let scratch_canon = canonicalize_existing_prefix(&policy.scratch_dir)
        .unwrap_or_else(|_| policy.scratch_dir.clone());

    let lexical_in_scripts = path_starts_with_normalized(path, &policy.scripts_dir);
    let lexical_in_scratch = path_starts_with_normalized(path, &policy.scratch_dir);
    if workspace_forbidden_reason(
        path,
        &lineage_canon,
        lexical_in_scripts || lexical_in_scratch,
    )
    .is_some()
    {
        return Ok(WorkspaceZone::Forbidden);
    }

    let resolved = canonicalize_existing_prefix(path)?;
    if is_unc_or_device_path(&resolved.to_string_lossy()) {
        return Err(LocalFileError::PathDenied(format!(
            "path resolves to a UNC or device location: {}",
            resolved.display()
        )));
    }
    let resolved_in_scripts = path_starts_with_normalized(&resolved, &scripts_canon);
    let resolved_in_scratch = path_starts_with_normalized(&resolved, &scratch_canon);
    if workspace_forbidden_reason(
        &resolved,
        &lineage_canon,
        resolved_in_scripts || resolved_in_scratch,
    )
    .is_some()
    {
        return Ok(WorkspaceZone::Forbidden);
    }

    // Check symlink escape: a path lexically inside Zone W that resolves
    // through a non-root symlink to anywhere outside the same zone is denied.
    if has_non_root_symlink(path)
        && ((lexical_in_scripts && !resolved_in_scripts)
            || (lexical_in_scratch && !resolved_in_scratch))
    {
        return Err(LocalFileError::PathDenied(format!(
            "{} escapes its writable workspace zone via symlink to {}",
            path.display(),
            resolved.display()
        )));
    }

    if resolved_in_scratch {
        return Ok(WorkspaceZone::WritableScratch);
    }
    if resolved_in_scripts {
        return Ok(WorkspaceZone::WritableScripts);
    }
    for mount in &policy.read_only_mounts {
        let mount_canon = canonicalize_existing_prefix(mount).unwrap_or_else(|_| mount.clone());
        if path_starts_with_normalized(&resolved, &mount_canon) {
            return Ok(WorkspaceZone::ReadOnlyMount);
        }
    }
    // Fail closed: paths outside Zone W and registered read-only mounts are forbidden.
    Ok(WorkspaceZone::Forbidden)
}

/// Atomically writes or overwrites `target` in place within Zone W (`scripts/`
/// or `scratch/` only). Refuses Zone R and Zone F unconditionally regardless
/// of caller permission mode.
pub fn write_atomic_in_place(
    target: &Path,
    bytes: &[u8],
    policy: &WorkspacePathPolicy,
) -> Result<WriteInPlaceOutcome, LocalFileError> {
    let zone = classify_workspace_path(target, policy)?;
    match zone {
        WorkspaceZone::WritableScripts | WorkspaceZone::WritableScratch => {}
        WorkspaceZone::ReadOnlyMount => {
            return Err(LocalFileError::PathDenied(format!(
                "refusing write to read-only zone: {}",
                target.display()
            )));
        }
        WorkspaceZone::Forbidden => {
            return Err(LocalFileError::Sensitive(format!(
                "refusing write to forbidden location: {}",
                target.display()
            )));
        }
    }

    if let Ok(meta) = fs::symlink_metadata(target) {
        if meta.file_type().is_symlink() {
            return Err(LocalFileError::PathDenied(format!(
                "refusing in-place overwrite of symlink: {}",
                target.display()
            )));
        }
        if meta.is_dir() {
            return Err(LocalFileError::Invalid(
                "path",
                "target path is a directory, not a file".into(),
            ));
        }
    }

    let parent = target.parent().ok_or_else(|| {
        LocalFileError::Invalid("path", "target path must have a parent directory".into())
    })?;
    fs::create_dir_all(parent)?;
    // Re-verify after parent creation in case of concurrent symlink swaps.
    let verified_zone = classify_workspace_path(target, policy)?;
    if !matches!(
        verified_zone,
        WorkspaceZone::WritableScripts | WorkspaceZone::WritableScratch
    ) {
        return Err(LocalFileError::PathDenied(format!(
            "target left writable zone before write: {}",
            target.display()
        )));
    }

    let overwritten = target.exists();
    let temp = write_temp_file(parent, target, bytes)?;
    // Ensure durable flush on the same temp file before atomic replace.
    if let Ok(file) = fs::OpenOptions::new().write(true).open(&temp) {
        if let Err(err) = file.sync_all() {
            let _ = fs::remove_file(&temp);
            return Err(err.into());
        }
    }
    if let Err(err) = fs::rename(&temp, target) {
        let _ = fs::remove_file(&temp);
        return Err(err.into());
    }
    Ok(WriteInPlaceOutcome {
        path: target.to_path_buf(),
        overwritten,
        bytes_written: bytes.len(),
    })
}

/// Write and atomically claim `dir/filename`, bumping `_1`, `_2`, ... when a
/// concurrent exporter already owns the candidate. Allocation and publication
/// are one operation, so two writers can never select the same final name.
pub fn write_atomic_unique(
    dir: &Path,
    filename: &str,
    payload: Vec<u8>,
) -> Result<(PathBuf, bool), LocalFileError> {
    let requested = dir.join(filename);
    let temp = write_temp_file(dir, &requested, &payload)?;
    let (stem, ext) = split_name(filename);
    for index in 0..=MAX_SUFFIX_ATTEMPTS {
        let candidate_name = if index == 0 {
            filename.to_owned()
        } else {
            format!("{stem}_{index}.{ext}")
        };
        if candidate_name.chars().count() > MAX_FILENAME_CHARS + 16
            || candidate_name.len() > MAX_CANDIDATE_FILENAME_BYTES
        {
            break;
        }
        let candidate = dir.join(candidate_name);
        match claim_temp_file(&temp, &candidate) {
            Ok(()) => return Ok((candidate, index > 0)),
            Err(error) => {
                let already_exists = matches!(&error, LocalFileError::Io(error) if error.kind() == io::ErrorKind::AlreadyExists);
                if !already_exists {
                    let _ = fs::remove_file(&temp);
                    return Err(error);
                }
            }
        }
    }
    let _ = fs::remove_file(&temp);
    Err(LocalFileError::Invalid(
        "filename",
        "too many files with the same name already exist; pick a different file name".into(),
    ))
}

fn rfc3339_from_unix(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let secs_of_day = secs % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        secs_of_day / 3600,
        (secs_of_day % 3600) / 60,
        secs_of_day % 60
    )
}

/// Howard Hinnant's civil-from-days algorithm (public domain).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

// ---------------------------------------------------------------------------
// Tool 1: scan_local_directory
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScanDirectoryInput {
    pub directory: String,
    #[serde(default = "default_recursive")]
    pub recursive: bool,
    #[serde(default = "default_max_entries")]
    pub max_entries: Option<u32>,
    #[serde(default)]
    pub extensions: Option<Vec<String>>,
}

fn default_recursive() -> bool {
    false
}
fn default_max_entries() -> Option<u32> {
    Some(200)
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct ScanEntry {
    pub filename: String,
    pub relative_path: String,
    pub size_bytes: u64,
    pub modified_unix: Option<u64>,
    pub modified_iso: Option<String>,
    pub is_eo: bool,
    pub category: String,
    pub filename_metadata: Value,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct ScanSummary {
    pub directory: String,
    pub total_files: usize,
    pub total_size_bytes: u64,
    pub eo_file_count: usize,
    pub zero_byte_files: Vec<String>,
    pub duplicate_basenames: Vec<String>,
    pub duplicate_acquisition_dates: Vec<String>,
    pub entries: Vec<ScanEntry>,
    pub truncated: bool,
}

/// Category of one file by its extension (empty when unknown).
pub fn category_of(filename: &str) -> &'static str {
    let lower = filename.to_ascii_lowercase();
    let ext = lower.rsplit_once('.').map(|(_, tail)| tail).unwrap_or("");
    match ext {
        "zip" | "kmz" => "archive",
        "safe" => "sentinel1_safe",
        "tif" | "tiff" => "raster",
        "nc" => "netcdf",
        "h5" | "hdf" => "hdf5",
        "geojson" | "kml" | "shp" | "gpkg" => "geospatial",
        "csv" => "table",
        "xlsx" => "spreadsheet",
        _ => "",
    }
}

/// Parse the EO metadata a filename carries: Sentinel-1 (`S1A/S1B/S1C/S1D`,
/// product `SLC`/`GRD`), Landsat (`LC08/LC09/LE07/LT05`) and Sentinel-2
/// (`S2A/S2B/S2C`) platforms plus an acquisition date in `YYYY-MM-DD` or
/// `YYYYMMDD` form. Returns `None` for unrelated names.
pub fn parse_eo_filename_metadata(filename: &str) -> Option<Value> {
    let stem = match filename.rsplit_once('.') {
        Some((head, _)) => head,
        None => filename,
    };
    let upper = stem.to_ascii_uppercase().replace('_', "");
    let mut metadata = Map::new();
    let platform = [
        "S1A", "S1B", "S1C", "S1D", "S2A", "S2B", "S2C", "S2D", "LC08", "LC09", "LE07", "LT05",
        "LC05", "LE05",
    ]
    .iter()
    .find(|marker| upper.contains(**marker));
    if let Some(marker) = platform {
        metadata.insert("platform".into(), json!(marker));
    }
    if upper.contains("S1") {
        for product in ["SLC", "GRD"] {
            if upper.contains(product) {
                metadata.insert("product_type".into(), json!(product));
                break;
            }
        }
    }
    let date = find_acquisition_date(stem)?;
    metadata.insert("acquisition_date".into(), json!(date));
    metadata.insert("recognized".into(), json!(true));
    Some(Value::Object(metadata))
}

/// `YYYY-MM-DD` or `YYYYMMDD` acquisition date embedded in a filename.
/// Scans every 8-digit window so platform digits such as `LC08` do not
/// shift the year/month/day window.
fn find_acquisition_date(stem: &str) -> Option<String> {
    let bytes = stem.as_bytes();
    if bytes.len() >= 10 {
        for start in 0..=bytes.len() - 10 {
            if bytes[start + 4] != b'-' || bytes[start + 7] != b'-' {
                continue;
            }
            let numeric = [0, 1, 2, 3, 5, 6, 8, 9]
                .into_iter()
                .all(|offset| bytes[start + offset].is_ascii_digit());
            if !numeric {
                continue;
            }
            let year = std::str::from_utf8(&bytes[start..start + 4])
                .ok()?
                .parse::<u32>()
                .ok()?;
            let month = std::str::from_utf8(&bytes[start + 5..start + 7])
                .ok()?
                .parse::<u32>()
                .ok()?;
            let day = std::str::from_utf8(&bytes[start + 8..start + 10])
                .ok()?
                .parse::<u32>()
                .ok()?;
            if (1..=12).contains(&month) && (1..=31).contains(&day) && (1990..=2100).contains(&year)
            {
                return Some(format!("{year:04}-{month:02}-{day:02}"));
            }
        }
    }
    for field in stem.split(['-', '.', '_', ' ']) {
        let digits: String = field.chars().filter(|ch| ch.is_ascii_digit()).collect();
        for start in 0..digits.len().saturating_sub(7) {
            let window = &digits[start..start + 8];
            let (Ok(year), Ok(month), Ok(day)) = (
                window[..4].parse::<u32>(),
                window[4..6].parse::<u32>(),
                window[6..8].parse::<u32>(),
            ) else {
                continue;
            };
            if (1..=12).contains(&month) && (1..=31).contains(&day) && (1990..=2100).contains(&year)
            {
                return Some(format!("{year:04}-{month:02}-{day:02}"));
            }
        }
    }
    None
}

/// Bundle size for multi-file formats: the shapefile companions and the
/// `.SAFE` folder tree are summed so audit totals stay honest.
fn bundle_size(primary: &Path) -> u64 {
    let ext = primary
        .extension()
        .map(|part| part.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if ext == "shp" {
        let mut total = primary.metadata().map(|m| m.len()).unwrap_or(0);
        for companion in [".shx", ".dbf", ".prj", ".cpg"] {
            total += primary
                .with_extension(companion.trim_start_matches('.'))
                .metadata()
                .map(|m| m.len())
                .unwrap_or(0);
        }
        return total;
    }
    if ext == "safe" && primary.is_dir() {
        let mut total = 0u64;
        let mut stack = vec![primary.to_path_buf()];
        while let Some(directory) = stack.pop() {
            let Ok(read) = fs::read_dir(directory) else {
                continue;
            };
            for entry in read.flatten() {
                let Ok(metadata) = fs::symlink_metadata(entry.path()) else {
                    continue;
                };
                if metadata.file_type().is_symlink() {
                    continue;
                }
                if metadata.is_dir() {
                    stack.push(entry.path());
                } else {
                    total = total.saturating_add(metadata.len());
                }
            }
        }
        return total;
    }
    primary.metadata().map(|m| m.len()).unwrap_or(0)
}

pub fn scan_local_directory(input: &ScanDirectoryInput) -> Result<ScanSummary, LocalFileError> {
    let dir = resolve_scoped_directory(&input.directory, false)?;
    if !dir.is_dir() {
        return Err(LocalFileError::Empty(
            "directory",
            "the directory does not exist or is not a directory; check the spelling and try an existing folder".into(),
        ));
    }
    let cap = input
        .max_entries
        .unwrap_or(200)
        .clamp(1, MAX_SCAN_ENTRIES as u32) as usize;
    let wanted: Vec<String> = input
        .extensions
        .clone()
        .unwrap_or_default()
        .into_iter()
        .map(|ext| ext.trim().to_ascii_lowercase())
        .filter(|ext| !ext.is_empty())
        .collect();
    let mut entries: Vec<ScanEntry> = Vec::new();
    let mut total_files = 0usize;
    let mut total_size_bytes = 0u64;
    let mut zero_byte_files: Vec<String> = Vec::new();
    let mut seen_basenames: HashMap<String, u32> = HashMap::new();
    let mut seen_dates: HashMap<String, u32> = HashMap::new();
    let mut truncated = false;

    let mut stack: Vec<PathBuf> = vec![dir.clone()];
    let mut visited = 0usize;
    while let Some(current) = stack.pop() {
        if visited >= cap {
            truncated = true;
            break;
        }
        let read = match fs::read_dir(&current) {
            Ok(read) => read,
            Err(_) => continue,
        };
        let mut children: Vec<PathBuf> = read
            .flatten()
            .take(cap.saturating_sub(visited) + 1)
            .map(|entry| entry.path())
            .collect();
        children.sort();
        for path in children {
            visited += 1;
            if visited > cap {
                truncated = true;
                break;
            }
            // Inspect the directory entry itself before following it. A
            // directory symlink must never be pushed onto the recursion
            // stack: `is_dir`/`read_dir` follow links and would otherwise
            // disclose entries outside the authorized scan root.
            let metadata = match fs::symlink_metadata(&path) {
                Ok(metadata) => metadata,
                Err(_) => continue,
            };
            if metadata.file_type().is_symlink() || sensitive_reason(&path).is_some() {
                continue;
            }
            let is_dir = metadata.is_dir();
            let name = match path.file_name() {
                Some(name) => name.to_string_lossy().to_string(),
                None => continue,
            };
            let lower = name.to_ascii_lowercase();
            let ext = lower.rsplit_once('.').map(|(_, tail)| tail).unwrap_or("");
            let is_safe_bundle = is_dir && ext == "safe";
            if is_dir && !is_safe_bundle {
                if input.recursive {
                    stack.push(path);
                }
                continue;
            }
            if !wanted.is_empty() && !wanted.iter().any(|filter| filter == ext) {
                continue;
            }
            total_files += 1;
            let size = bundle_size(&path);
            // The displayed SHP entry includes companion bytes, while the
            // directory total counts each physical file exactly once.
            total_size_bytes += if ext == "shp" { metadata.len() } else { size };
            if size == 0 {
                zero_byte_files.push(name.clone());
            }
            let base_key: String = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or(&name)
                .chars()
                .filter(|ch| ch.is_ascii_alphanumeric())
                .collect::<String>()
                .to_lowercase();
            *seen_basenames.entry(base_key).or_insert(0) += 1;
            if let Some(value) = parse_eo_filename_metadata(&name) {
                if let Some(date) = value.get("acquisition_date").and_then(Value::as_str) {
                    *seen_dates.entry(date.to_owned()).or_insert(0) += 1;
                }
            }
            let relative = path
                .strip_prefix(&dir)
                .map(|rel| {
                    rel.components()
                        .map(|component| component.as_os_str().to_string_lossy())
                        .collect::<Vec<_>>()
                        .join("/")
                })
                .unwrap_or_else(|_| name.clone());
            let modified_unix = metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok())
                .map(|d| d.as_secs());
            let ext_of = relative
                .rsplit_once('.')
                .map(|(_, tail)| tail.to_ascii_lowercase())
                .unwrap_or_default();
            let category = category_of(&name).to_owned();
            let filename_metadata = parse_eo_filename_metadata(&name).unwrap_or_else(|| {
                json!({
                    "recognized": false,
                    "platform": Value::Null,
                    "product_type": Value::Null,
                    "acquisition_date": Value::Null,
                })
            });
            entries.push(ScanEntry {
                filename: name,
                relative_path: relative,
                size_bytes: size,
                modified_unix,
                modified_iso: modified_unix.map(rfc3339_from_unix),
                is_eo: EO_EXTENSIONS.contains(&ext_of.as_str())
                    || filename_metadata.get("recognized") == Some(&Value::Bool(true)),
                category,
                filename_metadata,
            });
        }
        if truncated {
            break;
        }
    }

    let duplicate_basenames = seen_basenames
        .into_iter()
        .filter(|(_, count)| *count > 1)
        .map(|(name, _)| name)
        .collect();
    let duplicate_acquisition_dates = seen_dates
        .into_iter()
        .filter(|(_, count)| *count > 1)
        .map(|(date, _)| date)
        .collect();

    Ok(ScanSummary {
        directory: dir.to_string_lossy().to_string(),
        total_files,
        total_size_bytes,
        eo_file_count: entries.iter().filter(|entry| entry.is_eo).count(),
        zero_byte_files,
        duplicate_basenames,
        duplicate_acquisition_dates,
        entries,
        truncated,
    })
}

// ---------------------------------------------------------------------------
// Format writers (pure Rust: no external writer process, no new crate)
// ---------------------------------------------------------------------------

/// Escape text for XML element content and attributes.
/// Forbidden XML 1.0 control characters (0x00-0x1F except tab/LF/CR) are
/// stripped entirely rather than emitted as invalid character references.
pub fn xml_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            // Strip forbidden XML 1.0 control chars (0x00-0x08, 0x0B, 0x0C, 0x0E-0x1F)
            // instead of emitting invalid character references.
            '\u{0}'..='\u{8}' | '\u{B}'..='\u{C}' | '\u{E}'..='\u{1F}' => {}
            _ => out.push(ch),
        }
    }
    out
}

/// RFC 4180 field quoting: a field containing comma, quote, CR or LF is
/// wrapped in double quotes with inner quotes doubled. Cells starting with
/// =, +, -, @ (or leading tab/CR) are neutralized against spreadsheet
/// formula injection by prefixing a single quote.
pub fn csv_field(text: &str) -> String {
    // Guard against spreadsheet formula injection: cells starting with
    // =, +, -, @, tab, or CR can trigger formula execution in Excel/Sheets.
    let neutralized = if text.starts_with('=')
        || text.starts_with('+')
        || text.starts_with('-')
        || text.starts_with('@')
        || text.starts_with('\t')
        || text.starts_with('\r')
    {
        format!("'{text}")
    } else {
        text.to_owned()
    };
    if neutralized
        .bytes()
        .any(|b| b == b',' || b == b'"' || b == b'\n' || b == b'\r')
    {
        format!("\"{}\"", neutralized.replace('"', "\"\""))
    } else {
        neutralized
    }
}

/// Normalize a table row to string cells (array rows positionally, object
/// rows by column name).
pub fn row_cells(columns: &[String], row: &Value) -> Result<Vec<String>, LocalFileError> {
    let cells: Vec<String> = match row {
        Value::Array(values) => values
            .iter()
            .map(cell_text)
            .collect::<Result<Vec<_>, _>>()?,
        Value::Object(map) => {
            let mut cells = Vec::with_capacity(columns.len());
            for column in columns {
                match map.get(column) {
                    Some(value) => cells.push(cell_text(value)?),
                    None => cells.push(String::new()),
                }
            }
            cells
        }
        _ => {
            return Err(LocalFileError::Invalid(
                "rows",
                "each row must be an array of cells or an object keyed by column name".into(),
            ))
        }
    };
    if cells.len() > columns.len() {
        return Err(LocalFileError::Invalid(
            "rows",
            "a row carries too many cells; trim the row or the columns".into(),
        ));
    }
    cells
        .into_iter()
        .enumerate()
        .map(|(index, cell)| {
            if cell.chars().count() > MAX_CELL_CHARS {
                let column = columns.get(index).map(|c| c.as_str()).unwrap_or("?");
                Err(LocalFileError::Invalid(
                    "rows",
                    format!("the cell of column {column} is too long; shorten it below 32768 characters"),
                ))
            } else {
                Ok(cell)
            }
        })
        .collect()
}

fn cell_text(value: &Value) -> Result<String, LocalFileError> {
    match value {
        Value::String(text) => Ok(text.clone()),
        Value::Null => Ok(String::new()),
        other => serde_json::to_string(other)
            .map_err(|_| LocalFileError::Invalid("rows", "a cell is not serializable".into())),
    }
}

fn sanitize_sheet_name(raw: &str) -> Result<String, LocalFileError> {
    let cleaned: String = raw
        .chars()
        .filter(|ch| !matches!(ch, '\u{0}'..='\u{1F}'))
        .collect();
    let trimmed = cleaned.trim().to_owned();
    if trimmed.is_empty() {
        return Ok("Sheet1".to_owned());
    }
    if trimmed.chars().count() > 31 {
        return Err(LocalFileError::Invalid(
            "sheet_name",
            "must be at most 31 characters; shorten the sheet name".into(),
        ));
    }
    if trimmed
        .chars()
        .any(|ch| matches!(ch, '[' | ']' | '*' | '?' | '/' | '\\'))
    {
        return Err(LocalFileError::Invalid(
            "sheet_name",
            "must not contain [ ] * ? / \\; rename the sheet".into(),
        ));
    }
    Ok(trimmed)
}

/// Column index (0-based) to spreadsheet column letters (A..Z, AA..).
/// 0 -> A, 1 -> B, ..., 25 -> Z, 26 -> AA, 27 -> AB, ...
fn column_letter(index: u32) -> String {
    if index == 0 {
        return "A".to_owned();
    }
    let mut letters = String::new();
    let mut n = index;
    loop {
        letters.insert(0, char::from_u32((b'A' + (n % 26) as u8) as u32).unwrap());
        if n < 26 {
            break;
        }
        n = n / 26 - 1;
    }
    letters
}

/// Minimal but valid OOXML workbook: inline strings, one default style, deflate
/// compressed with the workspace's pinned `zip` crate (no new dependency).
fn render_xlsx(
    columns: &[String],
    rows: &[Value],
    sheet_name: Option<&str>,
) -> Result<Vec<u8>, LocalFileError> {
    let name = sanitize_sheet_name(sheet_name.unwrap_or("Sheet1"))?;
    let mut cells: Vec<(u32, u32, String)> =
        Vec::with_capacity(rows.len() * columns.len() + columns.len());
    for (column_index, column) in columns.iter().enumerate() {
        cells.push((1, column_index as u32, column.clone()));
    }
    for (row_index, row) in rows.iter().enumerate() {
        for (column_index, cell) in row_cells(columns, row)?.iter().enumerate() {
            cells.push((row_index as u32 + 2, column_index as u32, cell.clone()));
        }
    }
    let mut sheet = String::new();
    sheet.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\r\n");
    sheet.push_str(
        "<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">",
    );
    sheet.push_str("<sheetData>");
    let mut current_row: Option<u32> = None;
    let mut emitted = String::new();
    for (row, column, value) in &cells {
        if current_row != Some(*row) {
            if current_row.is_some() {
                emitted.push_str("</row>");
                sheet.push_str(&emitted);
                emitted.clear();
            }
            current_row = Some(*row);
            emitted.push_str(&format!("<row r=\"{row}\">"));
        }
        let reference = format!("{}{row}", column_letter(*column));
        emitted.push_str(&format!(
            "<c r=\"{reference}\" t=\"inlineStr\"><is><t xml:space=\"preserve\">{}</t></is></c>",
            xml_escape(value)
        ));
    }
    if current_row.is_some() {
        emitted.push_str("</row>");
        sheet.push_str(&emitted);
    }
    sheet.push_str("</sheetData></worksheet>");

    let workbook = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\r\n\
<workbook xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" \
xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\">\
<sheets><sheet name=\"{}\" sheetId=\"1\" r:id=\"rId1\"/></sheets></workbook>",
        xml_escape(&name)
    );
    let workbook_rels = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\r\n\
<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
<Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet\" Target=\"worksheets/sheet1.xml\"/>\
<Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles\" Target=\"styles.xml\"/></Relationships>";
    let styles = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\r\n\
<styleSheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">\
<fonts count=\"1\"><font><sz val=\"11\"/><name val=\"Calibri\"/></font></fonts>\
<fills count=\"2\"><fill><patternFill patternType=\"none\"/></fill>\
<fill><patternFill patternType=\"gray125\"/></fill></fills>\
<borders count=\"1\"><border/></borders>\
<cellStyleXfs count=\"1\"><xf/></cellStyleXfs>\
<cellXfs count=\"1\"><xf/></cellXfs></styleSheet>";
    let content_types = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\r\n\
<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\
<Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\
<Default Extension=\"xml\" ContentType=\"application/xml\"/>\
<Override PartName=\"/xl/workbook.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml\"/>\
<Override PartName=\"/xl/worksheets/sheet1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml\"/>\
<Override PartName=\"/xl/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml\"/></Types>";
    let root_rels = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\r\n\
<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
<Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"xl/workbook.xml\"/></Relationships>";

    let mut buffer = Vec::new();
    {
        use zip::write::SimpleFileOptions;
        let mut writer = zip::ZipWriter::new(io::Cursor::new(&mut buffer));
        writer.start_file("[Content_Types].xml", SimpleFileOptions::default())?;
        writer.write_all(content_types.as_bytes())?;
        writer.start_file("_rels/.rels", SimpleFileOptions::default())?;
        writer.write_all(root_rels.as_bytes())?;
        writer.start_file("xl/workbook.xml", SimpleFileOptions::default())?;
        writer.write_all(workbook.as_bytes())?;
        writer.start_file("xl/_rels/workbook.xml.rels", SimpleFileOptions::default())?;
        writer.write_all(workbook_rels.as_bytes())?;
        writer.start_file("xl/styles.xml", SimpleFileOptions::default())?;
        writer.write_all(styles.as_bytes())?;
        writer.start_file("xl/worksheets/sheet1.xml", SimpleFileOptions::default())?;
        writer.write_all(sheet.as_bytes())?;
        writer.finish()?;
    }
    Ok(buffer)
}

fn markdown_cell(cell: &str) -> String {
    cell.replace("\r\n", "\n")
        .replace(['\r', '\n'], "<br>")
        .replace('|', "\\|")
}

/// Build every supported table payload as bytes.
pub fn render_table(
    format: &str,
    columns: &[String],
    rows: &[Value],
    sheet_name: Option<&str>,
) -> Result<Vec<u8>, LocalFileError> {
    match format {
        "csv" => {
            let mut out = String::from("\u{FEFF}");
            out.push_str(
                &columns
                    .iter()
                    .map(|c| csv_field(c))
                    .collect::<Vec<_>>()
                    .join(","),
            );
            out.push_str("\r\n");
            for row in rows {
                let cells = row_cells(columns, row)?;
                out.push_str(
                    &cells
                        .iter()
                        .map(|c| csv_field(c))
                        .collect::<Vec<_>>()
                        .join(","),
                );
                out.push_str("\r\n");
            }
            Ok(out.into_bytes())
        }
        "json" => {
            let mut objects = Vec::with_capacity(rows.len());
            for row in rows {
                let object = match row {
                    Value::Object(map) => Value::Object(
                        columns
                            .iter()
                            .map(|column| {
                                (
                                    column.clone(),
                                    map.get(column).cloned().unwrap_or(Value::Null),
                                )
                            })
                            .collect(),
                    ),
                    Value::Array(values) => {
                        if values.len() > columns.len() {
                            return Err(LocalFileError::Invalid(
                                "rows",
                                "a row carries too many cells; trim the row or the columns".into(),
                            ));
                        }
                        Value::Object(
                            columns
                                .iter()
                                .enumerate()
                                .map(|(index, column)| {
                                    (
                                        column.clone(),
                                        values.get(index).cloned().unwrap_or(Value::Null),
                                    )
                                })
                                .collect(),
                        )
                    }
                    other => {
                        let cells = row_cells(columns, other)?;
                        Value::Object(
                            columns
                                .iter()
                                .zip(cells)
                                .map(|(column, cell)| (column.clone(), Value::String(cell)))
                                .collect(),
                        )
                    }
                };
                objects.push(object);
            }
            serde_json::to_vec_pretty(&Value::Array(objects))
                .map_err(|_| LocalFileError::Invalid("rows", "json serialization failed".into()))
        }
        "md" => {
            let mut out = String::new();
            out.push_str(&format!(
                "| {} |\r\n",
                columns
                    .iter()
                    .map(|column| markdown_cell(column))
                    .collect::<Vec<_>>()
                    .join(" | ")
            ));
            out.push_str(&format!(
                "| {} |\r\n",
                columns
                    .iter()
                    .map(|_| "---")
                    .collect::<Vec<_>>()
                    .join(" | ")
            ));
            for row in rows {
                let cells = row_cells(columns, row)?;
                out.push_str(&format!(
                    "| {} |\r\n",
                    cells
                        .iter()
                        .map(|cell| markdown_cell(cell))
                        .collect::<Vec<_>>()
                        .join(" | ")
                ));
            }
            Ok(out.into_bytes())
        }
        "xlsx" => render_xlsx(columns, rows, sheet_name),
        _ => Err(LocalFileError::Invalid(
            "format",
            "unsupported table format; supported formats are csv, xlsx, json and md".into(),
        )),
    }
}

// ---------------------------------------------------------------------------
// Tool 2: export_local_table
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportTableInput {
    pub filename: String,
    pub format: String,
    #[serde(default)]
    pub columns: Vec<String>,
    #[serde(default)]
    pub rows: Vec<Value>,
    #[serde(default)]
    pub sheet_name: Option<String>,
    #[serde(default)]
    pub output_dir: Option<String>,
    /// Frozen batch to read rows from directly (zero LLM copying).
    #[serde(default)]
    pub batch_id: Option<String>,
    /// Keep only the items flagged selected in the batch.
    #[serde(default)]
    pub selected_only: Option<bool>,
    /// Column subset to export from the batch.
    #[serde(default)]
    pub fields: Option<Vec<String>>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct ExportedFile {
    pub path: String,
    pub filename: String,
    pub format: String,
    pub row_count: usize,
    pub column_count: usize,
    pub size_bytes: u64,
    pub renamed_from_existing: bool,
}

/// One shared writer for every new-file export: sandbox the directory,
/// allocate the name without overwriting, write the payload atomically,
/// return the facts. Validation and rendering happen BEFORE create_dir_all
/// so rejected calls leave no stray directories.
#[allow(
    clippy::too_many_arguments,
    reason = "directory, name, format, validator, writer and counts are independent safety inputs"
)]
pub fn write_new_file(
    directory: Option<&str>,
    filename: &str,
    format: &str,
    allowed: &[&str],
    render: impl FnOnce() -> Result<Vec<u8>, LocalFileError>,
    default_root: Option<&str>,
    row_count: usize,
    column_count: usize,
) -> Result<(PathBuf, ExportedFile), LocalFileError> {
    // Validate filename and render payload BEFORE touching the filesystem,
    // so rejected calls leave no stray directories.
    let filename = sanitize_export_filename(filename, format, allowed)?;
    let payload = render()?;
    let dir = match directory {
        Some(dir) => resolve_scoped_directory(dir, true)?,
        None => match default_root {
            Some(root) if !root.trim().is_empty() => resolve_scoped_directory(root, true)?,
            _ => {
                return Err(LocalFileError::Invalid(
                    "output_dir",
                    "no export directory is configured and none was given; pass output_dir with an absolute directory you are authorized to write to".into(),
                ))
            }
        },
    };
    fs::create_dir_all(&dir)?;
    let (target, renamed) = write_atomic_unique(&dir, &filename, payload)?;
    let metadata = fs::metadata(&target)?;
    Ok((
        target.clone(),
        ExportedFile {
            path: target.to_string_lossy().to_string(),
            filename: target
                .file_name()
                .map(|part| part.to_string_lossy().to_string())
                .unwrap_or_else(|| filename.clone()),
            format: format.to_owned(),
            row_count,
            column_count,
            size_bytes: metadata.len(),
            renamed_from_existing: renamed,
        },
    ))
}

/// Batch and hand-written payloads are mutually exclusive: reading a frozen
/// batch must never silently compete with copied rows.
fn check_batch_exclusive(
    batch_id: Option<&str>,
    has_payload: bool,
    what: &'static str,
) -> Result<(), LocalFileError> {
    match (batch_id, has_payload) {
        (Some(_id), true) => Err(LocalFileError::Invalid(
            what,
            "batch_id and explicit rows cannot be given together; use batch_id alone to read the whole batch, or drop batch_id to export the rows you pass".into(),
        )),
        (Some(_), false) => Ok(()),
        (None, _) => Ok(()),
    }
}

pub fn export_local_table(
    input: &ExportTableInput,
    default_root: Option<&str>,
) -> Result<(PathBuf, ExportedFile), LocalFileError> {
    if !TABLE_FORMATS.contains(&input.format.as_str()) {
        return Err(LocalFileError::Invalid(
            "format",
            "unsupported table format; supported formats are csv, xlsx, json and md".into(),
        ));
    }
    if input.columns.is_empty() {
        return Err(LocalFileError::Invalid(
            "columns",
            "must name at least one column; pass the header of the table you want to export".into(),
        ));
    }
    if input.columns.len() > MAX_TABLE_COLUMNS {
        return Err(LocalFileError::Invalid(
            "columns",
            "must name at most 64 columns; trim the table".into(),
        ));
    }
    if input.rows.len() > MAX_TABLE_ROWS {
        return Err(LocalFileError::Invalid(
            "rows",
            "must carry at most 10000 rows; export in batches".into(),
        ));
    }
    for column in &input.columns {
        if column.is_empty() || column.chars().count() > 128 {
            return Err(LocalFileError::Invalid(
                "columns",
                "each column name must be 1 to 128 characters; rename the columns".into(),
            ));
        }
    }
    check_batch_exclusive(input.batch_id.as_deref(), !input.rows.is_empty(), "rows")?;
    if let Some(batch_id) = input.batch_id.as_deref() {
        if batch_id.trim().is_empty() {
            return Err(LocalFileError::Invalid(
                "batch_id",
                "must not be empty; pass the batch id shown in the session workspace".into(),
            ));
        }
        // The host loads the frozen batch (with session ownership verified)
        // and calls export_local_table_from_batch.
        return Err(LocalFileError::Invalid(
            "batch_id",
            "the host must load the frozen batch before export; call through the session tool path"
                .into(),
        ));
    }
    write_new_file(
        input.output_dir.as_deref(),
        &input.filename,
        &input.format,
        TABLE_FORMATS,
        || {
            render_table(
                &input.format,
                &input.columns,
                &input.rows,
                input.sheet_name.as_deref(),
            )
        },
        default_root,
        input.rows.len(),
        input.columns.len(),
    )
}

// ---------------------------------------------------------------------------
// Tool 3: write_local_document (markdown / plain-text report writer)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WriteDocumentInput {
    pub filename: String,
    pub format: String,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub output_dir: Option<String>,
    /// Frozen batch to read the scene list from directly (zero LLM copying).
    #[serde(default)]
    pub batch_id: Option<String>,
    #[serde(default)]
    pub selected_only: Option<bool>,
}

pub fn write_local_document(
    input: &WriteDocumentInput,
    default_root: Option<&str>,
) -> Result<(PathBuf, ExportedFile), LocalFileError> {
    if !DOCUMENT_FORMATS.contains(&input.format.as_str()) {
        return Err(LocalFileError::Invalid(
            "format",
            "unsupported document format; supported formats are md and txt".into(),
        ));
    }
    if input.content.chars().count() > MAX_DOCUMENT_CHARS {
        return Err(LocalFileError::Invalid(
            "content",
            "must be at most 2000000 characters; split the report into parts".into(),
        ));
    }
    check_batch_exclusive(
        input.batch_id.as_deref(),
        !input.content.is_empty(),
        "content",
    )?;
    if let Some(batch_id) = input.batch_id.as_deref() {
        if batch_id.trim().is_empty() {
            return Err(LocalFileError::Invalid(
                "batch_id",
                "must not be empty; pass the batch id shown in the session workspace".into(),
            ));
        }
        return Err(LocalFileError::Invalid(
            "batch_id",
            "the host must load the frozen batch before export; call through the session tool path"
                .into(),
        ));
    }
    write_new_file(
        input.output_dir.as_deref(),
        &input.filename,
        &input.format,
        DOCUMENT_FORMATS,
        || Ok(input.content.as_bytes().to_vec()),
        default_root,
        0,
        0,
    )
}

// ---------------------------------------------------------------------------
// Tool 4: export_spatial_vector (geojson / kml / kmz / shp)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportVectorInput {
    pub filename: String,
    pub format: String,
    /// A GeoJSON FeatureCollection, or an array of features.
    #[serde(default)]
    pub features: Value,
    #[serde(default)]
    pub output_dir: Option<String>,
    /// Frozen batch to read features from directly (zero LLM copying).
    #[serde(default)]
    pub batch_id: Option<String>,
    #[serde(default)]
    pub selected_only: Option<bool>,
    /// Export the current session/workspace full-precision working AOI directly
    /// (lossless, zero LLM vertex copying). Mutually exclusive with `features` and `batch_id`.
    #[serde(default)]
    pub use_working_aoi: Option<bool>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct VectorExport {
    pub path: String,
    pub filename: String,
    pub format: String,
    pub feature_count: usize,
    pub size_bytes: u64,
    pub renamed_from_existing: bool,
    /// Companion files written next to the primary (shapefile bundle).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub companion_files: Vec<String>,
    /// Scenes skipped because they had no valid footprint geometry.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub skipped_without_geometry_count: usize,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// Normalize the accepted feature inputs (FeatureCollection object or array)
/// into one feature array, validating geometry types and coordinate arity.
pub fn normalize_features(raw: &Value) -> Result<Vec<Value>, LocalFileError> {
    let features: Vec<Value> = match raw {
        Value::Array(values) => values.clone(),
        Value::Object(map) => map
            .get("features")
            .and_then(Value::as_array)
            .cloned()
            .ok_or_else(|| {
                LocalFileError::Invalid(
                    "features",
                    "must be a GeoJSON FeatureCollection object or an array of features; pass features with geometry".into(),
                )
            })?,
        _ => {
            return Err(LocalFileError::Invalid(
                "features",
                "must be a GeoJSON FeatureCollection object or an array of features; pass features with geometry".into(),
            ))
        }
    };
    if features.is_empty() {
        return Err(LocalFileError::Empty(
            "features",
            "the feature list is empty; add at least one feature with a geometry".into(),
        ));
    }
    if features.len() > MAX_VECTOR_FEATURES {
        return Err(LocalFileError::Invalid(
            "features",
            "must carry at most 5000 features; export in batches".into(),
        ));
    }
    for feature in &features {
        let geometry = feature
            .get("geometry")
            .and_then(Value::as_object)
            .ok_or_else(|| {
                LocalFileError::Invalid(
                    "features",
                    "each feature needs a non-empty geometry object with a supported type and coordinates".into(),
                )
            })?;
        let kind = geometry
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_ascii_lowercase();
        let depth = match kind.as_str() {
            "point" => 0,
            "multipoint" | "linestring" => 1,
            "multilinestring" | "polygon" => 2,
            "multipolygon" => 3,
            _ => {
                return Err(LocalFileError::Invalid(
                    "features",
                    "geometry types are limited to point, multipoint, linestring, multilinestring, polygon and multipolygon; fix the geometry type".into(),
                ));
            }
        };
        let coordinates = geometry.get("coordinates").ok_or_else(|| {
            LocalFileError::Invalid("features", "geometry coordinates must not be empty".into())
        })?;
        validate_coordinates(coordinates, depth, kind.as_str())?;
    }
    Ok(features)
}

fn validate_coordinates(value: &Value, depth: usize, kind: &str) -> Result<(), LocalFileError> {
    let invalid = || {
        LocalFileError::Invalid(
            "features",
            format!(
                "{kind} coordinates must be non-empty arrays of finite longitude/latitude pairs"
            ),
        )
    };
    if depth == 0 {
        let position = value.as_array().ok_or_else(invalid)?;
        match [position.first(), position.get(1)] {
            [Some(x), Some(y)] => match (x.as_f64(), y.as_f64()) {
                (Some(x), Some(y)) if x.is_finite() && y.is_finite() => {}
                _ => return Err(invalid()),
            },
            _ => return Err(invalid()),
        }
        return Ok(());
    }
    let arrays = value.as_array().ok_or_else(invalid)?;
    if arrays.is_empty() {
        return Err(invalid());
    }
    for child in arrays {
        validate_coordinates(child, depth - 1, kind)?;
    }
    let minimum = match kind {
        "linestring" | "multilinestring" if depth == 1 => 2,
        "polygon" | "multipolygon" if depth == 1 => 4,
        _ => 1,
    };
    if arrays.len() < minimum {
        return Err(invalid());
    }
    Ok(())
}

fn property_text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.trim().to_owned()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(value) => Some(value.to_string()),
        _ => None,
    }
    .filter(|text| !text.is_empty())
}

fn property_string(feature: &Value, key: &str) -> Option<String> {
    feature
        .get("properties")
        .and_then(|props| props.get(key))
        .and_then(property_text)
}

fn feature_label(feature: &Value) -> String {
    property_string(feature, "name")
        .or_else(|| property_string(feature, "label"))
        .or_else(|| property_string(feature, "scene_id"))
        .unwrap_or_else(|| "feature".to_owned())
}

fn feature_description(feature: &Value) -> String {
    let parts: Vec<String> = ["scene_id", "date", "orbit", "cloud_cover", "label"]
        .iter()
        .filter_map(|key| property_string(feature, key).map(|text| format!("{key}: {text}")))
        .collect();
    parts.join(" | ")
}

/// RFC 7946 FeatureCollection (WGS84 positions, properties preserved).
pub fn render_geojson(features: &[Value]) -> Result<Vec<u8>, LocalFileError> {
    let collection = json!({
        "type": "FeatureCollection",
        "features": features,
        "note": "generated by EOStage export_spatial_vector; positions are WGS84 degrees",
    });
    serde_json::to_vec_pretty(&collection)
        .map_err(|_| LocalFileError::Invalid("features", "geojson serialization failed".into()))
}

pub fn render_kml(features: &[Value]) -> Result<Vec<u8>, LocalFileError> {
    let mut doc = String::new();
    doc.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\r\n");
    doc.push_str(
        "<kml xmlns=\"http://www.opengis.net/kml/2.2\">\
<Document>\
<name>EOStage export</name>\
<description>Generated by EOStage export_spatial_vector (WGS84).</description>\
<Style id=\"default\">\
<LineStyle><color>ff0000ff</color><width>2</width></LineStyle>\
<PolyStyle><color>330000ff</color><fill>1</fill><outline>1</outline></PolyStyle>\
</Style>",
    );
    for feature in features {
        let geometry = feature.get("geometry").and_then(Value::as_object);
        let kind = geometry
            .and_then(|g| g.get("type"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_ascii_lowercase();
        let coordinates = geometry.and_then(|g| g.get("coordinates"));
        let placemark = match (kind.as_str(), coordinates) {
            ("point", Some(Value::Array(items))) => {
                let lng = items.first().and_then(Value::as_f64).unwrap_or(0.0);
                let lat = items.get(1).and_then(Value::as_f64).unwrap_or(0.0);
                format!(
                    "<Placemark><name>{}</name><styleUrl>#default</styleUrl>\
<Point><coordinates>{lng},{lat},0</coordinates></Point></Placemark>",
                    xml_escape(&feature_label(feature))
                )
            }
            ("linestring", Some(Value::Array(items))) => {
                let line = items
                    .iter()
                    .filter_map(|position| {
                        let pair = position.as_array()?;
                        Some(format!("{},{}", pair.first()?, pair.get(1)?))
                    })
                    .collect::<Vec<_>>()
                    .join(" ");
                format!(
                    "<Placemark><name>{}</name><styleUrl>#default</styleUrl>\
<LineString><tessellate>1</tessellate><coordinates>{}</coordinates></LineString></Placemark>",
                    xml_escape(&feature_label(feature)),
                    line
                )
            }
            ("multipoint", Some(Value::Array(items))) => {
                let points = items
                    .iter()
                    .filter_map(|position| {
                        let pair = position.as_array()?;
                        Some(format!(
                            "<Point><coordinates>{},{},0</coordinates></Point>",
                            pair.first()?,
                            pair.get(1)?
                        ))
                    })
                    .collect::<Vec<_>>()
                    .join("");
                format!(
                    "<Placemark><name>{}</name><styleUrl>#default</styleUrl>\
<MultiGeometry>{points}</MultiGeometry></Placemark>",
                    xml_escape(&feature_label(feature))
                )
            }
            ("multilinestring", Some(Value::Array(items))) => {
                let lines = items
                    .iter()
                    .filter_map(|line_coords| {
                        let positions = line_coords.as_array()?;
                        let coords = positions
                            .iter()
                            .filter_map(|position| {
                                let pair = position.as_array()?;
                                Some(format!(" {},{}", pair.first()?, pair.get(1)?))
                            })
                            .collect::<Vec<_>>()
                            .join(" ");
                        Some(format!(
                            "<LineString><tessellate>1</tessellate><coordinates>{coords}</coordinates></LineString>"
                        ))
                    })
                    .collect::<Vec<_>>()
                    .join("");
                format!(
                    "<Placemark><name>{}</name><styleUrl>#default</styleUrl>\
<MultiGeometry>{}</MultiGeometry></Placemark>",
                    xml_escape(&feature_label(feature)),
                    lines
                )
            }
            ("polygon", Some(Value::Array(rings))) => {
                // First ring = outer boundary, remaining rings = holes (innerBoundaryIs).
                let outer = rings.first().and_then(|ring| ring.as_array());
                let outer_coords = outer
                    .map(|positions| {
                        positions
                            .iter()
                            .filter_map(|position| {
                                let pair = position.as_array()?;
                                Some(format!(" {},{}", pair.first()?, pair.get(1)?))
                            })
                            .collect::<Vec<_>>()
                            .join(" ")
                    })
                    .unwrap_or_default();
                let holes = rings.iter().skip(1).filter_map(|ring| {
                    let positions = ring.as_array()?;
                    let coords = positions
                        .iter()
                        .filter_map(|position| {
                            let pair = position.as_array()?;
                            Some(format!(" {},{}", pair.first()?, pair.get(1)?))
                        })
                        .collect::<Vec<_>>()
                        .join(" ");
                    Some(format!(
                        "<innerBoundaryIs><LinearRing><coordinates>{coords}</coordinates></LinearRing></innerBoundaryIs>"
                    ))
                });
                format!(
                    "<Placemark><name>{}</name><styleUrl>#default</styleUrl>\
<Polygon><tessellate>1</tessellate><outerBoundaryIs>\
<LinearRing><coordinates>{}</coordinates></LinearRing></outerBoundaryIs>{}</Polygon></Placemark>",
                    xml_escape(&feature_label(feature)),
                    outer_coords,
                    holes.collect::<Vec<_>>().join("")
                )
            }
            ("multipolygon", Some(Value::Array(polygons))) => {
                let polys = polygons
                    .iter()
                    .filter_map(|polygon| {
                        let rings = polygon.as_array()?;
                        let outer = rings.first().and_then(|ring| ring.as_array())?;
                        let outer_coords = outer
                            .iter()
                            .filter_map(|position| {
                                let pair = position.as_array()?;
                                Some(format!(" {},{}", pair.first()?, pair.get(1)?))
                            })
                            .collect::<Vec<_>>()
                            .join(" ");
                        let holes = rings.iter().skip(1).filter_map(|ring| {
                            let positions = ring.as_array()?;
                            let coords = positions
                                .iter()
                                .filter_map(|position| {
                                    let pair = position.as_array()?;
                                    Some(format!(" {},{}", pair.first()?, pair.get(1)?))
                                })
                                .collect::<Vec<_>>()
                                .join(" ");
                            Some(format!(
                                "<innerBoundaryIs><LinearRing><coordinates>{coords}</coordinates></LinearRing></innerBoundaryIs>"
                            ))
                        });
                        Some(format!(
                            "<Polygon><tessellate>1</tessellate><outerBoundaryIs>\
<LinearRing><coordinates>{outer_coords}</coordinates></LinearRing></outerBoundaryIs>{}</Polygon>",
                            holes.collect::<Vec<_>>().join("")
                        ))
                    })
                    .collect::<Vec<_>>()
                    .join("");
                format!(
                    "<Placemark><name>{}</name><styleUrl>#default</styleUrl>\
<MultiGeometry>{}</MultiGeometry></Placemark>",
                    xml_escape(&feature_label(feature)),
                    polys
                )
            }
            _ => String::new(),
        };
        if placemark.is_empty() {
            continue;
        }
        let description = feature_description(feature);
        let placemark = if description.is_empty() {
            placemark
        } else {
            placemark.replace(
                "</Placemark>",
                &format!(
                    "<description>{}</description></Placemark>",
                    xml_escape(&description)
                ),
            )
        };
        doc.push_str(&placemark);
    }
    doc.push_str("</Document></kml>");
    Ok(doc.into_bytes())
}

/// KMZ: a zip archive carrying `doc.kml` (the entry Google Earth and QGIS
/// require), deflate compressed with the pinned `zip` crate.
pub fn render_kmz(kml: &[u8]) -> Result<Vec<u8>, LocalFileError> {
    let mut buffer = Vec::new();
    {
        use zip::write::SimpleFileOptions;
        let mut writer = zip::ZipWriter::new(io::Cursor::new(&mut buffer));
        writer.start_file("doc.kml", SimpleFileOptions::default())?;
        writer.write_all(kml)?;
        writer.finish()?;
    }
    Ok(buffer)
}

// ---------------------------------------------------------------------------
// Shapefile bundle writer (pure Rust, ESRI layouts, WGS84 .prj, UTF-8 .cpg)
// ---------------------------------------------------------------------------

const WGS84_PRJ: &str = "GEOGCS[\"GCS_WGS_1984\",DATUM[\"D_WGS_1984\",SPHEROID[\"WGS_1984\",6378137.0,298.257223563]],PRIMEM[\"Greenwich\",0.0],UNIT[\"Degree\",0.0174532925199433]]";

/// One 8-byte .shx entry: record offset (16-bit words, big endian) and
/// content length (16-bit words, big endian).
fn record_shx_entry(offset_words: u32, length_words: u32) -> Vec<u8> {
    let mut entry = Vec::with_capacity(8);
    entry.extend_from_slice(&offset_words.to_be_bytes());
    entry.extend_from_slice(&length_words.to_be_bytes());
    entry
}

fn shape_record(record_number: u32, shape_type: i32, payload: &[u8]) -> Vec<u8> {
    let mut record = Vec::with_capacity(12 + payload.len());
    record.extend_from_slice(&record_number.to_be_bytes());
    record.extend_from_slice(&(((4 + payload.len()) as u32) / 2).to_be_bytes());
    record.extend_from_slice(&shape_type.to_le_bytes());
    record.extend_from_slice(payload);
    record
}

fn point_payload(x: f64, y: f64) -> Vec<u8> {
    let mut payload = Vec::with_capacity(16);
    payload.extend_from_slice(&x.to_le_bytes());
    payload.extend_from_slice(&y.to_le_bytes());
    payload
}

fn parts_bbox(parts: &[Vec<[f64; 2]>]) -> [f64; 4] {
    let points: Vec<[f64; 2]> = parts.iter().flatten().copied().collect();
    [
        points.iter().map(|p| p[0]).fold(f64::INFINITY, f64::min),
        points.iter().map(|p| p[1]).fold(f64::INFINITY, f64::min),
        points
            .iter()
            .map(|p| p[0])
            .fold(f64::NEG_INFINITY, f64::max),
        points
            .iter()
            .map(|p| p[1])
            .fold(f64::NEG_INFINITY, f64::max),
    ]
}

fn append_bbox(payload: &mut Vec<u8>, bbox: [f64; 4]) {
    for value in bbox {
        payload.extend_from_slice(&value.to_le_bytes());
    }
}

fn multipart_payload(parts: &[Vec<[f64; 2]>]) -> Vec<u8> {
    let mut payload = Vec::new();
    append_bbox(&mut payload, parts_bbox(parts));
    payload.extend_from_slice(&(parts.len() as i32).to_le_bytes());
    payload.extend_from_slice(&(parts.iter().map(Vec::len).sum::<usize>() as i32).to_le_bytes());
    let mut offset = 0i32;
    for part in parts {
        payload.extend_from_slice(&offset.to_le_bytes());
        offset += part.len() as i32;
    }
    for point in parts.iter().flatten() {
        payload.extend_from_slice(&point[0].to_le_bytes());
        payload.extend_from_slice(&point[1].to_le_bytes());
    }
    payload
}

fn multipoint_payload(points: &[[f64; 2]]) -> Vec<u8> {
    let mut payload = Vec::new();
    append_bbox(&mut payload, parts_bbox(&[points.to_vec()]));
    payload.extend_from_slice(&(points.len() as i32).to_le_bytes());
    for point in points {
        payload.extend_from_slice(&point[0].to_le_bytes());
        payload.extend_from_slice(&point[1].to_le_bytes());
    }
    payload
}

fn polygon_payload(polygons: &[Vec<Vec<[f64; 2]>>]) -> Vec<u8> {
    // GeoJSON and ESRI use opposite winding conventions. Keep each polygon's
    // [exterior, hole, ...] grouping explicit: flattening first would mistake
    // the second hole of a multi-hole polygon for another exterior ring.
    let wound: Vec<Vec<[f64; 2]>> = polygons
        .iter()
        .flat_map(|rings| rings.iter().enumerate())
        .map(|(index, ring)| {
            let mut ring = ring.clone();
            if ring.first() != ring.last() {
                ring.push(ring[0]);
            }
            let area = ring
                .windows(2)
                .map(|pair| pair[0][0] * pair[1][1] - pair[1][0] * pair[0][1])
                .sum::<f64>()
                / 2.0;
            let exterior = index == 0;
            if (exterior && area > 0.0) || (!exterior && area < 0.0) {
                ring.reverse();
            }
            ring
        })
        .collect();
    multipart_payload(&wound)
}

fn pair_of(position: &Value) -> Option<[f64; 2]> {
    let pair = position.as_array()?;
    Some([pair.first()?.as_f64()?, pair.get(1)?.as_f64()?])
}

fn geometry_parts(feature: &Value) -> Option<(i32, Vec<u8>)> {
    let geometry = feature.get("geometry").and_then(Value::as_object)?;
    let kind = geometry
        .get("type")
        .and_then(Value::as_str)?
        .to_ascii_lowercase();
    let coordinates = geometry.get("coordinates")?;
    let pair_of = pair_of;
    match kind.as_str() {
        "point" => {
            let pair = coordinates.as_array()?;
            Some((
                1,
                point_payload(
                    pair.first().and_then(Value::as_f64)?,
                    pair.get(1).and_then(Value::as_f64)?,
                ),
            ))
        }
        "multipoint" => Some((
            8,
            multipoint_payload(
                &coordinates
                    .as_array()?
                    .iter()
                    .filter_map(pair_of)
                    .collect::<Vec<_>>(),
            ),
        )),
        "linestring" => Some((
            3,
            multipart_payload(&[coordinates
                .as_array()?
                .iter()
                .filter_map(pair_of)
                .collect::<Vec<_>>()]),
        )),
        "multilinestring" => Some((
            3,
            multipart_payload(
                &coordinates
                    .as_array()?
                    .iter()
                    .filter_map(|part| {
                        Some(
                            part.as_array()?
                                .iter()
                                .filter_map(pair_of)
                                .collect::<Vec<_>>(),
                        )
                    })
                    .collect::<Vec<_>>(),
            ),
        )),
        "polygon" => {
            let rings = coordinates
                .as_array()?
                .iter()
                .filter_map(|ring| {
                    Some(
                        ring.as_array()?
                            .iter()
                            .filter_map(pair_of)
                            .collect::<Vec<_>>(),
                    )
                })
                .collect::<Vec<_>>();
            Some((5, polygon_payload(std::slice::from_ref(&rings))))
        }
        "multipolygon" => Some((
            5,
            polygon_payload(
                &coordinates
                    .as_array()?
                    .iter()
                    .filter_map(|polygon| polygon.as_array())
                    .map(|polygon| {
                        polygon
                            .iter()
                            .filter_map(|ring| {
                                Some(
                                    ring.as_array()?
                                        .iter()
                                        .filter_map(pair_of)
                                        .collect::<Vec<_>>(),
                                )
                            })
                            .collect::<Vec<_>>()
                    })
                    .collect::<Vec<_>>(),
            ),
        )),
        _ => None,
    }
}

struct DbfField {
    name: String,
    width: usize,
}

/// Map feature properties to fixed-width DBF fields (unique 10-char names).
/// Returns both the field list and a mapping from original property key to
/// deduplicated DBF column name so original values are never lost or merged.
fn dbf_fields(features: &[Value]) -> (Vec<DbfField>, HashMap<String, String>) {
    let mut order: Vec<String> = Vec::new();
    let mut key_to_col: HashMap<String, String> = HashMap::new();
    let mut seen_keys: std::collections::HashSet<String> = std::collections::HashSet::new();
    for feature in features {
        if let Some(props) = feature.get("properties").and_then(Value::as_object) {
            for key in props.keys() {
                if !seen_keys.insert(key.clone()) {
                    continue; // already processed this key
                }
                let cleaned: String = key
                    .chars()
                    .filter(|ch| ch.is_ascii_alphanumeric() || *ch == '_')
                    .take(10)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .map(|ch| ch.to_ascii_lowercase())
                    .collect();
                let base = if cleaned.is_empty() {
                    format!("f{}", order.len())
                } else {
                    cleaned.clone()
                };
                // Deduplicate: if base already used, append _1, _2, etc.
                let mut col_name = base.clone();
                let mut counter = 1;
                while order.contains(&col_name) {
                    col_name = format!("{}_{}", base, counter);
                    counter += 1;
                }
                // DBF field names are limited to 10 chars.
                let col_name: String = col_name.chars().take(10).collect();
                // Ensure uniqueness after truncation.
                let mut truncated_name = col_name.clone();
                let mut tcounter = 1;
                while order.contains(&truncated_name) {
                    let suffix = format!("_{tcounter}");
                    let prefix_len = 10usize.saturating_sub(suffix.len());
                    truncated_name = format!(
                        "{}{suffix}",
                        col_name.chars().take(prefix_len).collect::<String>()
                    );
                    tcounter += 1;
                }
                let col_name = truncated_name;
                order.push(col_name.clone());
                key_to_col.insert(key.clone(), col_name);
            }
        }
    }
    if order.is_empty() {
        order.push("fid".to_owned());
    }
    let fields = order
        .into_iter()
        .map(|name| DbfField { name, width: 254 })
        .collect();
    (fields, key_to_col)
}

/// Truncate to at most `max_bytes` without splitting a UTF-8 codepoint,
/// then pad to the fixed DBF field width.
fn truncate_utf8(value: &str, max_bytes: usize) -> Vec<u8> {
    let mut end = value.floor_char_boundary(max_bytes.min(value.len()));
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    let mut encoded = value.as_bytes()[..end].to_vec();
    encoded.resize(max_bytes, b' ');
    encoded
}

/// Build the DBF header and records (UTF-8 cells; the companion `.cpg`
/// declares UTF-8 for QGIS/ArcGIS so Chinese attribute text never garbles).
/// Uses key_to_col to map original property values to the correct DBF column.
fn dbf_payload(
    features: &[Value],
    fields: &[DbfField],
    key_to_col: &HashMap<String, String>,
) -> Result<(Vec<u8>, Vec<Vec<u8>>), LocalFileError> {
    let record_size = 1 + fields.iter().map(|f| f.width).sum::<usize>();
    let header_len = 32 + fields.len() * 32 + 1;
    if fields.len() > 255 || header_len > i16::MAX as usize || record_size > i16::MAX as usize {
        return Err(LocalFileError::Invalid(
            "features",
            "too many properties for a shapefile attribute table; reduce the number of exported fields".into(),
        ));
    }
    let mut header = Vec::with_capacity(header_len);
    header.push(0x03); // dBase III+ version, no transaction envelope
    header.extend_from_slice(&[0u8; 3]); // last update YYMMDD: not tracked
    header.extend_from_slice(&(features.len() as i32).to_le_bytes()); // records
    header.extend_from_slice(&(header_len as i16).to_le_bytes()); // header bytes
    header.extend_from_slice(&(record_size as i16).to_le_bytes()); // record bytes
    let mut reserved = [0u8; 20]; // reserved 12..31
    reserved[17] = 0x00; // MDX flag: no memo file
    reserved[18] = 0x00; // language driver: plain UTF-8 (declared by .cpg)
    header.extend_from_slice(&reserved);
    for field in fields {
        let mut descriptor = Vec::with_capacity(32);
        let mut name = vec![0u8; 11];
        let bytes = field.name.as_bytes();
        name[..bytes.len().min(11)].copy_from_slice(&bytes[..bytes.len().min(11)]);
        descriptor.extend_from_slice(&name);
        descriptor.push(b'C');
        descriptor.extend_from_slice(&[0u8; 4]); // field data address
        descriptor.push(field.width.min(254) as u8);
        descriptor.push(0); // decimals
        descriptor.extend_from_slice(&[0u8; 13]);
        descriptor.push(0x0D);
        header.extend_from_slice(&descriptor);
    }
    header.push(0x0D);

    let mut records = Vec::with_capacity(features.len());
    for feature in features {
        let props = feature.get("properties").and_then(Value::as_object);
        let mut record = vec![b' '];
        for field in fields {
            // Look up the original property key that maps to this DBF column.
            let value = props
                .and_then(|props| {
                    // Find which original key maps to this column name.
                    props.iter().find_map(|(k, v)| {
                        let matches = key_to_col.get(k.as_str()).map(|c| c.as_str())
                            == Some(field.name.as_str());
                        if matches {
                            Some(v)
                        } else {
                            None
                        }
                    })
                })
                .map(dbf_value_string)
                .unwrap_or_default();
            let encoded = truncate_utf8(&value, field.width);
            record.extend_from_slice(&encoded);
        }
        records.push(record);
    }
    Ok((header, records))
}

fn dbf_value_string(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Bool(value) => value.to_string(),
        Value::Number(value) => value.to_string(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// Compute the bounding box (min/max X/Y) from all geometry parts.
fn compute_bbox(records: &[Vec<u8>], shape_types: &[i32]) -> [f64; 4] {
    let mut xmin = f64::MAX;
    let mut ymin = f64::MAX;
    let mut xmax = f64::MIN;
    let mut ymax = f64::MIN;
    for (i, record) in records.iter().enumerate() {
        if i >= shape_types.len() {
            break;
        }
        let st = shape_types[i];
        // Payload starts at byte 12 (8-byte record header + 4-byte shape type).
        let Some(payload) = record.get(12..) else {
            continue;
        };
        match st {
            1 if payload.len() >= 16 => {
                // Point: 2 x f64
                let x = f64::from_le_bytes(payload[0..8].try_into().unwrap());
                let y = f64::from_le_bytes(payload[8..16].try_into().unwrap());
                xmin = xmin.min(x);
                ymin = ymin.min(y);
                xmax = xmax.max(x);
                ymax = ymax.max(y);
            }
            3 | 5 if payload.len() >= 44 => {
                // 32-byte bbox, num_parts, num_points, part offsets, then points.
                let num_parts = i32::from_le_bytes(payload[32..36].try_into().unwrap());
                let num_points = i32::from_le_bytes(payload[36..40].try_into().unwrap());
                let point_start = 40 + (num_parts as usize) * 4;
                if payload.len() >= point_start + (num_points as usize) * 16 {
                    for j in 0..num_points as usize {
                        let off = point_start + j * 16;
                        let x = f64::from_le_bytes(payload[off..off + 8].try_into().unwrap());
                        let y = f64::from_le_bytes(payload[off + 8..off + 16].try_into().unwrap());
                        xmin = xmin.min(x);
                        ymin = ymin.min(y);
                        xmax = xmax.max(x);
                        ymax = ymax.max(y);
                    }
                }
            }
            8 if payload.len() >= 40 => {
                let num_points = i32::from_le_bytes(payload[32..36].try_into().unwrap());
                for j in 0..num_points as usize {
                    let off = 36 + j * 16;
                    if off + 16 > payload.len() {
                        break;
                    }
                    let x = f64::from_le_bytes(payload[off..off + 8].try_into().unwrap());
                    let y = f64::from_le_bytes(payload[off + 8..off + 16].try_into().unwrap());
                    xmin = xmin.min(x);
                    ymin = ymin.min(y);
                    xmax = xmax.max(x);
                    ymax = ymax.max(y);
                }
            }
            _ => {}
        }
    }
    if xmin > xmax {
        [0.0, 0.0, 0.0, 0.0]
    } else {
        [xmin, ymin, xmax, ymax]
    }
}

/// Shapefile header: file code, unused, file length (in 16-bit words,
/// big-endian), version, shape type, XY bounding box (f64), ZM bounding box.
/// Total: 100 bytes. No record count field — it is implicit from file length.
fn shp_header(shape_type: i32, file_len_words: u32, bbox: [f64; 4]) -> Vec<u8> {
    let mut header = Vec::with_capacity(100);
    header.extend_from_slice(&9_994_i32.to_be_bytes()); // file code
    header.extend_from_slice(&[0u8; 20]); // unused
    header.extend_from_slice(&file_len_words.to_be_bytes()); // file length in words
    header.extend_from_slice(&1_000_i32.to_le_bytes()); // version
    header.extend_from_slice(&shape_type.to_le_bytes()); // shape type
    header.extend_from_slice(&bbox[0].to_le_bytes()); // Xmin (f64)
    header.extend_from_slice(&bbox[1].to_le_bytes()); // Ymin (f64)
    header.extend_from_slice(&bbox[2].to_le_bytes()); // Xmax (f64)
    header.extend_from_slice(&bbox[3].to_le_bytes()); // Ymax (f64)
    header.extend_from_slice(&0.0f64.to_le_bytes()); // Zmin
    header.extend_from_slice(&0.0f64.to_le_bytes()); // Zmax
    header.extend_from_slice(&0.0f64.to_le_bytes()); // Mmin
    header.extend_from_slice(&0.0f64.to_le_bytes()); // Mmax
    header // 100 bytes total
}
/// Write the shapefile bundle (.shp/.shx/.dbf/.prj/.cpg) atomically as one
/// collision-free stem: ALL companion files are allocated with the same
/// shifted stem, so no companion file of an existing bundle is ever
/// overwritten. Returns the primary `.shp` path and the companion names.
fn write_shapefile_bundle(
    dir: &Path,
    filename: &str,
    features: &[Value],
) -> Result<(PathBuf, Vec<String>, bool), LocalFileError> {
    // First pass: compute geometry parts to detect mixed types.
    let mut geometry_data: Vec<(i32, Vec<u8>)> = Vec::with_capacity(features.len());
    for feature in features {
        let (shape_type, payload) = geometry_parts(feature).ok_or_else(|| {
            LocalFileError::Invalid(
                "features",
                "this geometry cannot be written to a shapefile; use geojson or kml instead".into(),
            )
        })?;
        geometry_data.push((shape_type, payload));
    }
    // ESRI shapefiles have one geometry type per file; reject mixed layers.
    let file_shape_type = geometry_data.first().map(|(t, _)| *t).unwrap_or(0);
    if geometry_data.iter().any(|(t, _)| *t != file_shape_type) {
        return Err(LocalFileError::Invalid(
            "features",
            "a shapefile cannot mix geometry types; export each geometry type separately".into(),
        ));
    }

    // Render every payload before creating the output directory.
    let (fields, key_to_col) = dbf_fields(features);
    let mut shp_records: Vec<Vec<u8>> = Vec::with_capacity(features.len());
    let mut shx_records: Vec<Vec<u8>> = Vec::with_capacity(features.len());
    let mut content_len = 0u32;
    let mut next_offset = 50u32;
    for (index, (shape_type, payload)) in geometry_data.iter().enumerate() {
        let record = shape_record(index as u32 + 1, *shape_type, payload);
        let record_words = (record.len() as u32) / 2;
        let content_words = (record.len() as u32 - 8) / 2;
        content_len = content_len.saturating_add(record_words);
        shx_records.push(record_shx_entry(next_offset, content_words));
        next_offset = next_offset.saturating_add(record_words);
        shp_records.push(record);
    }
    let bbox = compute_bbox(&shp_records, &vec![file_shape_type; shp_records.len()]);
    let shp_file_len = 50 + content_len;
    let mut shp = shp_header(file_shape_type, shp_file_len, bbox);
    for record in &shp_records {
        shp.extend_from_slice(record);
    }
    let shx_file_len = 50 + shx_records.len() as u32 * 4;
    let mut shx = shp_header(file_shape_type, shx_file_len, bbox);
    for record in &shx_records {
        shx.extend_from_slice(record);
    }
    let (dbf_header, dbf_records) = dbf_payload(features, &fields, &key_to_col)?;
    let mut dbf = dbf_header;
    for record in dbf_records {
        dbf.extend_from_slice(&record);
    }
    dbf.push(0x1A);

    // Claim the .shp final name atomically before publishing any companion.
    // The exists() preflight also avoids orphaned companion names; the hard-link
    // claim below is the authoritative allocation when exporters race.
    fs::create_dir_all(dir)?;
    let (requested_stem, _) = split_name(filename);
    let mut claimed = None;
    for index in 0..=MAX_SUFFIX_ATTEMPTS {
        let candidate_stem = if index == 0 {
            requested_stem.clone()
        } else {
            format!("{requested_stem}_{index}")
        };
        if candidate_stem.chars().count() > MAX_FILENAME_CHARS + 16
            || candidate_stem.len() + 4 > MAX_CANDIDATE_FILENAME_BYTES
        {
            break;
        }
        let all_free = ["shp", "shx", "dbf", "prj", "cpg"]
            .into_iter()
            .all(|ext| !dir.join(format!("{candidate_stem}.{ext}")).exists());
        if !all_free {
            continue;
        }
        let primary = dir.join(format!("{candidate_stem}.shp"));
        match write_atomic(dir, &primary, shp.clone()) {
            Ok(()) => {
                claimed = Some((candidate_stem, primary, index > 0));
                break;
            }
            Err(LocalFileError::Io(error)) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    let (stem, primary, renamed) = claimed.ok_or_else(|| {
        LocalFileError::Invalid(
            "filename",
            "too many files with the same name already exist; pick a different file name".into(),
        )
    })?;
    let companion_names: Vec<String> = ["shx", "dbf", "prj", "cpg"]
        .into_iter()
        .map(|ext| format!("{stem}.{ext}"))
        .collect();
    let mut published = vec![primary.clone()];
    for (suffix, payload) in [
        ("shx", shx),
        ("dbf", dbf),
        ("prj", WGS84_PRJ.as_bytes().to_vec()),
        ("cpg", b"UTF-8".to_vec()),
    ] {
        let path = dir.join(format!("{stem}.{suffix}"));
        if let Err(error) = write_atomic(dir, &path, payload) {
            for path in published.into_iter().rev() {
                let _ = fs::remove_file(path);
            }
            return Err(error);
        }
        published.push(path);
    }
    Ok((primary, companion_names, renamed))
}

pub fn export_spatial_vector(
    input: &ExportVectorInput,
    default_root: Option<&str>,
) -> Result<(PathBuf, VectorExport), LocalFileError> {
    if !VECTOR_FORMATS.contains(&input.format.as_str()) {
        return Err(LocalFileError::Invalid(
            "format",
            "unsupported vector format; supported formats are geojson, kml, kmz and shp".into(),
        ));
    }
    validate_vector_export_source_exclusivity(input)?;
    if input.use_working_aoi == Some(true) {
        return Err(LocalFileError::Invalid(
            "use_working_aoi",
            "the host must resolve the bound working_aoi before export; call through the session tool path".into(),
        ));
    }
    if let Some(batch_id) = input.batch_id.as_deref() {
        if batch_id.trim().is_empty() {
            return Err(LocalFileError::Invalid(
                "batch_id",
                "must not be empty; pass the batch id shown in the session workspace".into(),
            ));
        }
        return Err(LocalFileError::Invalid(
            "batch_id",
            "the host must load the frozen batch before export; call through the session tool path"
                .into(),
        ));
    }
    let features = normalize_features(&input.features)?;
    let filename = sanitize_export_filename(&input.filename, &input.format, VECTOR_FORMATS)?;
    let dir = match input.output_dir.as_deref() {
        Some(dir) => resolve_scoped_directory(dir, true)?,
        None => match default_root {
            Some(root) if !root.trim().is_empty() => resolve_scoped_directory(root, true)?,
            _ => {
                return Err(LocalFileError::Invalid(
                    "output_dir",
                    "no export directory is configured and none was given; pass output_dir with an absolute directory you are authorized to write to".into(),
                ))
            }
        },
    };

    if input.format == "shp" {
        // write_shapefile_bundle handles its own atomic writes.
        let (primary, companions, renamed) = write_shapefile_bundle(&dir, &filename, &features)?;
        let metadata = fs::metadata(&primary)?;
        return Ok((
            primary.clone(),
            VectorExport {
                path: primary.to_string_lossy().to_string(),
                filename: primary
                    .file_name()
                    .map(|part| part.to_string_lossy().to_string())
                    .unwrap_or_else(|| filename.clone()),
                format: "shp".to_owned(),
                feature_count: features.len(),
                size_bytes: metadata.len(),
                renamed_from_existing: renamed,
                companion_files: companions,
                skipped_without_geometry_count: 0,
            },
        ));
    }

    let payload = match input.format.as_str() {
        "geojson" => render_geojson(&features)?,
        "kml" => render_kml(&features)?,
        "kmz" => render_kmz(render_kml(&features)?.as_slice())?,
        _ => unreachable!("validated above"),
    };
    fs::create_dir_all(&dir)?;
    let (target, renamed) = write_atomic_unique(&dir, &filename, payload)?;
    let metadata = fs::metadata(&target)?;
    Ok((
        target.clone(),
        VectorExport {
            path: target.to_string_lossy().to_string(),
            filename: target
                .file_name()
                .map(|part| part.to_string_lossy().to_string())
                .unwrap_or_else(|| filename.clone()),
            format: input.format.clone(),
            feature_count: features.len(),
            size_bytes: metadata.len(),
            renamed_from_existing: renamed,
            companion_files: Vec::new(),
            skipped_without_geometry_count: 0,
        },
    ))
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------
// Direct batch export: read a frozen session batch with ZERO LLM copying
// ---------------------------------------------------------------------------

/// Stable column set shared by the filtered frozen batch items, in display
/// order. `fields` (when given) selects and reorders a subset; unknown names are
/// refused so a typo never silently produces an empty column.
pub fn batch_item_columns(
    items: &[&Value],
    fields: Option<&[String]>,
) -> Result<Vec<String>, LocalFileError> {
    let present: Vec<&str> = [
        "scene_id",
        "name",
        "acquisition_datetime",
        "flight_direction",
        "relative_orbit",
        "polarization",
        "beam_mode",
        "processing_level",
        "platform",
        "size_bytes",
    ]
    .iter()
    .filter(|key| {
        items
            .iter()
            .any(|item| item.get(*key).is_some_and(|value| !value.is_null()))
    })
    .copied()
    .collect();
    match fields {
        Some(fields) => {
            let mut columns = Vec::with_capacity(fields.len());
            for field in fields {
                if !present.contains(&field.as_str()) {
                    return Err(LocalFileError::Invalid(
                        "fields",
                        format!("no such column in the batch: {field}; available columns are scene_id, name, acquisition_datetime, flight_direction, relative_orbit, polarization, beam_mode, processing_level, platform, size_bytes"),
                ));
                }
                if !columns.contains(field) {
                    columns.push(field.clone());
                }
            }
            if columns.is_empty() {
                return Err(LocalFileError::Invalid(
                    "fields",
                    "must name at least one column; available columns are scene_id, name, acquisition_datetime, flight_direction, relative_orbit, polarization, beam_mode, processing_level, platform, size_bytes".into(),
                ));
            }
            Ok(columns)
        }
        None => Ok(present.into_iter().map(str::to_owned).collect()),
    }
}

/// One batch item mapped to a table row object keyed by the resolved columns.
fn batch_item_row(item: &Value, columns: &[String]) -> Value {
    let mut row = Map::new();
    for column in columns {
        let value = match column.as_str() {
            // The scene id falls back to the item's display name so a batch
            // without explicit ids still exports readable rows.
            "scene_id" => item
                .get("item_id")
                .or_else(|| item.get("scene_id"))
                .or_else(|| item.get("display_name"))
                .cloned()
                .unwrap_or(Value::Null),
            other => item.get(other).cloned().unwrap_or(Value::Null),
        };
        row.insert(column.clone(), value);
    }
    Value::Object(row)
}

/// Materialize frozen batch items into table rows (objects keyed by the
/// resolved columns); `selected_only` keeps only the items flagged selected.
pub fn batch_table_rows(
    items: &[Value],
    selected_only: bool,
    fields: Option<&[String]>,
) -> Result<(Vec<String>, Vec<Value>), LocalFileError> {
    let mut items: Vec<&Value> = items.iter().collect();
    if selected_only {
        items.retain(|item| item.get("selected").and_then(Value::as_bool) == Some(true));
    }
    if items.is_empty() {
        return Err(LocalFileError::Empty(
            "batch_id",
            "the batch carries no scenes to export; check the batch_id or export without selected_only".into(),
        ));
    }
    let columns = batch_item_columns(&items, fields)?;
    let rows = items
        .iter()
        .map(|item| batch_item_row(item, &columns))
        .collect();
    Ok((columns, rows))
}

fn batch_document_items(
    items: &[Value],
    selected_only: bool,
) -> Result<Vec<&Value>, LocalFileError> {
    let selected: Vec<&Value> = items
        .iter()
        .filter(|item| {
            !selected_only || item.get("selected").and_then(Value::as_bool) == Some(true)
        })
        .collect();
    if selected.is_empty() {
        return Err(LocalFileError::Empty(
            "batch_id",
            "the batch carries no scenes to export; check the batch_id or export without selected_only".into(),
        ));
    }
    Ok(selected)
}

/// Materialize frozen batch items into a Markdown scene list (the default
/// report for write_local_document with batch_id).
pub fn batch_document_content(
    items: &[Value],
    selected_only: bool,
) -> Result<String, LocalFileError> {
    let items = batch_document_items(items, selected_only)?;
    let mut out = String::from("# 景清单\n\n");
    for item in items {
        let scene = item
            .get("item_id")
            .or_else(|| item.get("display_name"))
            .and_then(Value::as_str)
            .unwrap_or("—");
        let acquired = item
            .get("acquisition_datetime")
            .and_then(Value::as_str)
            .unwrap_or("—");
        out.push_str(&format!("- **{scene}**（成像时间 {acquired}）\n"));
    }
    Ok(out)
}

/// Materialize frozen batch items into a GeoJSON FeatureCollection; the
/// scene footprint geometry is carried through when the batch carries one.
/// Scenes without valid geometry are skipped (not fabricated). Returns the
/// FeatureCollection with a `skipped_without_geometry_count` property.
pub fn batch_features(items: &[Value], selected_only: bool) -> Result<Value, LocalFileError> {
    let mut features = Vec::with_capacity(items.len());
    let mut skipped = 0usize;
    for item in items.iter().filter(|item| {
        !selected_only || item.get("selected").and_then(Value::as_bool) == Some(true)
    }) {
        // Only use real geometry from the batch; never fabricate fake footprints.
        let geometry = match item.get("footprint") {
            Some(geo)
                if normalize_features(&json!([{"type": "Feature", "geometry": geo}])).is_ok() =>
            {
                geo.clone()
            }
            _ => {
                skipped += 1;
                continue;
            }
        };
        let mut properties = Map::new();
        if let Some(value) = item.get("item_id").or_else(|| item.get("scene_id")) {
            properties.insert("scene_id".into(), value.clone());
        }
        if let Some(value) = item.get("name").or_else(|| item.get("display_name")) {
            properties.insert("name".into(), value.clone());
        }
        if let Some(value) = item.get("acquisition_datetime") {
            properties.insert("date".into(), value.clone());
        }
        if let Some(value) = item.get("flight_direction") {
            properties.insert("orbit".into(), value.clone());
        }
        features.push(json!({
            "type": "Feature",
            "geometry": geometry,
            "properties": Value::Object(properties),
        }));
    }
    if features.is_empty() {
        return Err(LocalFileError::Empty(
        "batch_id",
        "no scenes in the batch have valid footprint geometry; check the batch_id or export scenes that carry footprint geometry".into(),
    ));
    }
    let mut collection = Map::new();
    collection.insert("type".into(), json!("FeatureCollection"));
    collection.insert("features".into(), Value::Array(features));
    collection.insert("skipped_without_geometry_count".into(), json!(skipped));
    Ok(Value::Object(collection))
}

/// Export a frozen batch straight to a table file (zero LLM copying).
#[allow(
    clippy::too_many_arguments,
    reason = "name, format, sheet, directory, batch items and selection are independent inputs"
)]
pub fn export_local_table_from_batch(
    filename: &str,
    format: &str,
    sheet_name: Option<&str>,
    output_dir: Option<&str>,
    items: &[Value],
    selected_only: bool,
    fields: Option<&[String]>,
    default_root: Option<&str>,
) -> Result<(PathBuf, ExportedFile), LocalFileError> {
    if !TABLE_FORMATS.contains(&format) {
        return Err(LocalFileError::Invalid(
            "format",
            "unsupported table format; supported formats are csv, xlsx, json and md".into(),
        ));
    }
    let (columns, rows) = batch_table_rows(items, selected_only, fields)?;
    write_new_file(
        output_dir,
        filename,
        format,
        TABLE_FORMATS,
        || render_table(format, &columns, &rows, sheet_name),
        default_root,
        rows.len(),
        columns.len(),
    )
}

/// Export a frozen batch straight to a Markdown / text scene list.
pub fn write_local_document_from_batch(
    filename: &str,
    format: &str,
    output_dir: Option<&str>,
    items: &[Value],
    selected_only: bool,
    default_root: Option<&str>,
) -> Result<(PathBuf, ExportedFile), LocalFileError> {
    if !DOCUMENT_FORMATS.contains(&format) {
        return Err(LocalFileError::Invalid(
            "format",
            "unsupported document format; supported formats are md and txt".into(),
        ));
    }
    let document_items = batch_document_items(items, selected_only)?;
    let row_count = document_items.len();
    let content = batch_document_content(items, selected_only)?;
    write_new_file(
        output_dir,
        filename,
        format,
        DOCUMENT_FORMATS,
        || Ok(content.as_bytes().to_vec()),
        default_root,
        row_count,
        0,
    )
}

/// Export a frozen batch straight to a spatial vector file.
pub fn export_spatial_vector_from_batch(
    filename: &str,
    format: &str,
    output_dir: Option<&str>,
    items: &[Value],
    selected_only: bool,
    default_root: Option<&str>,
) -> Result<(PathBuf, VectorExport), LocalFileError> {
    if !VECTOR_FORMATS.contains(&format) {
        return Err(LocalFileError::Invalid(
            "format",
            "unsupported vector format; supported formats are geojson, kml, kmz and shp".into(),
        ));
    }
    let features = batch_features(items, selected_only)?;
    let skipped = features
        .get("skipped_without_geometry_count")
        .and_then(Value::as_u64)
        .unwrap_or(0) as usize;
    let dir = match output_dir {
        Some(dir) => resolve_scoped_directory(dir, true)?,
        None => match default_root {
            Some(root) if !root.trim().is_empty() => resolve_scoped_directory(root, true)?,
            _ => {
                return Err(LocalFileError::Invalid(
                    "output_dir",
                    "no export directory is configured and none was given; pass output_dir with an absolute directory you are authorized to write to".into(),
                ))
            }
        },
    };
    let filename = sanitize_export_filename(filename, format, VECTOR_FORMATS)?;
    let feature_array = features
        .get("features")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            LocalFileError::Invalid(
                "features",
                "the batch materialization produced no feature array".into(),
            )
        })?;
    let feature_array = normalize_features(&Value::Array(feature_array.clone()))?;
    if format == "shp" {
        let (primary, companions, renamed) =
            write_shapefile_bundle(&dir, &filename, &feature_array)?;
        let metadata = fs::metadata(&primary)?;
        return Ok((
            primary.clone(),
            VectorExport {
                path: primary.to_string_lossy().to_string(),
                filename: primary
                    .file_name()
                    .map(|part| part.to_string_lossy().to_string())
                    .unwrap_or_else(|| filename.clone()),
                format: "shp".to_owned(),
                feature_count: feature_array.len(),
                size_bytes: metadata.len(),
                renamed_from_existing: renamed,
                companion_files: companions,
                skipped_without_geometry_count: skipped,
            },
        ));
    }
    let payload = match format {
        "geojson" => render_geojson(&feature_array)?,
        "kml" => render_kml(&feature_array)?,
        "kmz" => render_kmz(render_kml(&feature_array)?.as_slice())?,
        _ => unreachable!("validated above"),
    };
    fs::create_dir_all(&dir)?;
    let (target, renamed) = write_atomic_unique(&dir, &filename, payload)?;
    let metadata = fs::metadata(&target)?;
    Ok((
        target.clone(),
        VectorExport {
            path: target.to_string_lossy().to_string(),
            filename: target
                .file_name()
                .map(|part| part.to_string_lossy().to_string())
                .unwrap_or_else(|| filename.clone()),
            format: format.to_owned(),
            feature_count: feature_array.len(),
            size_bytes: metadata.len(),
            renamed_from_existing: renamed,
            companion_files: Vec::new(),
            skipped_without_geometry_count: skipped,
        },
    ))
}

/// Convert a bound session/workspace `working_aoi` JSON payload into a single
/// lossless GeoJSON `Feature`, preserving every vertex of the underlying
/// geometry plus available AOI metadata properties (`name`, `label`,
/// `area_km2`, `source`, `bbox`).
pub fn working_aoi_to_feature(working_aoi: &Value) -> Result<Value, LocalFileError> {
    if working_aoi.is_null() || working_aoi.get("state").and_then(Value::as_str) == Some("none") {
        return Err(LocalFileError::Invalid(
            "use_working_aoi",
            "no working_aoi is currently bound; set a working AOI first before exporting".into(),
        ));
    }
    let Some(geometry) = crate::aoi::geometry(working_aoi) else {
        return Err(LocalFileError::Invalid(
            "use_working_aoi",
            "no working_aoi geometry is currently bound; set a working AOI first before exporting"
                .into(),
        ));
    };
    let mut props = working_aoi
        .get("properties")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if !props.contains_key("name") {
        if let Some(name) = crate::aoi::name(working_aoi) {
            let trimmed = name.trim();
            if !trimmed.is_empty() {
                props.insert("name".into(), Value::String(trimmed.to_owned()));
            }
        }
    }
    if !props.contains_key("label") {
        let label = working_aoi
            .get("label")
            .and_then(Value::as_str)
            .or_else(|| working_aoi.get("display_name").and_then(Value::as_str))
            .or_else(|| props.get("name").and_then(Value::as_str));
        if let Some(label) = label.map(str::trim).filter(|value| !value.is_empty()) {
            props.insert("label".into(), Value::String(label.to_owned()));
        }
    }
    if !props.contains_key("area_km2") {
        let area = working_aoi
            .get("area_km2")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v > 0.0)
            .map(|v| json!((v * 10.0).round() / 10.0))
            .unwrap_or_else(|| crate::aoi::area_km2(Some(geometry)));
        if !area.is_null() {
            props.insert("area_km2".into(), area);
        }
    }
    if !props.contains_key("source") {
        let source = working_aoi
            .get("source")
            .and_then(Value::as_str)
            .or_else(|| working_aoi.get("admin_code").and_then(Value::as_str));
        if let Some(source) = source.map(str::trim).filter(|value| !value.is_empty()) {
            props.insert("source".into(), Value::String(source.to_owned()));
        }
    }
    if !props.contains_key("bbox") {
        let bbox = working_aoi
            .get("bbox")
            .and_then(Value::as_array)
            .filter(|arr| arr.len() == 4 && arr.iter().all(|v| v.as_f64().is_some()))
            .map(|arr| Value::Array(arr.clone()))
            .unwrap_or_else(|| crate::aoi::bbox(Some(geometry)));
        if !bbox.is_null() {
            props.insert("bbox".into(), bbox);
        }
    }
    Ok(json!({
        "type": "Feature",
        "geometry": Value::Object(geometry.clone()),
        "properties": Value::Object(props),
    }))
}

/// Enforce mutual exclusion across `use_working_aoi`, `batch_id`, and `features`
/// so every host and IPC call site shares a single validation source of truth.
pub fn validate_vector_export_source_exclusivity(
    input: &ExportVectorInput,
) -> Result<(), LocalFileError> {
    let has_features = input.features.is_object() || input.features.is_array();
    let has_batch = input
        .batch_id
        .as_deref()
        .is_some_and(|id| !id.trim().is_empty());
    if input.use_working_aoi == Some(true) {
        if has_batch {
            return Err(LocalFileError::Invalid(
                "use_working_aoi",
                "use_working_aoi and batch_id cannot be given together; use use_working_aoi alone, batch_id alone, or features alone".into(),
            ));
        }
        if has_features {
            return Err(LocalFileError::Invalid(
                "use_working_aoi",
                "use_working_aoi and features cannot be given together; use use_working_aoi alone, batch_id alone, or features alone".into(),
            ));
        }
    }
    check_batch_exclusive(input.batch_id.as_deref(), has_features, "features")?;
    Ok(())
}

/// Validate full `ExportVectorInput` exclusivity before exporting `working_aoi`.
pub fn export_spatial_vector_with_working_aoi(
    input: &ExportVectorInput,
    working_aoi: &Value,
    default_root: Option<&str>,
) -> Result<(PathBuf, VectorExport), LocalFileError> {
    validate_vector_export_source_exclusivity(input)?;
    export_spatial_vector_from_working_aoi(
        &input.filename,
        &input.format,
        input.output_dir.as_deref(),
        working_aoi,
        default_root,
    )
}

/// Export the current session/workspace `working_aoi` straight to GeoJSON, KML,
/// KMZ, or Shapefile without any vertex simplification or LLM copying.
pub fn export_spatial_vector_from_working_aoi(
    filename: &str,
    format: &str,
    output_dir: Option<&str>,
    working_aoi: &Value,
    default_root: Option<&str>,
) -> Result<(PathBuf, VectorExport), LocalFileError> {
    if !VECTOR_FORMATS.contains(&format) {
        return Err(LocalFileError::Invalid(
            "format",
            "unsupported vector format; supported formats are geojson, kml, kmz and shp".into(),
        ));
    }
    let feature = working_aoi_to_feature(working_aoi)?;
    let request = ExportVectorInput {
        filename: filename.to_owned(),
        format: format.to_owned(),
        features: json!({
            "type": "FeatureCollection",
            "features": [feature],
        }),
        output_dir: output_dir.map(str::to_owned),
        batch_id: None,
        selected_only: None,
        use_working_aoi: None,
    };
    export_spatial_vector(&request, default_root)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

    fn unique_dir(name: &str) -> PathBuf {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "eostage-local-files-test-{name}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_fixture(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, bytes).unwrap();
        path
    }

    fn zip_entry(archive: &mut zip::ZipArchive<io::Cursor<Vec<u8>>>, name: &str) -> String {
        let mut buffer = Vec::new();
        archive
            .by_name(name)
            .unwrap()
            .read_to_end(&mut buffer)
            .unwrap();
        String::from_utf8(buffer).unwrap()
    }

    #[test]
    fn debug_render_kml_directly() {
        let features = vec![point_feature("S1A"), polygon_feature("S1B")];
        let out = render_kml(&features).unwrap();
        let text = String::from_utf8(out).unwrap();
        eprintln!(
            "DIRECT contains name={}",
            text.contains("<Placemark><name>S1A</name>")
        );
        if let Some(idx) = text.find("<Placemark>") {
            eprintln!("DIRECT PM[{}]", &text[idx..idx + 90]);
        } else {
            eprintln!(
                "DIRECT no placemark at all; tail=[{}]",
                &text[text.len() - 160..]
            );
        }
    }

    #[test]
    fn rejects_traversal_sensitive_and_relative_paths() {
        for bad in [
            "../etc",
            "/etc/passwd",
            "/usr/share",
            "/bin",
            "/System/Library",
            "/var/../etc",
            "relative/path",
            "",
            "//server/share",
            "/dev/null",
        ] {
            assert!(
                resolve_scoped_directory(bad, false).is_err(),
                "{bad} must be rejected by the sandbox"
            );
        }
        // A normal directory is accepted.
        let dir = unique_dir("sandbox-ok");
        assert!(resolve_scoped_directory(&dir.to_string_lossy(), false).is_ok());
    }

    #[test]
    fn rejects_symlink_escape_and_sensitive_home_dirs() {
        let base = unique_dir("symlink");
        let real = base.join("real");
        fs::create_dir(&real).unwrap();
        // A directory whose last component is a symlink to outside must not
        // resolve to the target: the canonical ancestor check catches it.
        let outside = unique_dir("outside-target");
        let link = base.join("link");
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            symlink(&outside, &link).unwrap();
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::symlink_dir;
            symlink_dir(&outside, &link).unwrap();
        }
        let requested = link.to_string_lossy().to_string();
        assert!(
            resolve_scoped_directory(&requested, false).is_err(),
            "a symlinked directory must not resolve to its target"
        );
        // A symlink *inside* the sandbox to a sensitive location is refused
        // because the resolved path is sensitive.
        let sensitive_link = base.join("escape");
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            symlink("/etc", &sensitive_link).unwrap();
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::symlink_dir;
            symlink_dir("C:\\Windows", &sensitive_link).unwrap();
        }
        assert!(resolve_scoped_directory(&sensitive_link.to_string_lossy(), false).is_err());
        let home = dirs_home();
        if let Some(home) = home {
            for secret in [".ssh", ".aws", ".gnupg"] {
                let path = home.join(secret);
                assert!(resolve_scoped_directory(&path.to_string_lossy(), false).is_err());
            }
            let env_file = home.join(".env");
            assert!(resolve_scoped_directory(&env_file.to_string_lossy(), false).is_err());
        }
    }

    fn dirs_home() -> Option<PathBuf> {
        std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)
    }

    #[test]
    fn hyphenated_acquisition_dates_remain_recognized() {
        let metadata = parse_eo_filename_metadata("S1A_2025-12-10.zip").unwrap();
        assert_eq!(metadata["acquisition_date"], json!("2025-12-10"));
    }

    #[test]
    fn acquisition_dates_do_not_cross_filename_field_boundaries() {
        let metadata =
            parse_eo_filename_metadata("LC08_L2SP_202010_20251210_20251212_02_T1").unwrap();
        assert_eq!(metadata["acquisition_date"], json!("2025-12-10"));
        assert_eq!(metadata["platform"], json!("LC08"));
    }

    #[test]
    fn scan_parses_eo_metadata_duplicates_and_zero_byte_files() {
        let dir = unique_dir("scan");
        write_fixture(
            &dir,
            "S1A_IW_SLC__1SDV_20251215T01_20251215T01_00397_00D5B_01.SAFE",
            b"fake-safe",
        );
        write_fixture(
            &dir,
            "S1B_IW_GRD__1SDV_20251215T02_20251215T02_00410_00E5C_02.SAFE",
            b"fake-safe-2",
        );
        write_fixture(&dir, "LC08_L2SP_20251210_20251210", b"landsat");
        write_fixture(&dir, "S2A_MSIL2A_20251210T100000", b"s2");
        write_fixture(&dir, "notes.txt", b"hello");
        write_fixture(&dir, "empty.csv", b"");

        let summary = scan_local_directory(&ScanDirectoryInput {
            directory: dir.to_string_lossy().to_string(),
            recursive: false,
            max_entries: Some(50),
            extensions: None,
        })
        .unwrap();
        assert_eq!(summary.total_files, 6);
        assert!(summary.total_size_bytes > 0);
        assert_eq!(summary.zero_byte_files, vec!["empty.csv".to_owned()]);
        let mut dates = summary.duplicate_acquisition_dates.clone();
        dates.sort();
        assert_eq!(
            dates,
            vec!["2025-12-10".to_owned(), "2025-12-15".to_owned()]
        );
        assert_eq!(summary.eo_file_count, 5);
        let sentinel = summary
            .entries
            .iter()
            .find(|entry| entry.filename.starts_with("S1A_IW_SLC"))
            .unwrap();
        assert_eq!(sentinel.filename_metadata["platform"], json!("S1A"));
        assert_eq!(sentinel.filename_metadata["product_type"], json!("SLC"));
        assert_eq!(
            sentinel.filename_metadata["acquisition_date"],
            json!("2025-12-15")
        );
        assert!(sentinel.is_eo);
        assert_eq!(sentinel.category, "sentinel1_safe");
        let notes = summary
            .entries
            .iter()
            .find(|entry| entry.filename == "notes.txt")
            .unwrap();
        assert!(!notes.is_eo);
        assert_eq!(notes.filename_metadata["recognized"], json!(false));
        assert!(summary.duplicate_basenames.is_empty());

        // Extension filter narrows the listing.
        let filtered = scan_local_directory(&ScanDirectoryInput {
            directory: dir.to_string_lossy().to_string(),
            recursive: false,
            max_entries: Some(50),
            extensions: Some(vec!["csv".to_owned()]),
        })
        .unwrap();
        assert_eq!(filtered.total_files, 1);
        assert_eq!(filtered.entries[0].filename, "empty.csv");

        // max_entries is capped safely at 500.
        let capped = scan_local_directory(&ScanDirectoryInput {
            directory: dir.to_string_lossy().to_string(),
            recursive: false,
            max_entries: Some(10_000),
            extensions: None,
        })
        .unwrap();
        assert!(!capped.truncated);
    }

    #[test]
    fn scan_reports_safe_directories_as_product_bundles() {
        let dir = unique_dir("scan-safe-bundle");
        let safe = dir.join("S1A_IW_SLC__1SDV_20251215T01_20251215T01_00397_00D5B_01.SAFE");
        fs::create_dir_all(safe.join("measurement")).unwrap();
        write_fixture(&safe, "manifest.safe", b"manifest");
        write_fixture(&safe.join("measurement"), "scene.tiff", b"raster-data");
        for recursive in [false, true] {
            let summary = scan_local_directory(&ScanDirectoryInput {
                directory: dir.to_string_lossy().to_string(),
                recursive,
                max_entries: Some(50),
                extensions: None,
            })
            .unwrap();
            assert_eq!(summary.total_files, 1, "recursive={recursive}");
            assert_eq!(summary.entries.len(), 1, "recursive={recursive}");
            assert_eq!(
                summary.entries[0].filename,
                safe.file_name().unwrap().to_string_lossy()
            );
            assert_eq!(summary.entries[0].category, "sentinel1_safe");
            assert_eq!(summary.entries[0].size_bytes, 19);
            assert_eq!(
                summary.entries[0].filename_metadata["acquisition_date"],
                json!("2025-12-15")
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn shapefile_bundle_size_preserves_dotted_basenames() {
        let dir = unique_dir("shp-dotted-bundle");
        write_fixture(&dir, "scene.v1.shp", b"0123456789");
        write_fixture(&dir, "scene.v1.dbf", b"01234567890123456789");
        write_fixture(&dir, "scene.dbf", b"0123456789012345678901234567890123456789012345678901234567890123456789012345678901234567890123456789");
        assert_eq!(bundle_size(&dir.join("scene.v1.shp")), 30);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn scan_totals_count_shapefile_companion_bytes_once() {
        let dir = unique_dir("scan-shp-total");
        write_fixture(&dir, "scene.shp", b"0123456789");
        write_fixture(&dir, "scene.dbf", b"01234567890123456789");
        let summary = scan_local_directory(&ScanDirectoryInput {
            directory: dir.to_string_lossy().to_string(),
            recursive: false,
            max_entries: Some(50),
            extensions: None,
        })
        .unwrap();
        assert_eq!(summary.total_files, 2);
        assert_eq!(summary.total_size_bytes, 30);
        let shp = summary
            .entries
            .iter()
            .find(|entry| entry.filename == "scene.shp")
            .unwrap();
        assert_eq!(shp.size_bytes, 30);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn scan_recursive_walks_subdirectories() {
        let dir = unique_dir("scan-recursive");
        let sub = dir.join("sub");
        fs::create_dir(&sub).unwrap();
        write_fixture(&sub, "inner.tif", b"raster");
        write_fixture(&dir, "outer.nc", b"netcdf");
        let summary = scan_local_directory(&ScanDirectoryInput {
            directory: dir.to_string_lossy().to_string(),
            recursive: true,
            max_entries: Some(50),
            extensions: None,
        })
        .unwrap();
        assert_eq!(summary.total_files, 2);
        assert!(summary
            .entries
            .iter()
            .any(|e| e.relative_path == "sub/inner.tif"));
    }

    #[test]
    fn recursive_scan_excludes_sensitive_descendants_and_files() {
        let dir = unique_dir("scan-sensitive-descendants");
        fs::create_dir_all(dir.join(".ssh")).unwrap();
        fs::create_dir_all(dir.join(".aws")).unwrap();
        write_fixture(&dir, "scene.tif", b"raster");
        write_fixture(&dir.join(".ssh"), "config", b"secret");
        write_fixture(&dir.join(".aws"), "credentials", b"secret");
        write_fixture(&dir, ".env", b"SECRET=value");
        write_fixture(&dir, "settings.production.env", b"SECRET=value");
        let summary = scan_local_directory(&ScanDirectoryInput {
            directory: dir.to_string_lossy().to_string(),
            recursive: true,
            max_entries: Some(50),
            extensions: None,
        })
        .unwrap();
        assert_eq!(summary.total_files, 1);
        assert_eq!(summary.entries[0].filename, "scene.tif");
        let rendered = serde_json::to_string(&summary).unwrap();
        for protected in ["config", "credentials", ".env", "settings.production.env"] {
            assert!(!rendered.contains(protected), "{rendered}");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn recursive_scan_never_enters_an_in_root_directory_symlink() {
        let dir = unique_dir("scan-link-fence");
        let outside = unique_dir("scan-link-outside");
        write_fixture(&dir, "inside.csv", b"inside");
        write_fixture(&outside, "outside-secret.csv", b"outside");
        fs::create_dir_all(outside.join("child")).unwrap();
        write_fixture(&outside.join("child"), "nested-secret.csv", b"nested");
        let link = dir.join("linked-directory");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        #[cfg(windows)]
        if std::os::windows::fs::symlink_dir(&outside, &link).is_err() {
            let _ = fs::remove_dir_all(&dir);
            let _ = fs::remove_dir_all(&outside);
            return;
        }
        let summary = scan_local_directory(&ScanDirectoryInput {
            directory: dir.to_string_lossy().to_string(),
            recursive: true,
            max_entries: Some(50),
            extensions: None,
        })
        .unwrap();
        let rendered = serde_json::to_string(&summary).unwrap();
        assert_eq!(summary.total_files, 1);
        assert_eq!(summary.entries[0].filename, "inside.csv");
        assert!(!rendered.contains("outside-secret"));
        assert!(!rendered.contains("nested-secret"));
        assert!(!rendered.contains("linked-directory"));
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&outside);
    }

    #[test]
    fn scan_reports_duplicate_basenames() {
        let dir = unique_dir("scan-dupes");
        write_fixture(&dir, "scene.tif", b"a");
        write_fixture(&dir, "scene.zip", b"b");
        let summary = scan_local_directory(&ScanDirectoryInput {
            directory: dir.to_string_lossy().to_string(),
            recursive: false,
            max_entries: Some(50),
            extensions: None,
        })
        .unwrap();
        assert_eq!(summary.duplicate_basenames, vec!["scene".to_owned()]);
    }

    fn table_input(dir: &Path, filename: &str, format: &str) -> ExportTableInput {
        ExportTableInput {
            filename: filename.to_owned(),
            format: format.to_owned(),
            columns: vec!["景号".to_owned(), "日期".to_owned(), "备注".to_owned()],
            rows: vec![
                json!(["S1A_1SDV", "2025-12-15", "正常"]),
                json!(["S1B_1SDV", "2025-12-16", "含,逗号\"引号\""]),
                json!({"景号": "S1C_1SDV", "日期": "2025-12-17", "备注": "换行\n第二行"}),
            ],
            sheet_name: Some("SAR 景".to_owned()),
            output_dir: Some(dir.to_string_lossy().to_string()),
            batch_id: None,
            selected_only: None,
            fields: None,
        }
    }

    #[test]
    fn export_csv_is_rfc4180_with_utf8_bom() {
        let dir = unique_dir("csv");
        let (path, exported) =
            export_local_table(&table_input(&dir, "scenes", "csv"), None).unwrap();
        assert_eq!(path.extension().and_then(|e| e.to_str()), Some("csv"));
        assert!(!exported.renamed_from_existing);
        assert_eq!(exported.row_count, 3);
        assert_eq!(exported.column_count, 3);
        let bytes = fs::read(&path).unwrap();
        assert!(
            bytes.starts_with(&[0xEF, 0xBB, 0xBF]),
            "CSV must carry a UTF-8 BOM"
        );
        let text = String::from_utf8(bytes[3..].to_vec()).unwrap();
        let lines: Vec<&str> = text.split("\r\n").collect();
        assert_eq!(lines[0], "景号,日期,备注");
        assert_eq!(lines[1], "S1A_1SDV,2025-12-15,正常");
        assert_eq!(lines[2], "S1B_1SDV,2025-12-16,\"含,逗号\"\"引号\"\"\"");
        assert_eq!(lines[3], "S1C_1SDV,2025-12-17,\"换行\n第二行\"");
    }

    #[test]
    fn export_collision_auto_suffixes_without_overwriting() {
        let dir = unique_dir("collide");
        let (path, _) = export_local_table(&table_input(&dir, "scenes", "csv"), None).unwrap();
        assert_eq!(
            path.file_name().and_then(|n| n.to_str()),
            Some("scenes.csv")
        );
        let (path2, second) =
            export_local_table(&table_input(&dir, "scenes", "csv"), None).unwrap();
        assert_eq!(
            path2.file_name().and_then(|n| n.to_str()),
            Some("scenes_1.csv")
        );
        assert!(second.renamed_from_existing);
        // The original file is untouched and the second file is complete.
        let original = fs::read(&path).unwrap();
        let again = fs::read(path2).unwrap();
        assert!(!original.is_empty());
        assert!(!again.is_empty());
        let (path3, _) = export_local_table(&table_input(&dir, "scenes", "csv"), None).unwrap();
        assert_eq!(
            path3.file_name().and_then(|n| n.to_str()),
            Some("scenes_2.csv")
        );
    }

    #[test]
    fn export_xlsx_is_a_valid_ooxml_zip() {
        let dir = unique_dir("xlsx");
        let (path, _) = export_local_table(&table_input(&dir, "book", "xlsx"), None).unwrap();
        let bytes = fs::read(&path).unwrap();
        let mut archive = zip::ZipArchive::new(io::Cursor::new(bytes)).unwrap();
        let names: Vec<String> = archive
            .file_names()
            .map(|name| name.unwrap().to_string())
            .collect();
        for expected in [
            "[Content_Types].xml",
            "_rels/.rels",
            "xl/workbook.xml",
            "xl/_rels/workbook.xml.rels",
            "xl/worksheets/sheet1.xml",
        ] {
            assert!(
                names.iter().any(|name| name == expected),
                "missing {expected}"
            );
        }
        let sheet = zip_entry(&mut archive, "xl/worksheets/sheet1.xml");
        assert!(sheet.contains("t=\"inlineStr\""));
        assert!(sheet.contains("景号"));
        assert!(sheet.contains("含,逗号&quot;引号&quot;"));
        assert!(sheet.contains("<row r=\"4\">"));
        let workbook = zip_entry(&mut archive, "xl/workbook.xml");
        assert!(workbook.contains("SAR 景"));
    }

    #[test]
    fn positional_rows_reject_cells_beyond_declared_columns() {
        for format in ["csv", "xlsx", "json", "md"] {
            let error = render_table(
                format,
                &["scene_id".to_owned()],
                &[json!(["S1A", "extra"])],
                None,
            )
            .unwrap_err();
            assert!(
                error.to_string().contains("too many cells"),
                "{format}: {error}"
            );
        }
    }

    #[test]
    fn json_positional_rows_preserve_value_types() {
        let bytes = render_table(
            "json",
            &[
                "cloud_cover".to_owned(),
                "selected".to_owned(),
                "note".to_owned(),
            ],
            &[json!([12.5, true, null])],
            None,
        )
        .unwrap();
        let value: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            value,
            json!([{"cloud_cover": 12.5, "selected": true, "note": null}])
        );
    }

    #[test]
    fn markdown_headers_escape_pipes_and_line_breaks() {
        let bytes = render_table(
            "md",
            &["scene|id".to_owned(), "date\nfield".to_owned()],
            &[json!(["S1A", "2025-12-10"])],
            None,
        )
        .unwrap();
        let markdown = String::from_utf8(bytes).unwrap();
        assert!(markdown.contains("scene\\|id"), "{markdown}");
        assert!(markdown.contains("date<br>field"), "{markdown}");
        assert_eq!(markdown.lines().count(), 3);
    }

    #[test]
    fn markdown_cells_keep_multiline_content_in_one_row() {
        let bytes = render_table(
            "md",
            &["scene_id".to_owned(), "note".to_owned()],
            &[json!(["S1A", "line one\r\nline two"])],
            None,
        )
        .unwrap();
        let markdown = String::from_utf8(bytes).unwrap();
        assert!(markdown.contains("line one<br>line two"), "{markdown}");
        assert_eq!(markdown.lines().count(), 3);
    }

    #[test]
    fn json_object_rows_are_projected_onto_declared_columns() {
        let bytes = render_table(
            "json",
            &["scene_id".to_owned()],
            &[json!({"scene_id": "S1A", "notes": "not requested"})],
            None,
        )
        .unwrap();
        let value: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value, json!([{"scene_id": "S1A"}]));
    }

    #[test]
    fn export_json_and_md_are_clean_utf8() {
        let dir = unique_dir("jsonmd");
        let (path, _) = export_local_table(&table_input(&dir, "data", "json"), None).unwrap();
        let text = String::from_utf8(fs::read(&path).unwrap()).unwrap();
        let parsed: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed["features"], Value::Null);
        assert_eq!(parsed["type"], Value::Null);
        let object = &parsed[0];
        assert_eq!(object["景号"], json!("S1A_1SDV"));
        assert_eq!(object["备注"], json!("正常"));
        assert_eq!(parsed.as_array().unwrap().len(), 3);

        let (path, _) = export_local_table(&table_input(&dir, "data", "md"), None).unwrap();
        let text = String::from_utf8(fs::read(&path).unwrap()).unwrap();
        assert!(text.starts_with("| 景号 | 日期 | 备注 |"));
        assert!(text.contains("| --- | --- | --- |"));
        assert!(text.contains("| S1A_1SDV | 2025-12-15 | 正常 |"));
    }

    #[test]
    fn write_local_document_writes_md_and_txt_atomically() {
        let dir = unique_dir("doc");
        let (path, exported) = write_local_document(
            &WriteDocumentInput {
                filename: "report".to_owned(),
                format: "md".to_owned(),
                content: "# 报告\n\n- 景 S1A\n".to_owned(),
                output_dir: Some(dir.to_string_lossy().to_string()),
                batch_id: None,
                selected_only: None,
            },
            None,
        )
        .unwrap();
        assert_eq!(exported.filename, "report.md");
        assert_eq!(fs::read_to_string(&path).unwrap(), "# 报告\n\n- 景 S1A\n");
        let (path2, _) = write_local_document(
            &WriteDocumentInput {
                filename: "report".to_owned(),
                format: "txt".to_owned(),
                content: "plain".to_owned(),
                output_dir: Some(dir.to_string_lossy().to_string()),
                batch_id: None,
                selected_only: None,
            },
            None,
        )
        .unwrap();
        assert_eq!(path2.extension().and_then(|e| e.to_str()), Some("txt"));
        assert_eq!(fs::read_to_string(&path2).unwrap(), "plain");
        for entry in fs::read_dir(&dir).unwrap() {
            let entry = entry.unwrap();
            assert!(
                !entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".report.md.tmp-"),
                "no temp file may survive a successful export"
            );
        }
    }

    fn point_feature(scene: &str) -> Value {
        json!({
            "type": "Feature",
            "geometry": {"type": "Point", "coordinates": [116.4, 39.9]},
            "properties": {"scene_id": scene, "date": "2025-12-15", "orbit": "ASCENDING", "cloud_cover": "0.0", "label": "景一"}
        })
    }

    fn polygon_feature(scene: &str) -> Value {
        json!({
            "type": "Feature",
            "geometry": {
                "type": "Polygon",
                "coordinates": [[[116.0, 39.0], [117.0, 39.0], [117.0, 40.0], [116.0, 40.0], [116.0, 39.0]]]
            },
            "properties": {"scene_id": scene, "date": "2025-12-16", "orbit": "DESCENDING", "cloud_cover": "10.0", "label": "景二"}
        })
    }

    #[test]
    fn export_geojson_is_rfc7946() {
        let dir = unique_dir("geojson");
        let features = vec![point_feature("S1A"), polygon_feature("S1B")];
        let (path, exported) = export_spatial_vector(
            &ExportVectorInput {
                filename: "footprints".to_owned(),
                format: "geojson".to_owned(),
                features: Value::Array(features.clone()),
                output_dir: Some(dir.to_string_lossy().to_string()),
                batch_id: None,
                selected_only: None,
                use_working_aoi: None,
            },
            None,
        )
        .unwrap();
        assert_eq!(exported.feature_count, 2);
        let text = String::from_utf8(fs::read(&path).unwrap()).unwrap();
        let parsed: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed["type"], json!("FeatureCollection"));
        assert_eq!(parsed["features"].as_array().unwrap().len(), 2);
        assert_eq!(
            parsed["features"][0]["geometry"]["coordinates"],
            json!([116.4, 39.9])
        );
        assert_eq!(parsed["features"][1]["properties"]["label"], json!("景二"));
    }

    #[test]
    fn export_kml_is_valid_ogc_xml() {
        let dir = unique_dir("kml");
        let features = vec![point_feature("S1A"), polygon_feature("S1B")];
        let (path, _) = export_spatial_vector(
            &ExportVectorInput {
                filename: "footprints".to_owned(),
                format: "kml".to_owned(),
                features: Value::Array(features.clone()),
                output_dir: Some(dir.to_string_lossy().to_string()),
                batch_id: None,
                selected_only: None,
                use_working_aoi: None,
            },
            None,
        )
        .unwrap();
        let text = String::from_utf8(fs::read(&path).unwrap()).unwrap();

        assert!(text.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>"));
        assert!(text.contains("<kml xmlns=\"http://www.opengis.net/kml/2.2\">"));
        assert!(text.contains("<Placemark><name>景一</name>"));
        assert!(text.contains("<Point><coordinates>116.4,39.9,0</coordinates></Point>"));
        assert!(text.contains("<Polygon>"));
        assert!(
            text.contains("116.0,39.0")
                && text.contains("117.0,39.0")
                && text.contains("<Polygon>")
                && text.contains("<outerBoundaryIs>")
        );
        assert!(text.contains("<description>scene_id: S1A | date: 2025-12-15"));
    }

    #[test]
    fn export_kmz_is_a_zip_with_doc_kml() {
        let dir = unique_dir("kmz");
        let features = vec![point_feature("S1A")];
        let (path, _) = export_spatial_vector(
            &ExportVectorInput {
                filename: "footprints".to_owned(),
                format: "kmz".to_owned(),
                features: Value::Array(features),
                output_dir: Some(dir.to_string_lossy().to_string()),
                batch_id: None,
                selected_only: None,
                use_working_aoi: None,
            },
            None,
        )
        .unwrap();
        let bytes = fs::read(&path).unwrap();
        let mut archive = zip::ZipArchive::new(io::Cursor::new(bytes)).unwrap();
        let kmz_names: Vec<String> = archive
            .file_names()
            .map(|name| name.unwrap().to_string())
            .collect();
        assert_eq!(kmz_names, vec!["doc.kml"]);
        let kml = zip_entry(&mut archive, "doc.kml");
        assert!(kml.contains("<kml xmlns=\"http://www.opengis.net/kml/2.2\">"));
        assert!(kml.contains("<Point><coordinates>116.4,39.9,0</coordinates></Point>"));
    }

    #[test]
    fn export_shp_writes_a_readable_bundle() {
        let dir = unique_dir("shp");
        let features = vec![polygon_feature("S1A"), polygon_feature("S1B")];
        let (path, exported) = export_spatial_vector(
            &ExportVectorInput {
                filename: "footprints".to_owned(),
                format: "shp".to_owned(),
                features: Value::Array(features.clone()),
                output_dir: Some(dir.to_string_lossy().to_string()),
                batch_id: None,
                selected_only: None,
                use_working_aoi: None,
            },
            None,
        )
        .unwrap();
        assert_eq!(exported.feature_count, 2);
        assert_eq!(exported.format, "shp");
        let stem = path.with_extension("");
        for companion in ["shx", "dbf", "prj", "cpg"] {
            assert!(
                stem.with_extension(companion).exists(),
                "missing .{companion}"
            );
        }
        assert_eq!(
            fs::read_to_string(stem.with_extension("cpg")).unwrap(),
            "UTF-8"
        );
        let prj = fs::read_to_string(stem.with_extension("prj")).unwrap();
        assert!(prj.contains("GEOGCS[\"GCS_WGS_1984\""));
        assert!(prj.contains("SPHEROID[\"WGS_1984\",6378137.0,298.257223563]"));

        // Read the .shp header back: file code, version, shape type, count.
        let shp = fs::read(&path).unwrap();
        assert_eq!(&shp[0..4], &9_994_i32.to_be_bytes());
        assert_eq!(
            u32::from_be_bytes(shp[24..28].try_into().unwrap()) as usize * 2,
            shp.len()
        );
        assert_eq!(&shp[28..32], &1_000_i32.to_le_bytes());
        assert_eq!(&shp[32..36], &5_i32.to_le_bytes());

        // Read the .shx back: record offsets in words.
        let shx = fs::read(stem.with_extension("shx")).unwrap();
        let first_offset = u32::from_be_bytes(shx[100..104].try_into().unwrap());
        assert_eq!(first_offset, 50, "first record starts at word 50");

        // Read the .dbf back: header, field names, one UTF-8 record per feature.
        let dbf = fs::read(stem.with_extension("dbf")).unwrap();
        assert_eq!(dbf[0], 0x03);
        let record_count = i32::from_le_bytes(dbf[4..8].try_into().unwrap()) as usize;
        assert_eq!(record_count, 2);
        let header_len = i16::from_le_bytes(dbf[8..10].try_into().unwrap()) as usize;
        let record_size = i16::from_le_bytes(dbf[10..12].try_into().unwrap()) as usize;
        let mut names = Vec::new();
        let mut offset = 32;
        while offset < header_len - 1 {
            let raw = &dbf[offset..offset + 11];
            let end = raw.iter().position(|b| *b == 0).unwrap_or(11);
            names.push(String::from_utf8(raw[..end].to_vec()).unwrap());
            offset += 32;
        }
        assert!(
            names.contains(&"scene_id".to_owned()),
            "field names: {names:?}"
        );
        let first_record = &dbf[header_len..header_len + record_size];
        assert_eq!(first_record[0], b' ');
        let scene_field = names.iter().position(|n| n == "scene_id").unwrap();
        let width = 254;
        let cell = String::from_utf8(
            first_record[1 + scene_field * width..1 + scene_field * width + width].to_vec(),
        )
        .unwrap();
        assert!(
            cell.trim().contains("S1A"),
            "first record carries the scene id: {cell:?}"
        );
    }

    #[test]
    fn export_shp_bundle_never_overwrites_a_companion() {
        let dir = unique_dir("shp-collide");
        // An existing shapefile bundle must shift the whole stem, not clobber companions.
        let existing = dir.join("footprints");
        fs::create_dir(&existing).unwrap();
        fs::write(existing.join("footprints.shp"), b"old").unwrap();
        fs::write(existing.join("footprints.shx"), b"old").unwrap();
        fs::write(existing.join("footprints.dbf"), b"old").unwrap();
        fs::write(existing.join("footprints.prj"), b"old").unwrap();
        fs::write(existing.join("footprints.cpg"), b"old").unwrap();
        let features = vec![point_feature("S1A")];
        let (path, _) = export_spatial_vector(
            &ExportVectorInput {
                filename: "footprints".to_owned(),
                format: "shp".to_owned(),
                features: Value::Array(features),
                output_dir: Some(dir.to_string_lossy().to_string()),
                batch_id: None,
                selected_only: None,
                use_working_aoi: None,
            },
            None,
        )
        .unwrap();
        assert_ne!(
            path.parent().unwrap().file_name().and_then(|n| n.to_str()),
            Some("footprints")
        );
        assert_eq!(fs::read(existing.join("footprints.dbf")).unwrap(), b"old");
    }

    #[test]
    fn vector_export_rejects_bad_geometry_and_empty_features() {
        let dir = unique_dir("vector-bad");
        for features in [
            json!([]),
            json!({"type": "FeatureCollection"}),
            json!([{"type": "Feature", "geometry": {"type": "Circle", "coordinates": [1, 2]}}]),
            json!([{"type": "Feature", "geometry": {"type": "Point", "coordinates": [1]}}]),
        ] {
            let error = export_spatial_vector(
                &ExportVectorInput {
                    filename: "bad".to_owned(),
                    format: "geojson".to_owned(),
                    features,
                    output_dir: Some(dir.to_string_lossy().to_string()),
                    batch_id: None,
                    selected_only: None,
                    use_working_aoi: None,
                },
                None,
            )
            .unwrap_err();
            assert!(matches!(
                error,
                LocalFileError::Invalid(_, _) | LocalFileError::Empty(_, _)
            ));
        }
    }

    #[test]
    fn filenames_are_sanitized_and_bound_to_the_format() {
        assert_eq!(
            sanitize_export_filename("scenes 汇总", "csv", TABLE_FORMATS).unwrap(),
            "scenes 汇总.csv"
        );
        for bad in ["../escape", "a/b", "", "  ", "..", ".env"] {
            assert!(
                sanitize_export_filename(bad, "csv", TABLE_FORMATS).is_err(),
                "{bad}"
            );
        }
        assert!(sanitize_export_filename("scenes", "csv", TABLE_FORMATS).unwrap() == "scenes.csv");
    }

    #[test]
    fn exports_without_a_directory_refuse_clearly() {
        let error = export_local_table(
            &ExportTableInput {
                filename: "x".to_owned(),
                format: "csv".to_owned(),
                columns: vec!["a".to_owned()],
                rows: vec![json!(["1"])],
                sheet_name: None,
                output_dir: None,
                batch_id: None,
                selected_only: None,
                fields: None,
            },
            None,
        )
        .unwrap_err();
        assert!(matches!(error, LocalFileError::Invalid(_, _)));
        let error = write_local_document(
            &WriteDocumentInput {
                filename: "x".to_owned(),
                format: "md".to_owned(),
                content: "hi".to_owned(),
                output_dir: None,
                batch_id: None,
                selected_only: None,
            },
            None,
        )
        .unwrap_err();
        assert!(matches!(error, LocalFileError::Invalid(_, _)));
    }

    #[test]
    fn scan_rejects_a_missing_directory() {
        let missing = unique_dir("missing-scan");
        let missing = missing.join("nope");
        let error = scan_local_directory(&ScanDirectoryInput {
            directory: missing.to_string_lossy().to_string(),
            recursive: false,
            max_entries: Some(10),
            extensions: None,
        })
        .unwrap_err();
        assert!(matches!(error, LocalFileError::Empty(_, _)));
    }

    #[test]
    fn export_250_scene_batch_directly_without_llm_copying() {
        let dir = unique_dir("batch250");
        let items: Vec<Value> = (0..250)
            .map(|index| {
                json!({
                    "item_id": format!("S1A_IW_SLC__{index:06}"),
                    "scene_id": format!("S1A_IW_SLC__{index:06}"),
                    "name": format!("景 {index}"),
                    "acquisition_datetime": "2025-12-15T00:00:00Z",
                    "flight_direction": "ASCENDING",
                    "relative_orbit": 100 + index,
                    "polarization": "VV VH",
                    "processing_level": "SLC",
                    "size_bytes": 1024 + index as u64,
                    "selected": index % 2 == 0,
                    "footprint": json!({"type": "Polygon", "coordinates": [[[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0], [0.0, 0.0]]]}),
                })
            })
            .collect();

        // CSV: exact 250 rows, no LLM copying involved.
        let (path, exported) = export_local_table_from_batch(
            "batch_scenes",
            "csv",
            None,
            Some(&dir.to_string_lossy()),
            &items,
            false,
            None,
            None,
        )
        .unwrap();
        assert_eq!(exported.row_count, 250);
        assert_eq!(exported.column_count, 8);
        let text = String::from_utf8(fs::read(&path).unwrap()).unwrap();
        let lines: Vec<&str> = text
            .split("\r\n")
            .skip(1)
            .filter(|l| !l.is_empty())
            .collect();
        assert_eq!(lines.len(), 250, "CSV must carry exactly 250 data rows");

        // XLSX: same facts inside a valid workbook.
        let (_p, exported) = export_local_table_from_batch(
            "batch_scenes",
            "xlsx",
            None,
            Some(&dir.to_string_lossy()),
            &items,
            false,
            None,
            None,
        )
        .unwrap();
        assert_eq!(exported.row_count, 250);

        // MD: 250 bullet-free table rows.
        let (_p, exported) = export_local_table_from_batch(
            "batch_scenes",
            "md",
            None,
            Some(&dir.to_string_lossy()),
            &items,
            false,
            None,
            None,
        )
        .unwrap();
        assert_eq!(exported.row_count, 250);
        let md = String::from_utf8(fs::read(_p).unwrap()).unwrap();
        assert_eq!(md.lines().count(), 252, "header + separator + 250 rows");

        // JSON round-trips 250 objects.
        let (_p, exported) = export_local_table_from_batch(
            "batch_scenes",
            "json",
            None,
            Some(&dir.to_string_lossy()),
            &items,
            false,
            None,
            None,
        )
        .unwrap();
        assert_eq!(exported.row_count, 250);
        let parsed: Value = serde_json::from_slice(&fs::read(_p).unwrap()).unwrap();
        assert_eq!(parsed.as_array().unwrap().len(), 250);

        // GeoJSON: exact 250 features.
        let (_p, exported) = export_spatial_vector_from_batch(
            "batch_footprints",
            "geojson",
            Some(&dir.to_string_lossy()),
            &items,
            false,
            None,
        )
        .unwrap();
        assert_eq!(exported.feature_count, 250);
        let parsed: Value = serde_json::from_slice(&fs::read(_p).unwrap()).unwrap();
        assert_eq!(parsed["features"].as_array().unwrap().len(), 250);

        // KML: 250 placemarks.
        let (_p, exported) = export_spatial_vector_from_batch(
            "batch_footprints",
            "kml",
            Some(&dir.to_string_lossy()),
            &items,
            false,
            None,
        )
        .unwrap();
        assert_eq!(exported.feature_count, 250);
        let kml = String::from_utf8(fs::read(_p).unwrap()).unwrap();
        assert_eq!(kml.matches("<Placemark>").count(), 250);

        // Shapefile bundle: 250 records readable back.
        let (path, exported) = export_spatial_vector_from_batch(
            "batch_footprints",
            "shp",
            Some(&dir.to_string_lossy()),
            &items,
            false,
            None,
        )
        .unwrap();
        assert_eq!(exported.feature_count, 250);
        let stem = path.with_extension("");
        let shp = fs::read(&path).unwrap();
        let shx = fs::read(stem.with_extension("shx")).unwrap();
        let dbf = fs::read(stem.with_extension("dbf")).unwrap();
        assert_eq!(
            shp.len(),
            u32::from_be_bytes(shp[24..28].try_into().unwrap()) as usize * 2
        );
        assert_eq!(
            shx.len(),
            u32::from_be_bytes(shx[24..28].try_into().unwrap()) as usize * 2
        );
        assert_eq!(&shx[32..36], &5i32.to_le_bytes());
        assert_eq!(i32::from_le_bytes(dbf[4..8].try_into().unwrap()), 250);
    }

    #[test]
    fn batch_export_respects_fields_and_selected_only() {
        let dir = unique_dir("batch-filter");
        let footprint = json!({"type": "Polygon", "coordinates": [[[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0], [0.0, 0.0]]]});
        let items: Vec<Value> = (0..12)
            .map(|index| {
                json!({
                    "item_id": format!("S{index}"),
                    "scene_id": format!("S{index}"),
                    "name": format!("景 {index}"),
                    "acquisition_datetime": "2025-12-15T00:00:00Z",
                    "flight_direction": "ASCENDING",
                    "relative_orbit": 100 + index,
                    "selected": index % 2 == 0,
                    "footprint": footprint
                })
            })
            .collect();
        let fields = vec!["scene_id".to_owned(), "relative_orbit".to_owned()];
        let (columns, rows) = batch_table_rows(&items, false, Some(&fields)).unwrap();
        assert_eq!(columns, fields);
        assert_eq!(rows.len(), 12);
        let (columns, rows) = batch_table_rows(&items, true, Some(&fields)).unwrap();
        assert_eq!(rows.len(), 6, "selected_only keeps the flagged scenes");
        assert_eq!(columns, fields);

        // selected_only document + vector
        let (_p, document) = write_local_document_from_batch(
            "sel-scenes",
            "md",
            Some(&dir.to_string_lossy()),
            &items,
            true,
            None,
        )
        .unwrap();
        let (_p, exported) = export_spatial_vector_from_batch(
            "sel-footprints",
            "geojson",
            Some(&dir.to_string_lossy()),
            &items,
            true,
            None,
        )
        .unwrap();
        assert_eq!(
            document.row_count, 6,
            "document metadata counts the filtered scenes"
        );
        assert_eq!(exported.feature_count, 6);

        // Unknown fields are refused, not silently empty.
        assert!(batch_table_rows(&items, false, Some(&["bogus".to_owned()])).is_err());
        // An empty batch is refused.
        assert!(batch_table_rows(&[], false, None).is_err());
        assert!(batch_document_content(&[], false).is_err());
        assert!(batch_features(&[], false).is_err());
    }

    #[test]
    fn batch_columns_cover_heterogeneous_scenes_and_requested_late_fields() {
        let items = vec![
            json!({"item_id": "S1A", "scene_id": "S1A", "name": "first"}),
            json!({"item_id": "S1B", "scene_id": "S1B", "name": "second", "acquisition_datetime": "2025-12-15T00:00:00Z", "polarization": "VV"}),
        ];
        let (columns, rows) = batch_table_rows(&items, false, None).unwrap();
        assert_eq!(
            columns,
            vec!["scene_id", "name", "acquisition_datetime", "polarization"]
        );
        assert!(rows[0]
            .get("acquisition_datetime")
            .is_some_and(Value::is_null));
        assert_eq!(rows[1]["acquisition_datetime"], "2025-12-15T00:00:00Z");
        let (columns, rows) =
            batch_table_rows(&items, false, Some(&["polarization".to_owned()])).unwrap();
        assert_eq!(columns, vec!["polarization"]);
        assert!(rows[0]["polarization"].is_null());
        assert_eq!(rows[1]["polarization"], "VV");
    }

    // ---- Major 8: XLSX column lettering (0-based) ----

    #[test]
    fn xlsx_column_lettering_is_zero_based() {
        let dir = unique_dir("xlsx-cols");
        // 30 columns to verify A..Z, AA..AD.
        let columns: Vec<String> = (0..30).map(|i| format!("col{i}")).collect();
        let rows = vec![json!([
            "v0", "v1", "v2", "v3", "v4", "v5", "v6", "v7", "v8", "v9", "v10", "v11", "v12", "v13",
            "v14", "v15", "v16", "v17", "v18", "v19", "v20", "v21", "v22", "v23", "v24", "v25",
            "v26", "v27", "v28", "v29"
        ])];
        let (_p, _e) = export_local_table(
            &ExportTableInput {
                filename: "cols".to_owned(),
                format: "xlsx".to_owned(),
                columns,
                rows,
                sheet_name: None,
                output_dir: Some(dir.to_string_lossy().to_string()),
                batch_id: None,
                selected_only: None,
                fields: None,
            },
            None,
        )
        .unwrap();
        // Verify column letters in the sheet XML: col0->A, col25->Z, col26->AA.
        // Parse the xlsx zip and check sheet1.xml.
        let bytes = fs::read(dir.join("cols.xlsx")).unwrap();
        let mut archive = zip::ZipArchive::new(io::Cursor::new(bytes)).unwrap();
        let sheet = zip_entry(&mut archive, "xl/worksheets/sheet1.xml");
        assert!(sheet.contains("r=\"A1\""), "col0 must be A1");
        assert!(sheet.contains("r=\"Z1\""), "col25 must be Z1");
        assert!(sheet.contains("r=\"AA1\""), "col26 must be AA1");
        assert!(sheet.contains("r=\"AD1\""), "col29 must be AD1");
        // Verify no B1 (col1 should be B1, not skipped).
        assert!(sheet.contains("r=\"B1\""), "col1 must be B1");
    }

    // ---- Major 2: SHP round-trip through insar-gis parser ----

    #[test]
    fn shp_round_trip_through_insar_gis_parser() {
        let dir = unique_dir("shp-roundtrip");
        // insar-gis parser only supports Polygon shapefiles; use Polygon only.
        let features = vec![
            json!({
                "type": "Feature",
                "geometry": {
                    "type": "Polygon",
                    "coordinates": [[[116.0, 39.0], [117.0, 39.0], [117.0, 40.0], [116.0, 40.0], [116.0, 39.0]]]
                },
                "properties": {"scene_id": "S1A", "name": "景一"}
            }),
            json!({
                "type": "Feature",
                "geometry": {
                    "type": "Polygon",
                    "coordinates": [[[115.0, 38.0], [116.0, 38.0], [116.0, 39.0], [115.0, 39.0], [115.0, 38.0]]]
                },
                "properties": {"scene_id": "S1B", "name": "景二"}
            }),
        ];
        let (path, _exported) = export_spatial_vector(
            &ExportVectorInput {
                filename: "footprints".to_owned(),
                format: "shp".to_owned(),
                features: Value::Array(features.clone()),
                output_dir: Some(dir.to_string_lossy().to_string()),
                batch_id: None,
                selected_only: None,
                use_working_aoi: None,
            },
            None,
        )
        .unwrap();
        // Read back through insar-gis's Shapefile parser.
        let shp_bytes = fs::read(&path).unwrap();
        let stem = path.with_extension("");
        let dbf_bytes = fs::read(stem.with_extension("dbf")).unwrap();
        let shx_bytes = fs::read(stem.with_extension("shx")).unwrap();
        let prj_bytes = fs::read(stem.with_extension("prj")).unwrap();
        let bundle: Vec<(String, Vec<u8>)> = vec![
            ("footprints.shp".to_owned(), shp_bytes.clone()),
            ("footprints.shx".to_owned(), shx_bytes),
            ("footprints.dbf".to_owned(), dbf_bytes.clone()),
            ("footprints.prj".to_owned(), prj_bytes.clone()),
        ];
        let parsed = insar_gis::import_vector("footprints.shp", &shp_bytes, &bundle)
            .expect("exported Shapefile must parse through insar_gis::import_vector");
        assert_eq!(parsed["features"].as_array().unwrap().len(), 2);
        assert_eq!(parsed["features"][0]["properties"]["scene_id"], "S1A");
        assert_eq!(
            parsed["geojson"]["features"][1]["geometry"]["type"],
            "Polygon"
        );
        // Verify SHP header manually: file code 9994, version 1000, shape type 5.
        assert_eq!(&shp_bytes[0..4], &9_994_i32.to_be_bytes(), "file code");
        assert_eq!(
            u32::from_be_bytes(shp_bytes[24..28].try_into().unwrap()) as usize * 2,
            shp_bytes.len(),
            "file length"
        );
        assert_eq!(&shp_bytes[28..32], &1_000_i32.to_le_bytes(), "version");
        assert_eq!(
            &shp_bytes[32..36],
            &5_i32.to_le_bytes(),
            "shape type is Polygon"
        );
        // Verify first record: record number 1, shape type 5.
        let rec_num = u32::from_be_bytes(shp_bytes[100..104].try_into().unwrap());
        assert_eq!(rec_num, 1, "first record number");
        let rec_type = i32::from_le_bytes(shp_bytes[108..112].try_into().unwrap());
        assert_eq!(rec_type, 5, "first record shape type is Polygon");
        // Verify DBF has two records.
        assert_eq!(dbf_bytes[0], 0x03, "dBase III+ version");
        let record_count = i32::from_le_bytes(dbf_bytes[4..8].try_into().unwrap());
        assert_eq!(record_count, 2, "two records");
        // Verify .prj is WGS84.
        let prj = String::from_utf8(prj_bytes).unwrap();
        assert!(prj.contains("GCS_WGS_1984"), "must be WGS84");
    }

    // ---- Major 5: KML round-trip through insar-gis parser ----

    #[test]
    fn kml_round_trip_through_insar_gis_parser() {
        let dir = unique_dir("kml-roundtrip");
        let features = vec![json!({
            "type": "Feature",
            "geometry": {
                "type": "Polygon",
                "coordinates": [[[116.0, 39.0], [117.0, 39.0], [117.0, 40.0], [116.0, 40.0], [116.0, 39.0]]]
            },
            "properties": {"name": "景一"}
        })];
        let (path, _e) = export_spatial_vector(
            &ExportVectorInput {
                filename: "footprints".to_owned(),
                format: "kml".to_owned(),
                features: Value::Array(features.clone()),
                output_dir: Some(dir.to_string_lossy().to_string()),
                batch_id: None,
                selected_only: None,
                use_working_aoi: None,
            },
            None,
        )
        .unwrap();
        let kml_bytes = fs::read(&path).unwrap();
        let parsed = insar_gis::import_vector("footprints.kml", &kml_bytes, &[])
            .expect("KML must round-trip through insar-gis parser");
        let parsed_features = parsed["features"].as_array().unwrap();
        assert_eq!(parsed_features.len(), 1);
        // KML parser extracts features; verify at least one exists.
        assert!(!parsed_features.is_empty());
    }

    // ---- Major 3: DBF field collision + UTF-8 truncation ----

    #[test]
    fn dbf_field_collision_and_utf8_truncation() {
        let features = vec![json!({
            "type": "Feature",
            "geometry": {"type": "Point", "coordinates": [0.0, 0.0]},
            "properties": {
                "scene_id": "S1A",
                "very_long_property_name_a": "A",
                "very_long_property_name_b": "B",
                "中文属性键": "景一",
                "中文属性键": "景二",
            }
        })];
        let (fields, key_to_col) = dbf_fields(&features);
        assert_eq!(fields.len(), 4);
        let (empty_fields, _) = dbf_fields(&[json!({"type": "Feature"})]);
        assert_eq!(empty_fields[0].name, "fid");
        // Long colliding names must be deduplicated.
        let col_a = key_to_col.get("very_long_property_name_a").unwrap();
        let col_b = key_to_col.get("very_long_property_name_b").unwrap();
        assert_ne!(col_a, col_b, "colliding 10-char names must be deduplicated");
        // Chinese keys must map to distinct columns.
        let col_cn1 = key_to_col.get("中文属性键").unwrap();
        assert_eq!(col_cn1, "f3");
        // Verify UTF-8 truncation is on char boundaries.
        let cell = truncate_utf8("景一景二景三景四景五", 9);
        let text = String::from_utf8(cell.clone()).unwrap();
        assert_eq!(text.trim(), "景一景");
        // Verify the cell is valid UTF-8 (never mid-codepoint).
        assert!(String::from_utf8(cell).is_ok());
    }

    // ---- Major 4: Bundle collision ----

    #[test]
    fn bundle_collision_writes_all_companions_to_shifted_stem() {
        let dir = unique_dir("bundle-collision");
        // Create an existing bundle with all companions.
        let stem = "footprints";
        for ext in ["shp", "shx", "dbf", "prj", "cpg"] {
            fs::write(dir.join(format!("{stem}.{ext}")), b"original").unwrap();
        }
        // Export a new bundle — it must shift to _1 and NOT overwrite originals.
        let features = vec![json!({
            "type": "Feature",
            "geometry": {"type": "Point", "coordinates": [1.0, 2.0]},
            "properties": {"scene_id": "S1A"}
        })];
        let (path, _e) = export_spatial_vector(
            &ExportVectorInput {
                filename: "footprints".to_owned(),
                format: "shp".to_owned(),
                features: Value::Array(features),
                output_dir: Some(dir.to_string_lossy().to_string()),
                batch_id: None,
                selected_only: None,
                use_working_aoi: None,
            },
            None,
        )
        .unwrap();
        // The new bundle must be at footprints_1.shp.
        assert!(path.ends_with("footprints_1.shp"), "must shift to _1 stem");
        // Original bundle companions must be intact.
        assert_eq!(fs::read(dir.join("footprints.shp")).unwrap(), b"original");
        assert_eq!(fs::read(dir.join("footprints.dbf")).unwrap(), b"original");
        assert_eq!(fs::read(dir.join("footprints.prj")).unwrap(), b"original");
        // New bundle companions must exist at _1 stem.
        let stem1 = path.with_extension("");
        assert!(stem1.with_extension("dbf").exists());
        assert!(stem1.with_extension("prj").exists());
        assert!(stem1.with_extension("cpg").exists());
    }

    // ---- Major 6: No fabricated footprints ----

    #[test]
    fn batch_features_use_the_loader_name_field() {
        let collection = batch_features(
            &[json!({
                "item_id": "S1A",
                "name": "Product display name",
                "footprint": {"type": "Point", "coordinates": [120.0, 30.0]}
            })],
            false,
        )
        .unwrap();
        assert_eq!(
            collection["features"][0]["properties"]["name"],
            json!("Product display name")
        );
    }

    #[test]
    fn batch_features_skips_without_valid_geometry() {
        let items = vec![
            json!({"item_id": "S1A", "footprint": {"type": "Polygon", "coordinates": [[[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0], [0.0, 0.0]]]}}),
            json!({"item_id": "S1B"}), // no footprint — must be skipped
            json!({"item_id": "S1C", "footprint": {"type": "Polygon", "coordinates": [[[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0], [0.0, 0.0]]]}}),
        ];
        let result = batch_features(&items, false).unwrap();
        assert_eq!(result["skipped_without_geometry_count"], json!(1));
        let features = result["features"].as_array().unwrap();
        assert_eq!(features.len(), 2);
        // Zero valid geometry → error.
        let bad = vec![json!({"item_id": "S1A"})];
        assert!(batch_features(&bad, false).is_err());
    }

    // ---- Minor 9: XML control char stripping ----

    #[test]
    fn xml_escape_strips_forbidden_control_chars() {
        // 0x01 is forbidden in XML 1.0 — must be stripped, not emitted as a ref.
        let result = xml_escape("a\u{01}b");
        assert_eq!(result, "ab");
        assert!(
            !result.contains("&#x"),
            "must not emit char refs for control chars"
        );
        // Tab, LF, CR are allowed.
        assert_eq!(xml_escape("a\tb\nc\rd"), "a\tb\nc\rd");
    }

    // ---- Minor 13: CSV formula injection ----

    #[test]
    fn macos_library_roots_are_sensitive_at_exact_paths() {
        for path in [
            "/Users/alice/Library/Keychains",
            "/Users/alice/Library/Keychains/login.keychain-db",
            "/Users/alice/Library/Application Support",
            "/Users/alice/Library/Application Support/EOStage/store.sqlite3",
            "/private/etc/ssh",
        ] {
            assert!(sensitive_reason(Path::new(path)).is_some(), "{path}");
        }
    }

    #[test]
    fn dbf_long_chinese_text_stays_valid_utf8_and_preserves_scalars() {
        let dir = unique_dir("dbf-chinese");
        let text = "遥感影像".repeat(100);
        let (path, _) = export_spatial_vector(
            &ExportVectorInput {
                filename: "attributes".into(),
                format: "shp".into(),
                features: json!([{"type": "Feature", "geometry": {"type": "Polygon", "coordinates":
                    [[[0.0,0.0],[1.0,0.0],[1.0,1.0],[0.0,0.0]]]},
                    "properties": {"name": text, "relative_orbit": 42, "selected": true}}]),
                output_dir: Some(dir.to_string_lossy().into()),
                batch_id: None,
                selected_only: None,
                use_working_aoi: None,
            },
            None,
        )
        .unwrap();
        let dbf = fs::read(path.with_extension("dbf")).unwrap();
        let shp = fs::read(&path).unwrap();
        let parsed =
            insar_gis::import_vector("attributes.shp", &shp, &[("attributes.dbf".into(), dbf)])
                .unwrap();
        let properties = &parsed["features"][0]["properties"];
        let name = properties["name"].as_str().unwrap();
        assert!(name.chars().count() >= 80 && name.chars().count() < 100);
        assert_eq!(properties["relative_o"], "42");
        assert_eq!(properties["selected"], "true");
        let raw = truncate_utf8(&"景".repeat(100), 254);
        assert_eq!(raw.len(), 254);
        assert!(String::from_utf8(raw).is_ok());
    }

    #[test]
    fn shapefile_rejects_mixed_types_and_writes_multipart_layouts() {
        let mixed = json!([point_feature("A"), polygon_feature("B")]);
        assert!(normalize_features(&mixed).is_ok());
        let dir = unique_dir("shp-mixed");
        let error = export_spatial_vector(
            &ExportVectorInput {
                filename: "mixed".into(),
                format: "shp".into(),
                features: mixed,
                output_dir: Some(dir.to_string_lossy().into()),
                batch_id: None,
                selected_only: None,
                use_working_aoi: None,
            },
            None,
        )
        .unwrap_err();
        assert!(error.to_string().contains("cannot mix geometry types"));
        let (shape_type, payload) = geometry_parts(&json!({"geometry": {"type": "MultiPolygon",
            "coordinates": [[[[0.0,0.0],[2.0,0.0],[2.0,2.0],[0.0,0.0]]],
                [[[3.0,3.0],[4.0,3.0],[4.0,4.0],[3.0,3.0]]]]}}))
        .unwrap();
        assert_eq!(shape_type, 5);
        assert_eq!(i32::from_le_bytes(payload[32..36].try_into().unwrap()), 2);
        assert_eq!(i32::from_le_bytes(payload[36..40].try_into().unwrap()), 8);
        assert_eq!(i32::from_le_bytes(payload[40..44].try_into().unwrap()), 0);
        assert_eq!(i32::from_le_bytes(payload[44..48].try_into().unwrap()), 4);
        assert_eq!(f64::from_le_bytes(payload[48..56].try_into().unwrap()), 0.0);
        let (shape_type, payload) = geometry_parts(&json!({"geometry": {"type": "MultiPoint",
            "coordinates": [[116.4,39.0],[117.5,40.0]]}}))
        .unwrap();
        assert_eq!(shape_type, 8);
        assert_eq!(i32::from_le_bytes(payload[32..36].try_into().unwrap()), 2);
        assert_eq!(
            f64::from_le_bytes(payload[36..44].try_into().unwrap()),
            116.4
        );
        let first = shape_record(7, shape_type, &payload);
        assert_eq!(&first[..4], &7u32.to_be_bytes());
        assert_eq!(
            u32::from_be_bytes(first[4..8].try_into().unwrap()) as usize * 2,
            first.len() - 8
        );
    }

    #[test]
    fn shapefile_headers_use_geometry_bounds_not_shape_type_bytes() {
        let dir = unique_dir("shp-point-bounds");
        let (path, _) = export_spatial_vector(
            &ExportVectorInput {
                filename: "point".into(),
                format: "shp".into(),
                features: json!([{"type": "Feature", "geometry": {"type": "Point", "coordinates": [120.0, 30.0]}}]),
                output_dir: Some(dir.to_string_lossy().into()),
                batch_id: None,
                selected_only: None,
                use_working_aoi: None,
            },
            None,
        )
        .unwrap();
        for extension in ["shp", "shx"] {
            let bytes = fs::read(path.with_extension(extension)).unwrap();
            let bounds = [
                f64::from_le_bytes(bytes[36..44].try_into().unwrap()),
                f64::from_le_bytes(bytes[44..52].try_into().unwrap()),
                f64::from_le_bytes(bytes[52..60].try_into().unwrap()),
                f64::from_le_bytes(bytes[60..68].try_into().unwrap()),
            ];
            assert_eq!(bounds, [120.0, 30.0, 120.0, 30.0], "{extension}");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn shapefile_rejects_dbf_layouts_beyond_header_limits() {
        let dir = unique_dir("shp-dbf-limit").join("out");
        let mut properties = serde_json::Map::new();
        for index in 0..259 {
            properties.insert(format!("field_{index}"), json!(index));
        }
        let error = export_spatial_vector(
            &ExportVectorInput {
                filename: "too-many-fields".into(),
                format: "shp".into(),
                features: json!([{
                    "type": "Feature",
                    "geometry": {"type": "Point", "coordinates": [120.0, 30.0]},
                    "properties": properties
                }]),
                output_dir: Some(dir.to_string_lossy().into()),
                batch_id: None,
                selected_only: None,
                use_working_aoi: None,
            },
            None,
        )
        .unwrap_err();
        assert!(error.to_string().contains("too many properties"), "{error}");
        assert!(!dir.exists());
    }

    #[test]
    fn shapefile_creates_parent_and_reports_collision() {
        let dir = unique_dir("shp-parent").join("new/nested");
        let input = |filename: &str| ExportVectorInput {
            filename: filename.into(),
            format: "shp".into(),
            features: json!([{"type": "Feature", "geometry": {"type": "Point", "coordinates": [1.0, 2.0]}}]),
            output_dir: Some(dir.to_string_lossy().into()),
            batch_id: None,
            selected_only: None,
            use_working_aoi: None,
        };
        let (_, first) = export_spatial_vector(&input("scene"), None).unwrap();
        assert!(!first.renamed_from_existing);
        let (path, second) = export_spatial_vector(&input("scene"), None).unwrap();
        assert!(second.renamed_from_existing);
        assert!(path.ends_with("scene_1.shp"));
    }

    #[test]
    fn kml_descriptions_preserve_numeric_properties() {
        let kml = String::from_utf8(
            render_kml(&[json!({
                "type": "Feature",
                "geometry": {"type": "Point", "coordinates": [120.0, 30.0]},
                "properties": {"cloud_cover": 12.5, "orbit": 116}
            })])
            .unwrap(),
        )
        .unwrap();
        assert!(kml.contains("cloud_cover: 12.5"), "{kml}");
        assert!(kml.contains("orbit: 116"), "{kml}");
    }

    #[test]
    fn kml_multipoint_coordinates_and_kmz_round_trip() {
        let multipoint = vec![json!({"type": "Feature", "geometry": {"type": "MultiPoint",
            "coordinates": [[116.4, 39.0], [117.5, 40.25]]}})];
        let kml = String::from_utf8(render_kml(&multipoint).unwrap()).unwrap();
        assert!(kml.contains("<coordinates>116.4,39.0,0</coordinates>"));
        assert!(kml.contains("<coordinates>117.5,40.25,0</coordinates>"));
        assert!(!kml.contains("<coordinates></coordinates>"));
        let polygon = vec![
            json!({"type": "Feature", "geometry": {"type": "Polygon", "coordinates":
            [[[116.0,39.0],[117.0,39.0],[117.0,40.0],[116.0,40.0],[116.0,39.0]]]}}),
        ];
        for (format, bytes, name) in [
            ("kml", render_kml(&polygon).unwrap(), "scene.kml"),
            (
                "kmz",
                render_kmz(&render_kml(&polygon).unwrap()).unwrap(),
                "scene.kmz",
            ),
        ] {
            let parsed = insar_gis::import_vector(name, &bytes, &[]).unwrap();
            assert_eq!(parsed["features"].as_array().unwrap().len(), 1, "{format}");
        }
    }

    fn signed_ring_area(ring: &[[f64; 2]]) -> f64 {
        ring.windows(2)
            .map(|pair| pair[0][0] * pair[1][1] - pair[1][0] * pair[0][1])
            .sum::<f64>()
            / 2.0
    }

    fn reverse_ring(ring: &[[f64; 2]]) -> Vec<[f64; 2]> {
        let mut reversed = ring.to_vec();
        reversed.reverse();
        reversed
    }

    fn binary_polygon_rings(bytes: &[u8], record_index: usize) -> Vec<Vec<[f64; 2]>> {
        let mut cursor = 100usize;
        let mut index = 0usize;
        while cursor + 8 <= bytes.len() {
            let words =
                u32::from_be_bytes(bytes[cursor + 4..cursor + 8].try_into().unwrap()) as usize;
            let content = &bytes[cursor + 8..cursor + 8 + words * 2];
            if index == record_index {
                let parts = i32::from_le_bytes(content[36..40].try_into().unwrap()) as usize;
                let points = i32::from_le_bytes(content[40..44].try_into().unwrap()) as usize;
                let points_start = 44 + parts * 4;
                let starts: Vec<usize> = (0..parts)
                    .map(|part| {
                        i32::from_le_bytes(
                            content[44 + part * 4..48 + part * 4].try_into().unwrap(),
                        ) as usize
                    })
                    .collect();
                return (0..parts)
                    .map(|part| {
                        let end = starts.get(part + 1).copied().unwrap_or(points);
                        (starts[part]..end)
                            .map(|point| {
                                let offset = points_start + point * 16;
                                [
                                    f64::from_le_bytes(
                                        content[offset..offset + 8].try_into().unwrap(),
                                    ),
                                    f64::from_le_bytes(
                                        content[offset + 8..offset + 16].try_into().unwrap(),
                                    ),
                                ]
                            })
                            .collect()
                    })
                    .collect();
            }
            cursor += 8 + words * 2;
            index += 1;
        }
        panic!("missing polygon record {record_index}");
    }

    #[test]
    fn shapefile_polygon_rings_use_esri_winding_and_preserve_hole_groups() {
        let dir = unique_dir("shp-winding");
        let shell = vec![[0.0, 0.0], [4.0, 0.0], [4.0, 4.0], [0.0, 4.0], [0.0, 0.0]];
        let hole = vec![[1.0, 1.0], [1.0, 3.0], [3.0, 3.0], [3.0, 1.0], [1.0, 1.0]];
        let shell_two = vec![
            [10.0, 0.0],
            [16.0, 0.0],
            [16.0, 6.0],
            [10.0, 6.0],
            [10.0, 0.0],
        ];
        let hole_two: Vec<[f64; 2]> = hole.iter().map(|p| [p[0] + 10.0, p[1]]).collect();
        let hole_extra = vec![
            [14.0, 1.0],
            [14.0, 2.0],
            [15.0, 2.0],
            [15.0, 1.0],
            [14.0, 1.0],
        ];
        let shell_three: Vec<[f64; 2]> = shell.iter().map(|p| [p[0] + 20.0, p[1]]).collect();
        let hole_three: Vec<[f64; 2]> = hole.iter().map(|p| [p[0] + 20.0, p[1]]).collect();
        assert!(signed_ring_area(&shell) > 0.0);
        assert!(signed_ring_area(&hole) < 0.0);
        assert!(signed_ring_area(&shell_two) > 0.0);
        assert!(signed_ring_area(&hole_two) < 0.0);
        assert!(signed_ring_area(&hole_extra) < 0.0);
        let features = json!([
            {"type": "Feature", "geometry": {"type": "Polygon", "coordinates": [shell, hole]}},
            {"type": "Feature", "geometry": {"type": "MultiPolygon", "coordinates": [[shell_two, hole_two, hole_extra], [shell_three, hole_three]]}},
        ]);
        let (path, exported) = export_spatial_vector(
            &ExportVectorInput {
                filename: "winding".into(),
                format: "shp".into(),
                features,
                output_dir: Some(dir.to_string_lossy().into()),
                batch_id: None,
                selected_only: None,
                use_working_aoi: None,
            },
            None,
        )
        .unwrap();
        assert_eq!(exported.feature_count, 2);
        let bytes = fs::read(path).unwrap();
        let first = binary_polygon_rings(&bytes, 0);
        assert_eq!(first, vec![reverse_ring(&shell), reverse_ring(&hole)]);
        assert_eq!(first.len(), 2);
        assert!(signed_ring_area(&first[0]) < 0.0);
        assert!(signed_ring_area(&first[1]) > 0.0);
        let second = binary_polygon_rings(&bytes, 1);
        assert_eq!(
            second,
            vec![
                reverse_ring(&shell_two),
                reverse_ring(&hole_two),
                reverse_ring(&hole_extra),
                reverse_ring(&shell_three),
                reverse_ring(&hole_three),
            ]
        );
        assert_eq!(second.len(), 5);
        for (index, ring) in second.iter().enumerate() {
            if index == 0 || index == 3 {
                assert!(signed_ring_area(ring) < 0.0, "exterior ring {index}");
            } else {
                assert!(signed_ring_area(ring) > 0.0, "hole ring {index}");
            }
        }
    }

    #[test]
    fn parallel_document_exports_claim_distinct_final_names() {
        let dir = unique_dir("parallel-document");
        let barrier = std::sync::Barrier::new(2);
        let (left, right) = std::thread::scope(|scope| {
            let export = |value: &str| {
                barrier.wait();
                write_local_document(
                    &WriteDocumentInput {
                        filename: "race".into(),
                        format: "txt".into(),
                        content: format!("{value}{}", "x".repeat(1_000_000)),
                        output_dir: Some(dir.to_string_lossy().into()),
                        batch_id: None,
                        selected_only: None,
                    },
                    None,
                )
                .unwrap()
            };
            let left = scope.spawn(move || export("left"));
            let right = scope.spawn(move || export("right"));
            (left.join().unwrap(), right.join().unwrap())
        });
        assert_ne!(left.1.path, right.1.path);
        let mut paths = [left.1.path, right.1.path];
        paths.sort();
        assert!(paths[0].ends_with("race.txt"));
        assert!(paths[1].ends_with("race_1.txt"));
        let contents: Vec<String> = paths
            .iter()
            .map(|path| fs::read_to_string(path).unwrap())
            .collect();
        assert!(contents.iter().any(|text| text.contains("left")));
        assert!(contents.iter().any(|text| text.contains("right")));
    }

    #[test]
    fn parallel_shapefile_exports_claim_distinct_bundle_stems() {
        let dir = unique_dir("parallel-shp");
        let barrier = std::sync::Barrier::new(2);
        let (left, right) = std::thread::scope(|scope| {
            let export = |name: &str| {
                barrier.wait();
                export_spatial_vector(
                    &ExportVectorInput {
                        filename: "race".into(),
                        format: "shp".into(),
                        features: json!([{"type": "Feature", "geometry": {"type": "Point", "coordinates": [1.0, 2.0]},
                            "properties": {"name": name}}]),
                        output_dir: Some(dir.to_string_lossy().into()),
                        batch_id: None,
                        selected_only: None,
                        use_working_aoi: None,
                    },
                    None,
                )
                .unwrap()
            };
            let left = scope.spawn(move || export("left"));
            let right = scope.spawn(move || export("right"));
            (left.join().unwrap(), right.join().unwrap())
        });
        assert_ne!(left.1.path, right.1.path);
        let mut paths = [left.1.path, right.1.path];
        paths.sort();
        assert!(paths[0].ends_with("race.shp"));
        assert!(paths[1].ends_with("race_1.shp"));
        let mut attributes = Vec::new();
        for path in paths {
            let stem = PathBuf::from(path).with_extension("");
            for extension in ["shp", "shx", "dbf", "prj", "cpg"] {
                assert!(stem.with_extension(extension).is_file());
            }
            attributes.push(fs::read(stem.with_extension("dbf")).unwrap());
        }
        assert!(attributes
            .iter()
            .any(|bytes| bytes.windows(4).any(|window| window == b"left")));
        assert!(attributes
            .iter()
            .any(|bytes| bytes.windows(5).any(|window| window == b"right")));
    }

    #[test]
    fn csv_field_neutralizes_formula_injection() {
        assert_eq!(csv_field("=cmd"), "'=cmd");
        assert_eq!(csv_field("+1+2"), "'+1+2");
        assert_eq!(csv_field("@SUM"), "'@SUM");
        assert_eq!(csv_field("-12.34"), "'-12.34");
        // Normal values unaffected.
        assert_eq!(csv_field("hello"), "hello");
        assert_eq!(csv_field("123"), "123");
    }

    #[test]
    fn dual_zone_workspace_policy_enforces_r_w_f_and_in_place_overwrite() {
        let root = unique_dir("dual-zone");
        let ws = root.join("ws");
        let mount = root.join("raw_mount");
        let external = root.join("external_dir");
        fs::create_dir_all(ws.join("scripts")).unwrap();
        fs::create_dir_all(ws.join("scratch/outputs")).unwrap();
        fs::create_dir_all(ws.join(".eostage")).unwrap();
        fs::create_dir_all(ws.join(".git")).unwrap();
        fs::create_dir_all(&mount).unwrap();
        fs::create_dir_all(&external).unwrap();

        let policy = WorkspacePathPolicy::from_workspace_root(ws.clone(), vec![mount.clone()]);

        // Zone W classification and 3x in-place overwrite with zero _1/_2 clutter.
        let script = ws.join("scripts/ndvi.py");
        assert_eq!(
            classify_workspace_path(&script, &policy).unwrap(),
            WorkspaceZone::WritableScripts
        );
        let o1 = write_atomic_in_place(&script, b"print('v1')\n", &policy).unwrap();
        assert!(!o1.overwritten);
        let o2 = write_atomic_in_place(&script, b"print('v2')\n", &policy).unwrap();
        assert!(o2.overwritten);
        let o3 = write_atomic_in_place(&script, b"print('v3')\n", &policy).unwrap();
        assert!(o3.overwritten);
        assert_eq!(fs::read_to_string(&script).unwrap(), "print('v3')\n");
        let script_entries: Vec<String> = fs::read_dir(ws.join("scripts"))
            .unwrap()
            .filter_map(|e| e.ok().and_then(|e| e.file_name().into_string().ok()))
            .collect();
        assert_eq!(script_entries, vec!["ndvi.py".to_owned()]);

        let scratch_out = ws.join("scratch/outputs/result.json");
        assert_eq!(
            classify_workspace_path(&scratch_out, &policy).unwrap(),
            WorkspaceZone::WritableScratch
        );
        write_atomic_in_place(&scratch_out, b"{}", &policy).unwrap();

        // Zone R (registered mount) permanently denies writes; unmounted external dirs fail closed as Forbidden.
        let mounted_file = mount.join("scene.tif");
        let ext_file = external.join("notes.txt");
        assert_eq!(
            classify_workspace_path(&mounted_file, &policy).unwrap(),
            WorkspaceZone::ReadOnlyMount
        );
        assert_eq!(
            classify_workspace_path(&ext_file, &policy).unwrap(),
            WorkspaceZone::Forbidden
        );
        assert!(write_atomic_in_place(&mounted_file, b"nope", &policy).is_err());
        assert!(!mounted_file.exists());
        assert!(write_atomic_in_place(&ext_file, b"nope", &policy).is_err());
        assert!(!ext_file.exists());

        // UNC / Win32 device helpers (backslash, forward, mixed, and NT prefixes) and case-insensitive Zone W matching.
        assert!(is_unc_or_device_path(r"\\server\share\file.tif"));
        assert!(is_unc_or_device_path("//server/share/x"));
        assert!(is_unc_or_device_path("//./PHYSICALDRIVE0"));
        assert!(is_unc_or_device_path("//?/UNC/server/share/file.tif"));
        assert!(is_unc_or_device_path(r"/\server\share\file.tif"));
        assert!(is_unc_or_device_path(r"\??\C:\x"));
        assert!(is_unc_or_device_path(r"\\.\PHYSICALDRIVE0"));
        assert!(is_unc_or_device_path(r"\\?\UNC\server\share\file.tif"));
        assert!(!is_unc_or_device_path(r"\\?\C:\workspace\scripts\a.py"));
        assert_eq!(
            strip_verbatim_drive_prefix(r"\\?\C:\workspace\scripts\a.py"),
            r"C:\workspace\scripts\a.py"
        );
        assert!(path_starts_with_normalized(
            Path::new(r"\\?\C:\WS\SCRIPTS\run.py"),
            Path::new(r"C:\ws\scripts")
        ));
        #[cfg(target_os = "macos")]
        {
            let upper_script = ws.join("SCRIPTS/case_check.py");
            assert_eq!(
                classify_workspace_path(&upper_script, &policy).unwrap(),
                WorkspaceZone::WritableScripts
            );
        }

        // Zone F permanently denies system dirs, credential stores, .git, and lineage.jsonl.
        let lineage = ws.join(".eostage/lineage.jsonl");
        let git_cfg = ws.join(".git/config");
        let ssh_key = root.join(".ssh/id_ed25519");
        let aws_cfg = root.join(".aws/credentials");
        let netrc = root.join(".netrc");
        let ee_cred = root.join(".earthengine/credentials");
        let gcloud = root.join(".config/gcloud/application_default_credentials.json");
        for forbidden in [
            lineage.as_path(),
            git_cfg.as_path(),
            ssh_key.as_path(),
            aws_cfg.as_path(),
            netrc.as_path(),
            ee_cred.as_path(),
            gcloud.as_path(),
        ] {
            assert_eq!(
                classify_workspace_path(forbidden, &policy).unwrap(),
                WorkspaceZone::Forbidden,
                "expected forbidden for {}",
                forbidden.display()
            );
            assert!(write_atomic_in_place(forbidden, b"nope", &policy).is_err());
            assert!(!forbidden.exists());
        }

        // Symlink escape from Zone W into Zone R must be rejected.
        #[cfg(unix)]
        {
            let link_path = ws.join("scripts/escape.py");
            std::os::unix::fs::symlink(mount.join("target.py"), &link_path).unwrap();
            assert!(classify_workspace_path(&link_path, &policy).is_err());
            assert!(write_atomic_in_place(&link_path, b"evil", &policy).is_err());
            assert!(!mount.join("target.py").exists());
        }
    }

    fn build_dense_working_aoi(vertex_count: usize) -> Value {
        let mut ring = Vec::with_capacity(vertex_count + 1);
        let center_lon = 103.3748_f64;
        let center_lat = 23.3642_f64;
        for i in 0..vertex_count {
            let theta = 2.0 * std::f64::consts::PI * (i as f64) / (vertex_count as f64);
            let r = 0.45 + 0.08 * (7.0 * theta).sin();
            let lon = center_lon + r * theta.cos();
            let lat = center_lat + r * 0.72 * theta.sin();
            ring.push(json!([lon, lat]));
        }
        ring.push(ring[0].clone());
        json!({
            "state": "active",
            "display_name": "红河哈尼族彝族自治州",
            "label": "红河州行政边界",
            "source": "datav:532500",
            "area_km2": 32931.0,
            "bbox": [101.78, 22.43, 104.26, 24.57],
            "geojson": {
                "type": "Polygon",
                "coordinates": [ring],
            }
        })
    }

    #[test]
    fn working_aoi_export_preserves_2400_vertex_polygon_losslessly_across_all_formats() {
        let dir = unique_dir("working-aoi-2400");
        let dir_str = dir.to_string_lossy().to_string();
        let vertex_count = 2400usize;
        let expected_ring_positions = vertex_count + 1;
        let working_aoi = build_dense_working_aoi(vertex_count);

        // 1. GeoJSON
        let (geojson_path, geojson_meta) = export_spatial_vector_from_working_aoi(
            "honghe_aoi",
            "geojson",
            Some(&dir_str),
            &working_aoi,
            None,
        )
        .unwrap();
        assert_eq!(geojson_meta.format, "geojson");
        assert_eq!(geojson_meta.feature_count, 1);
        let parsed: Value =
            serde_json::from_str(&fs::read_to_string(&geojson_path).unwrap()).unwrap();
        let feature = &parsed["features"][0];
        let ring = feature["geometry"]["coordinates"][0].as_array().unwrap();
        assert_eq!(ring.len(), expected_ring_positions);
        assert_eq!(feature["properties"]["name"], "红河哈尼族彝族自治州");
        assert_eq!(feature["properties"]["label"], "红河州行政边界");
        assert_eq!(feature["properties"]["source"], "datav:532500");
        assert_eq!(feature["properties"]["area_km2"], 32931.0);
        assert!(feature["properties"]["bbox"].is_array());

        // 2. KML
        let (kml_path, kml_meta) = export_spatial_vector_from_working_aoi(
            "honghe_aoi",
            "kml",
            Some(&dir_str),
            &working_aoi,
            None,
        )
        .unwrap();
        assert_eq!(kml_meta.format, "kml");
        assert_eq!(kml_meta.feature_count, 1);
        let kml_text = fs::read_to_string(&kml_path).unwrap();
        let coord_start = kml_text.find("<coordinates>").unwrap() + "<coordinates>".len();
        let coord_end = kml_text[coord_start..].find("</coordinates>").unwrap() + coord_start;
        let kml_tuples: Vec<&str> = kml_text[coord_start..coord_end]
            .split_whitespace()
            .collect();
        assert_eq!(kml_tuples.len(), expected_ring_positions);
        assert!(kml_text.contains("红河哈尼族彝族自治州"));

        // 3. KMZ
        let (kmz_path, kmz_meta) = export_spatial_vector_from_working_aoi(
            "honghe_aoi",
            "kmz",
            Some(&dir_str),
            &working_aoi,
            None,
        )
        .unwrap();
        assert_eq!(kmz_meta.format, "kmz");
        assert_eq!(kmz_meta.feature_count, 1);
        let kmz_file = fs::File::open(&kmz_path).unwrap();
        let mut archive = zip::ZipArchive::new(kmz_file).unwrap();
        let mut doc_kml = String::new();
        archive
            .by_name("doc.kml")
            .unwrap()
            .read_to_string(&mut doc_kml)
            .unwrap();
        let kmz_start = doc_kml.find("<coordinates>").unwrap() + "<coordinates>".len();
        let kmz_end = doc_kml[kmz_start..].find("</coordinates>").unwrap() + kmz_start;
        let kmz_tuples: Vec<&str> = doc_kml[kmz_start..kmz_end].split_whitespace().collect();
        assert_eq!(kmz_tuples.len(), expected_ring_positions);

        // 4. Shapefile (.shp + .shx + .dbf + .prj + .cpg)
        let (shp_path, shp_meta) = export_spatial_vector_from_working_aoi(
            "honghe_aoi",
            "shp",
            Some(&dir_str),
            &working_aoi,
            None,
        )
        .unwrap();
        assert_eq!(shp_meta.format, "shp");
        assert_eq!(shp_meta.feature_count, 1);
        assert!(shp_meta.companion_files.len() >= 3);
        let shp_bytes = fs::read(&shp_path).unwrap();
        // Shapefile header is 100 bytes; first record header is 8 bytes;
        // shape_type (4) + bbox (32) + num_parts (4) + num_points (4).
        let num_parts = i32::from_le_bytes(shp_bytes[144..148].try_into().unwrap());
        let num_points = i32::from_le_bytes(shp_bytes[148..152].try_into().unwrap());
        assert_eq!(num_parts, 1);
        assert_eq!(num_points as usize, expected_ring_positions);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_spatial_vector_rejects_use_working_aoi_conflicts_and_missing_aoi() {
        let dir = unique_dir("working-aoi-errors");
        let dir_str = dir.to_string_lossy().to_string();

        // use_working_aoi + features -> rejected
        let with_features = ExportVectorInput {
            filename: "aoi".into(),
            format: "geojson".into(),
            features: json!([{"type": "Feature", "geometry": {"type": "Point", "coordinates": [103.0, 23.0]}, "properties": {}}]),
            output_dir: Some(dir_str.clone()),
            batch_id: None,
            selected_only: None,
            use_working_aoi: Some(true),
        };
        assert!(matches!(
            export_spatial_vector(&with_features, None),
            Err(LocalFileError::Invalid("use_working_aoi", _))
        ));

        // use_working_aoi + batch_id -> rejected
        let with_batch = ExportVectorInput {
            filename: "aoi".into(),
            format: "geojson".into(),
            features: Value::Null,
            output_dir: Some(dir_str.clone()),
            batch_id: Some("batch-1".into()),
            selected_only: None,
            use_working_aoi: Some(true),
        };
        assert!(matches!(
            export_spatial_vector(&with_batch, None),
            Err(LocalFileError::Invalid("use_working_aoi", _))
        ));

        // No bound working_aoi -> clear error
        assert!(matches!(
            working_aoi_to_feature(&Value::Null),
            Err(LocalFileError::Invalid("use_working_aoi", _))
        ));
        assert!(matches!(
            working_aoi_to_feature(&json!({"state": "none"})),
            Err(LocalFileError::Invalid("use_working_aoi", _))
        ));
        assert!(matches!(
            export_spatial_vector_from_working_aoi(
                "aoi",
                "geojson",
                Some(&dir_str),
                &json!({"state": "none"}),
                None
            ),
            Err(LocalFileError::Invalid("use_working_aoi", _))
        ));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sanitize_export_filename_preserves_non_extension_dots_and_handles_cjk_byte_limits() {
        // Non-extension dots in numbered/versioned stems must NOT be truncated
        assert_eq!(
            sanitize_export_filename("01.红河哈尼族彝族自治州", "geojson", VECTOR_FORMATS).unwrap(),
            "01.红河哈尼族彝族自治州.geojson"
        );
        assert_eq!(
            sanitize_export_filename("Sentinel-1_v1.2", "kml", VECTOR_FORMATS).unwrap(),
            "Sentinel-1_v1.2.kml"
        );
        // Known GIS/export suffixes are stripped cleanly
        assert_eq!(
            sanitize_export_filename("honghe_faults.geojson", "shp", VECTOR_FORMATS).unwrap(),
            "honghe_faults.shp"
        );
        // Trailing dots and dashes are trimmed so double-dot filenames never happen
        assert_eq!(
            sanitize_export_filename("honghe_boundary..--", "geojson", VECTOR_FORMATS).unwrap(),
            "honghe_boundary.geojson"
        );
        // 60 CJK chars (180 UTF-8 bytes) exceeds 128 bytes but is <= 128 chars and <= 240 bytes
        let cjk_60 = "红".repeat(60);
        assert_eq!(
            sanitize_export_filename(&cjk_60, "geojson", VECTOR_FORMATS).unwrap(),
            format!("{cjk_60}.geojson")
        );
        // 81 CJK chars (243 UTF-8 bytes) exceeds the 240-byte safety cap
        let cjk_81 = "红".repeat(81);
        assert!(matches!(
            sanitize_export_filename(&cjk_81, "geojson", VECTOR_FORMATS),
            Err(LocalFileError::Invalid("filename", _))
        ));
    }

    #[test]
    fn export_spatial_vector_with_working_aoi_enforces_source_exclusivity() {
        let dir = unique_dir("working-aoi-exclusivity");
        let dir_str = dir.to_string_lossy().to_string();
        let working_aoi = build_dense_working_aoi(12);

        let with_features = ExportVectorInput {
            filename: "aoi_conflict".to_owned(),
            format: "geojson".to_owned(),
            features: json!([{
                "type": "Feature",
                "geometry": {"type": "Point", "coordinates": [102.5, 23.2]}
            }]),
            output_dir: Some(dir_str.clone()),
            batch_id: None,
            selected_only: None,
            use_working_aoi: Some(true),
        };
        assert!(matches!(
            export_spatial_vector_with_working_aoi(&with_features, &working_aoi, None),
            Err(LocalFileError::Invalid("use_working_aoi", _))
        ));

        let with_batch = ExportVectorInput {
            filename: "aoi_conflict_batch".to_owned(),
            format: "geojson".to_owned(),
            features: Value::Null,
            output_dir: Some(dir_str.clone()),
            batch_id: Some("batch-123".to_owned()),
            selected_only: None,
            use_working_aoi: Some(true),
        };
        assert!(matches!(
            export_spatial_vector_with_working_aoi(&with_batch, &working_aoi, None),
            Err(LocalFileError::Invalid("use_working_aoi", _))
        ));

        let valid = ExportVectorInput {
            filename: "aoi_valid".to_owned(),
            format: "geojson".to_owned(),
            features: Value::Null,
            output_dir: Some(dir_str.clone()),
            batch_id: None,
            selected_only: None,
            use_working_aoi: Some(true),
        };
        let (path, meta) =
            export_spatial_vector_with_working_aoi(&valid, &working_aoi, None).unwrap();
        assert!(path.exists());
        assert_eq!(meta.feature_count, 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(unix)]
    fn resolve_scoped_directory_rejects_dangling_symlink_escape() {
        let base = unique_dir("dangling-symlink-scope");
        let inside = base.join("inside");
        let uncreated_outside = base.join("uncreated_outside");
        fs::create_dir_all(&inside).unwrap();

        let dangling = inside.join("escape_link");
        std::os::unix::fs::symlink(&uncreated_outside, &dangling).unwrap();

        assert!(matches!(
            resolve_scoped_directory(&dangling.to_string_lossy(), true),
            Err(LocalFileError::PathDenied(_))
        ));
        assert!(matches!(
            resolve_scoped_directory(&dangling.join("nested").to_string_lossy(), true),
            Err(LocalFileError::PathDenied(_))
        ));

        let input = ExportVectorInput {
            filename: "escape_test".to_owned(),
            format: "geojson".to_owned(),
            features: json!([{
                "type": "Feature",
                "geometry": {"type": "Point", "coordinates": [102.5, 23.2]}
            }]),
            output_dir: Some(dangling.to_string_lossy().to_string()),
            batch_id: None,
            selected_only: None,
            use_working_aoi: None,
        };
        assert!(matches!(
            export_spatial_vector(&input, None),
            Err(LocalFileError::PathDenied(_))
        ));
        assert!(!uncreated_outside.exists());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn export_spatial_vector_writes_long_cjk_filenames_for_geojson_and_shapefile() {
        let dir = unique_dir("long-cjk-vector-export");
        let dir_str = dir.to_string_lossy().to_string();
        let cjk_60 = "红".repeat(60);
        let polygon_feature = json!([{
            "type": "Feature",
            "properties": {"name": "红河州"},
            "geometry": {
                "type": "Polygon",
                "coordinates": [[
                    [102.0, 22.5],
                    [103.5, 22.5],
                    [103.5, 24.0],
                    [102.0, 24.0],
                    [102.0, 22.5]
                ]]
            }
        }]);

        let geojson_input = ExportVectorInput {
            filename: cjk_60.clone(),
            format: "geojson".to_owned(),
            features: polygon_feature.clone(),
            output_dir: Some(dir_str.clone()),
            batch_id: None,
            selected_only: None,
            use_working_aoi: None,
        };
        let (geojson_path, geojson_meta) = export_spatial_vector(&geojson_input, None).unwrap();
        assert_eq!(geojson_meta.filename, format!("{cjk_60}.geojson"));
        assert!(geojson_path.exists());
        assert!(fs::metadata(&geojson_path).unwrap().len() > 0);

        let shp_input = ExportVectorInput {
            filename: cjk_60.clone(),
            format: "shp".to_owned(),
            features: polygon_feature,
            output_dir: Some(dir_str),
            batch_id: None,
            selected_only: None,
            use_working_aoi: None,
        };
        let (shp_path, shp_meta) = export_spatial_vector(&shp_input, None).unwrap();
        assert_eq!(shp_meta.filename, format!("{cjk_60}.shp"));
        assert!(shp_path.exists());
        for ext in ["shp", "shx", "dbf", "prj", "cpg"] {
            let member = dir.join(format!("{cjk_60}.{ext}"));
            assert!(member.exists(), "expected shapefile member {ext} on disk");
            assert!(fs::metadata(&member).unwrap().len() > 0);
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn macos_managed_eostage_workspace_allows_zone_w_while_blocking_sensitive_app_support_paths() {
        let root = unique_dir("macos-managed-ws");
        let app_support = root.join("Library").join("Application Support");
        let ws_root = app_support
            .join("EOStage")
            .join("v3")
            .join("workspaces")
            .join("workspace-default");
        let scripts_dir = ws_root.join("scripts");
        let scratch_dir = ws_root.join("scratch");
        let other_ws_scratch = app_support
            .join("EOStage")
            .join("v3")
            .join("workspaces")
            .join("workspace-other")
            .join("scratch");
        let chrome_dir = app_support.join("Google").join("Chrome");
        fs::create_dir_all(&scripts_dir).unwrap();
        fs::create_dir_all(&scratch_dir).unwrap();
        fs::create_dir_all(&other_ws_scratch).unwrap();
        fs::create_dir_all(&chrome_dir).unwrap();
        fs::create_dir_all(ws_root.join(".eostage")).unwrap();

        let policy = WorkspacePathPolicy::from_workspace_root(ws_root.clone(), Vec::new());

        // Active managed workspace Zone W paths are allowed and writable.
        let scratch_geojson = scratch_dir.join("out.geojson");
        let script_py = scripts_dir.join("run.py");
        assert_eq!(
            classify_workspace_path(&scratch_geojson, &policy).unwrap(),
            WorkspaceZone::WritableScratch
        );
        assert_eq!(
            classify_workspace_path(&script_py, &policy).unwrap(),
            WorkspaceZone::WritableScripts
        );
        write_atomic_in_place(
            &scratch_geojson,
            b"{\"type\":\"FeatureCollection\"}",
            &policy,
        )
        .unwrap();
        write_atomic_in_place(&script_py, b"print('ok')\n", &policy).unwrap();

        // Non-workspace sensitive_reason still flags Application Support without blanket exemption.
        assert!(sensitive_reason(&scratch_geojson).is_some());

        // Other apps, EOStage databases/credentials/keys, lineage log, and unbound workspaces remain Forbidden.
        let blocked_paths = [
            chrome_dir.join("Cookies"),
            app_support
                .join("EOStage")
                .join("v3")
                .join("gee_credentials.json"),
            app_support.join("EOStage").join("tasks.sqlite3"),
            app_support.join("EOStage").join("store.sqlite3"),
            app_support.join("EOStage").join("vault.json"),
            scratch_dir.join("vault.json"),
            scratch_dir.join("secret.key"),
            scratch_dir.join("cache.sqlite3"),
            ws_root.join(".eostage").join("lineage.jsonl"),
            other_ws_scratch.join("out.geojson"),
        ];
        for blocked in &blocked_paths {
            assert_eq!(
                classify_workspace_path(blocked, &policy).unwrap(),
                WorkspaceZone::Forbidden,
                "expected forbidden for {}",
                blocked.display()
            );
            assert!(
                write_atomic_in_place(blocked, b"blocked", &policy).is_err(),
                "write must fail for {}",
                blocked.display()
            );
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn normalize_canonical_scoped_path_strips_verbatim_disk_and_rejects_unc_and_device() {
        assert_eq!(
            normalize_canonical_scoped_path(Path::new(r"\\?\C:\Users\alice\Downloads\scenes"))
                .unwrap(),
            PathBuf::from(r"C:\Users\alice\Downloads\scenes")
        );
        assert_eq!(
            normalize_canonical_scoped_path(Path::new("//?/D:/EOStage/data")).unwrap(),
            PathBuf::from("D:/EOStage/data")
        );
        assert_eq!(
            normalize_canonical_scoped_path(Path::new(r"\\?/C:\Users\alice\data")).unwrap(),
            PathBuf::from(r"C:\Users\alice\data")
        );
        for bad in [
            r"\\?\UNC\fileserver\share\scenes",
            r"\\?\unc\fileserver\share\scenes",
            r"\\.\PhysicalDrive0",
            r"\\?\C:",
            r"\\?\C:relative",
            r"\??\C:\Windows",
            r"\\?\Volume{abc}\scenes",
            r"\\fileserver\share\scenes",
        ] {
            assert!(
                normalize_canonical_scoped_path(Path::new(bad)).is_err(),
                "must reject UNC/device path: {bad}"
            );
        }
    }

    #[test]
    fn macos_legacy_sceneport_and_insar_studio_managed_workspaces_remain_writable() {
        let root = unique_dir("macos-legacy-brands");
        let app_support = root.join("Library").join("Application Support");
        for brand in ["ScenePort", "InSAR Studio", "insar-studio"] {
            let ws_root = app_support
                .join(brand)
                .join("v3")
                .join("workspaces")
                .join("workspace-default");
            let scripts_dir = ws_root.join("scripts");
            let scratch_dir = ws_root.join("scratch");
            fs::create_dir_all(&scripts_dir).unwrap();
            fs::create_dir_all(&scratch_dir).unwrap();

            let policy = WorkspacePathPolicy::from_workspace_root(ws_root.clone(), Vec::new());
            assert_eq!(
                classify_workspace_path(&scratch_dir.join("out.tif"), &policy).unwrap(),
                WorkspaceZone::WritableScratch,
                "legacy brand {brand} scratch must stay WritableScratch"
            );
            assert_eq!(
                classify_workspace_path(&scripts_dir.join("run.py"), &policy).unwrap(),
                WorkspaceZone::WritableScripts,
                "legacy brand {brand} scripts must stay WritableScripts"
            );
            assert_eq!(
                classify_workspace_path(
                    &app_support.join(brand).join("v3").join("tasks.sqlite3"),
                    &policy
                )
                .unwrap(),
                WorkspaceZone::Forbidden,
                "legacy brand {brand} tasks.sqlite3 must remain Forbidden"
            );
            assert_eq!(
                classify_workspace_path(
                    &app_support
                        .join(brand)
                        .join("v3")
                        .join("gee_credentials.json"),
                    &policy
                )
                .unwrap(),
                WorkspaceZone::Forbidden,
                "legacy brand {brand} gee_credentials.json must remain Forbidden"
            );
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn dangling_relative_symlink_with_parent_traversal_cannot_bypass_zone_w_confinement() {
        // Pure lexical collapse check across both Unix and Windows-style paths.
        assert!(!path_starts_with_normalized(
            Path::new("/ws/scratch/missing_sub/../../../outside/escape.txt"),
            Path::new("/ws/scratch")
        ));
        assert!(!path_starts_with_normalized(
            Path::new(r"C:\ws\scratch\missing_sub\..\..\..\outside\escape.txt"),
            Path::new(r"C:\ws\scratch")
        ));

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let root = unique_dir("dangling-rel-symlink");
            let ws_root = root.join("ws");
            let scratch_dir = ws_root.join("scratch");
            fs::create_dir_all(&scratch_dir).unwrap();

            let escape_link = scratch_dir.join("escape_link");
            symlink("missing_sub/../../../outside", &escape_link).unwrap();

            let policy = WorkspacePathPolicy::from_workspace_root(ws_root.clone(), Vec::new());
            match classify_workspace_path(&escape_link, &policy) {
                Err(LocalFileError::PathDenied(msg)) => {
                    assert!(
                        msg.contains("escapes its writable workspace zone via symlink")
                            && msg.contains("outside"),
                        "unexpected PathDenied message: {msg}"
                    );
                }
                Ok(WorkspaceZone::Forbidden) => {}
                other => panic!(
                    "dangling relative symlink escaping Zone W must be rejected, got: {other:?}"
                ),
            }
            match classify_workspace_path(&escape_link.join("payload.txt"), &policy) {
                Err(LocalFileError::PathDenied(_)) | Ok(WorkspaceZone::Forbidden) => {}
                other => panic!(
                    "child through dangling escaping symlink must be rejected, got: {other:?}"
                ),
            }
            let _ = fs::remove_dir_all(&root);
        }
    }
}
