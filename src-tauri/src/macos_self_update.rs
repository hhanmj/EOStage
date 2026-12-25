//! macOS in-place atomic `.app.tar.gz` self-updater with `.eostage-update.bak` rollback.
//!
//! Flow:
//! 1. Pre-flight checks on the running `.app` bundle:
//!    - Reject DMG mounts (mounted `/Volumes` disk images), read-only filesystems (`ST_RDONLY`),
//!      and Gatekeeper App Translocation (`/AppTranslocation/`).
//!    - Verify parent directory writability via an atomic probe file create+unlink.
//!    - Verify `.app` suffix, non-symlink directory, and `CFBundleIdentifier == "org.eostage.desktop"`.
//!    - Any pre-flight failure returns `UPDATE_MACOS_READONLY_BUNDLE` so callers
//!      gracefully fall back to the `.dmg` installer flow.
//! 2. Safe `.app.tar.gz` extraction into an exclusive `0o700` staging directory:
//!    - Reads from an already-opened verified `&mut File` handle (never re-opens by path).
//!    - Rejects `..`, absolute paths, symlink-chaining traversal, intermediate symlink
//!      ancestors, duplicate/overlapping entries (`create_new(true)` + `O_NOFOLLOW`),
//!      hardlinks to symlinks or external targets, special device nodes, and tar bombs (> 512 MiB).
//!    - Extracts directories and regular files first, then creates and physically verifies
//!      internal symlinks and hardlinks strictly inside canonicalized `EOStage.app/`.
//!    - Validates `Contents/Info.plist` (`CFBundleIdentifier`, `CFBundleShortVersionString`,
//!      `CFBundleExecutable` regular executable file inside `Contents/MacOS/`), clears
//!      `com.apple.quarantine`, and enforces `/usr/bin/codesign --verify --deep --strict` on macOS.
//! 3. Detached `/bin/sh` (`setsid`) atomic swap helper:
//!    - Writes `helper.pid` and appends logs strictly to a pre-created `0o600` file inside
//!      the `0o700` staging directory.
//!    - Waits for the old PID to exit (up to 15s).
//!    - Moves staged bundle into the same parent directory (`${TARGET}.eostage-new`)
//!      to guarantee an atomic same-filesystem `rename(2)` without `EXDEV`.
//!    - Swaps `TARGET` -> `${TARGET}.eostage-update.bak` and `${TARGET}.eostage-new` -> `TARGET`.
//!    - Relaunches via `open -n "$TARGET"` and rolls back automatically if swap or relaunch fails.
//! 4. Startup stale artifact cleanup removes leftover `.eostage-update.bak`, `.eostage-new`,
//!    and `eostage-macos-stage-*` directories only once older than `STALE_ARTIFACT_MIN_AGE`
//!    and with no live `helper.pid`, preventing races against an active swap helper.

use flate2::read::GzDecoder;
use std::collections::HashSet;
#[cfg(unix)]
use std::collections::VecDeque;
use std::fmt;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tar::{Archive, EntryType};

pub const EOSTAGE_MACOS_BUNDLE_ID: &str = "org.eostage.desktop";
pub const EOSTAGE_MACOS_APP_NAME: &str = "EOStage.app";
pub const MAX_EXTRACTED_BUNDLE_BYTES: u64 = 512 * 1024 * 1024;
pub const MAX_ARCHIVE_ENTRIES: usize = 50_000;
pub const BACKUP_SUFFIX: &str = ".eostage-update.bak";
pub const NEW_STAGING_SUFFIX: &str = ".eostage-new";
pub const STAGING_DIR_PREFIX: &str = "eostage-macos-stage-";
pub const HELPER_PID_FILENAME: &str = "helper.pid";
pub const SWAP_LOG_FILENAME: &str = "eostage-apply-update.log";
pub const STALE_ARTIFACT_MIN_AGE: Duration = Duration::from_secs(120);
#[cfg(unix)]
const MAX_SYMLINK_CHAIN_DEPTH: usize = 16;

pub const ERR_MACOS_READONLY_BUNDLE: &str = "UPDATE_MACOS_READONLY_BUNDLE";
pub const ERR_MACOS_TAR_UNSAFE: &str = "UPDATE_MACOS_TAR_UNSAFE";
pub const ERR_MACOS_BUNDLE_INVALID: &str = "UPDATE_MACOS_BUNDLE_INVALID";
pub const ERR_MACOS_SWAP_SPAWN_FAILED: &str = "UPDATE_MACOS_SWAP_SPAWN_FAILED";

/// Structured error returned by macOS self-update pre-flight, extraction, or swap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacosUpdateError {
    pub code: &'static str,
    pub message: String,
    pub fallback_to_dmg: bool,
}

impl MacosUpdateError {
    pub fn readonly_fallback(message: impl Into<String>) -> Self {
        Self {
            code: ERR_MACOS_READONLY_BUNDLE,
            message: message.into(),
            fallback_to_dmg: true,
        }
    }

    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            fallback_to_dmg: false,
        }
    }
}

impl fmt::Display for MacosUpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for MacosUpdateError {}

/// Outcome of staging and spawning the detached macOS atomic swap helper.
#[derive(Debug, Clone)]
pub struct MacosSwapLaunchOutcome {
    pub target_app: PathBuf,
    pub staging_dir: PathBuf,
    pub helper_script: PathBuf,
    pub log_file: PathBuf,
}

/// Parsed identity metadata from `<app>/Contents/Info.plist`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleInfoPlist {
    pub bundle_id: String,
    pub short_version: String,
    pub executable: String,
}

/// Resolves the running macOS `.app` bundle path from `std::env::current_exe()`.
///
/// Expected executable layout: `<Parent>/<AppName>.app/Contents/MacOS/<binary>`.
pub fn detect_current_app_bundle() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    detect_app_bundle_from_exe(&exe)
}

/// Pure helper to resolve `<AppName>.app` from an executable path.
pub fn detect_app_bundle_from_exe(exe_path: &Path) -> Option<PathBuf> {
    let macos_dir = exe_path.parent()?;
    if macos_dir.file_name().and_then(|s| s.to_str()) != Some("MacOS") {
        return None;
    }
    let contents_dir = macos_dir.parent()?;
    if contents_dir.file_name().and_then(|s| s.to_str()) != Some("Contents") {
        return None;
    }
    let app_dir = contents_dir.parent()?;
    if app_dir.extension().and_then(|s| s.to_str()) != Some("app") {
        return None;
    }
    Some(app_dir.to_path_buf())
}

/// Runs pre-flight checks on `app_bundle` to determine whether in-place atomic
/// replacement is safe and permitted.
///
/// On read-only mounts, Gatekeeper App Translocation (`/AppTranslocation/`),
/// or unwritable parent directories, returns `UPDATE_MACOS_READONLY_BUNDLE`
/// with `fallback_to_dmg = true`.
pub fn preflight_check_bundle_path(app_bundle: &Path) -> Result<PathBuf, MacosUpdateError> {
    let raw_str = app_bundle.to_string_lossy();
    let volumes_prefix = "/Volumes/";

    if raw_str.starts_with(volumes_prefix) || raw_str == "/Volumes" {
        return Err(MacosUpdateError::readonly_fallback(
            "Application is running from a mounted disk image; falling back to DMG.",
        ));
    }

    if raw_str.contains("/AppTranslocation/") {
        return Err(MacosUpdateError::readonly_fallback(
            "Application is running under Gatekeeper AppTranslocation; falling back to DMG.",
        ));
    }

    if app_bundle.extension().and_then(|s| s.to_str()) != Some("app") {
        return Err(MacosUpdateError::readonly_fallback(
            "Current executable is not inside a .app bundle; falling back to DMG.",
        ));
    }

    let meta = fs::symlink_metadata(app_bundle).map_err(|err| {
        MacosUpdateError::readonly_fallback(format!(
            "Unable to inspect target .app bundle metadata: {err}"
        ))
    })?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(MacosUpdateError::readonly_fallback(
            "Target .app bundle is a symlink or not a directory; falling back to DMG.",
        ));
    }

    let parent_dir = app_bundle.parent().ok_or_else(|| {
        MacosUpdateError::readonly_fallback("Target .app bundle has no parent directory.")
    })?;

    if is_path_on_readonly_fs(parent_dir) {
        return Err(MacosUpdateError::readonly_fallback(
            "Target .app parent filesystem is mounted read-only (ST_RDONLY); falling back to DMG.",
        ));
    }

    let (bundle_id, _version) = read_bundle_info_plist(app_bundle).map_err(|err| {
        MacosUpdateError::readonly_fallback(format!(
            "Failed to read target bundle Info.plist: {}",
            err.message
        ))
    })?;
    if bundle_id != EOSTAGE_MACOS_BUNDLE_ID {
        return Err(MacosUpdateError::readonly_fallback(format!(
            "Target bundle CFBundleIdentifier '{}' does not match '{}'; falling back to DMG.",
            bundle_id, EOSTAGE_MACOS_BUNDLE_ID
        )));
    }

    probe_directory_writable(parent_dir)?;

    Ok(app_bundle.to_path_buf())
}

#[cfg(unix)]
#[allow(clippy::unnecessary_cast)]
fn is_path_on_readonly_fs(dir: &Path) -> bool {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let Ok(c_path) = CString::new(dir.as_os_str().as_bytes()) else {
        return false;
    };
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) };
    if rc != 0 {
        return false;
    }
    (stat.f_flag & (libc::ST_RDONLY as libc::c_ulong)) != 0
}

#[cfg(not(unix))]
fn is_path_on_readonly_fs(_dir: &Path) -> bool {
    false
}

fn probe_directory_writable(dir: &Path) -> Result<(), MacosUpdateError> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let probe_path = dir.join(format!(
        ".eostage-write-probe-{}-{}",
        std::process::id(),
        nanos
    ));

    let probe_file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe_path)
        .map_err(|err| {
            MacosUpdateError::readonly_fallback(format!(
                "Parent directory '{}' is not writable ({err}); falling back to DMG.",
                dir.display()
            ))
        })?;
    drop(probe_file);
    let _ = fs::remove_file(&probe_path);
    Ok(())
}

/// Reads `(CFBundleIdentifier, CFBundleShortVersionString)` from `<app>/Contents/Info.plist`.
pub fn read_bundle_info_plist(app_bundle: &Path) -> Result<(String, String), MacosUpdateError> {
    let info = read_bundle_info_plist_full(app_bundle)?;
    Ok((info.bundle_id, info.short_version))
}

/// Reads `(CFBundleIdentifier, CFBundleShortVersionString, CFBundleExecutable)`
/// from `<app>/Contents/Info.plist` without following symlinks.
pub fn read_bundle_info_plist_full(app_bundle: &Path) -> Result<BundleInfoPlist, MacosUpdateError> {
    let contents_dir = app_bundle.join("Contents");
    let contents_meta = fs::symlink_metadata(&contents_dir).map_err(|err| {
        MacosUpdateError::new(
            ERR_MACOS_BUNDLE_INVALID,
            format!("Unable to inspect bundle Contents directory: {err}"),
        )
    })?;
    if contents_meta.file_type().is_symlink() || !contents_meta.is_dir() {
        return Err(MacosUpdateError::new(
            ERR_MACOS_BUNDLE_INVALID,
            "Bundle Contents directory must be a real non-symlink directory.",
        ));
    }

    let plist_path = contents_dir.join("Info.plist");
    let plist_meta = fs::symlink_metadata(&plist_path).map_err(|err| {
        MacosUpdateError::new(
            ERR_MACOS_BUNDLE_INVALID,
            format!(
                "Unable to inspect Info.plist at '{}': {err}",
                plist_path.display()
            ),
        )
    })?;
    if plist_meta.file_type().is_symlink() || !plist_meta.is_file() {
        return Err(MacosUpdateError::new(
            ERR_MACOS_BUNDLE_INVALID,
            "Bundle Info.plist must be a regular non-symlink file.",
        ));
    }

    let value = plist::Value::from_file(&plist_path).map_err(|err| {
        MacosUpdateError::new(
            ERR_MACOS_BUNDLE_INVALID,
            format!(
                "Failed to parse Info.plist at '{}': {err}",
                plist_path.display()
            ),
        )
    })?;
    let dict = value.as_dictionary().ok_or_else(|| {
        MacosUpdateError::new(
            ERR_MACOS_BUNDLE_INVALID,
            "Bundle Info.plist root is not a dictionary.",
        )
    })?;
    let bundle_id = dict
        .get("CFBundleIdentifier")
        .and_then(|v| v.as_string())
        .ok_or_else(|| {
            MacosUpdateError::new(
                ERR_MACOS_BUNDLE_INVALID,
                "Bundle Info.plist is missing CFBundleIdentifier.",
            )
        })?
        .to_string();
    let short_version = dict
        .get("CFBundleShortVersionString")
        .and_then(|v| v.as_string())
        .ok_or_else(|| {
            MacosUpdateError::new(
                ERR_MACOS_BUNDLE_INVALID,
                "Bundle Info.plist is missing CFBundleShortVersionString.",
            )
        })?
        .to_string();
    let executable = dict
        .get("CFBundleExecutable")
        .and_then(|v| v.as_string())
        .ok_or_else(|| {
            MacosUpdateError::new(
                ERR_MACOS_BUNDLE_INVALID,
                "Bundle Info.plist is missing CFBundleExecutable.",
            )
        })?
        .to_string();
    Ok(BundleInfoPlist {
        bundle_id,
        short_version,
        executable,
    })
}

fn create_exclusive_private_dir(dir: &Path) -> Result<(), MacosUpdateError> {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut builder = DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir).map_err(|err| {
        MacosUpdateError::new(
            ERR_MACOS_TAR_UNSAFE,
            format!(
                "Failed to create exclusive private staging directory '{}': {err}",
                dir.display()
            ),
        )
    })
}

fn ensure_no_symlink_components_under(
    root: &Path,
    rel_path: &Path,
    check_leaf: bool,
) -> Result<(), MacosUpdateError> {
    let components: Vec<Component<'_>> = rel_path.components().collect();
    let count = components.len();
    let mut current = root.to_path_buf();
    for (idx, comp) in components.into_iter().enumerate() {
        let Component::Normal(part) = comp else {
            return Err(MacosUpdateError::new(
                ERR_MACOS_TAR_UNSAFE,
                format!(
                    "Unexpected non-normal path component in '{}'.",
                    rel_path.display()
                ),
            ));
        };
        current.push(part);
        let is_leaf = idx + 1 == count;
        if is_leaf && !check_leaf {
            continue;
        }
        match fs::symlink_metadata(&current) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(MacosUpdateError::new(
                        ERR_MACOS_TAR_UNSAFE,
                        format!(
                            "Rejected symlink traversal/overwrite at '{}'.",
                            rel_path.display()
                        ),
                    ));
                }
                if !is_leaf && !meta.is_dir() {
                    return Err(MacosUpdateError::new(
                        ERR_MACOS_TAR_UNSAFE,
                        format!(
                            "Rejected non-directory ancestor while extracting '{}'.",
                            rel_path.display()
                        ),
                    ));
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => {
                return Err(MacosUpdateError::new(
                    ERR_MACOS_TAR_UNSAFE,
                    format!(
                        "Failed to inspect staging path '{}': {err}",
                        current.display()
                    ),
                ));
            }
        }
    }
    Ok(())
}

fn create_dirs_no_symlink(root: &Path, rel_dir: &Path) -> Result<(), MacosUpdateError> {
    let mut current = root.to_path_buf();
    for comp in rel_dir.components() {
        let Component::Normal(part) = comp else {
            return Err(MacosUpdateError::new(
                ERR_MACOS_TAR_UNSAFE,
                format!(
                    "Unexpected non-normal directory component in '{}'.",
                    rel_dir.display()
                ),
            ));
        };
        current.push(part);
        match fs::symlink_metadata(&current) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    return Err(MacosUpdateError::new(
                        ERR_MACOS_TAR_UNSAFE,
                        format!(
                            "Rejected symlink or non-directory component at '{}'.",
                            rel_dir.display()
                        ),
                    ));
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                fs::create_dir(&current).map_err(|create_err| {
                    MacosUpdateError::new(
                        ERR_MACOS_TAR_UNSAFE,
                        format!("Failed to create extracted directory: {create_err}"),
                    )
                })?;
            }
            Err(err) => {
                return Err(MacosUpdateError::new(
                    ERR_MACOS_TAR_UNSAFE,
                    format!("Failed to inspect directory '{}': {err}", current.display()),
                ));
            }
        }
    }
    Ok(())
}

fn open_exclusive_extracted_file(dest_path: &Path) -> Result<File, MacosUpdateError> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    opts.open(dest_path).map_err(|err| {
        MacosUpdateError::new(
            ERR_MACOS_TAR_UNSAFE,
            format!(
                "Refused duplicate or symlink-targeted extracted file '{}': {err}",
                dest_path.display()
            ),
        )
    })
}

/// Safely extracts a verified `.app.tar.gz` from an open file path into `staging_dir`,
/// validates bundle metadata, executable bit, and macOS code signature.
pub fn extract_and_verify_app_tar_gz(
    archive_path: &Path,
    staging_dir: &Path,
    expected_version: &str,
) -> Result<PathBuf, MacosUpdateError> {
    let mut archive_file = File::open(archive_path).map_err(|err| {
        MacosUpdateError::new(
            ERR_MACOS_TAR_UNSAFE,
            format!("Failed to open .app.tar.gz archive: {err}"),
        )
    })?;
    extract_and_verify_app_tar_gz_from_file_with_options(
        &mut archive_file,
        staging_dir,
        expected_version,
        MAX_EXTRACTED_BUNDLE_BYTES,
        true,
    )
}

/// Safely extracts and verifies a `.app.tar.gz` directly from an already-opened,
/// hash-verified `File` handle (preventing path re-open TOCTOU).
pub fn extract_and_verify_app_tar_gz_from_file(
    archive_file: &mut File,
    staging_dir: &Path,
    expected_version: &str,
) -> Result<PathBuf, MacosUpdateError> {
    extract_and_verify_app_tar_gz_from_file_with_options(
        archive_file,
        staging_dir,
        expected_version,
        MAX_EXTRACTED_BUNDLE_BYTES,
        true,
    )
}

/// Configurable extraction entry point for unit testing (allows custom byte limit).
pub fn extract_and_verify_app_tar_gz_with_limit(
    archive_path: &Path,
    staging_dir: &Path,
    expected_version: &str,
    max_extracted_bytes: u64,
) -> Result<PathBuf, MacosUpdateError> {
    let mut archive_file = File::open(archive_path).map_err(|err| {
        MacosUpdateError::new(
            ERR_MACOS_TAR_UNSAFE,
            format!("Failed to open .app.tar.gz archive: {err}"),
        )
    })?;
    extract_and_verify_app_tar_gz_from_file_with_options(
        &mut archive_file,
        staging_dir,
        expected_version,
        max_extracted_bytes,
        true,
    )
}

/// Internal FD-based extraction entry point with configurable size ceiling and
/// code-signature verification toggle (production entry points always pass `true`).
pub fn extract_and_verify_app_tar_gz_from_file_with_options(
    archive_file: &mut File,
    staging_dir: &Path,
    expected_version: &str,
    max_extracted_bytes: u64,
    require_codesign: bool,
) -> Result<PathBuf, MacosUpdateError> {
    if !staging_dir.exists() {
        create_exclusive_private_dir(staging_dir)?;
    } else {
        let meta = fs::symlink_metadata(staging_dir).map_err(|err| {
            MacosUpdateError::new(
                ERR_MACOS_TAR_UNSAFE,
                format!("Failed to inspect staging directory: {err}"),
            )
        })?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(MacosUpdateError::new(
                ERR_MACOS_TAR_UNSAFE,
                "Staging directory must be a real non-symlink directory.",
            ));
        }
    }

    archive_file.seek(SeekFrom::Start(0)).map_err(|err| {
        MacosUpdateError::new(
            ERR_MACOS_TAR_UNSAFE,
            format!("Failed to rewind verified .app.tar.gz file handle: {err}"),
        )
    })?;

    let decoder = GzDecoder::new(&mut *archive_file);
    let mut archive = Archive::new(decoder);

    let entries = archive.entries().map_err(|err| {
        MacosUpdateError::new(
            ERR_MACOS_TAR_UNSAFE,
            format!("Failed to read tar.gz entries: {err}"),
        )
    })?;

    let mut total_extracted: u64 = 0;
    let mut entry_count: usize = 0;
    let mut saw_bundle_entry = false;
    let mut seen_entry_paths: HashSet<PathBuf> = HashSet::new();
    let mut pending_symlinks: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut pending_hardlinks: Vec<(PathBuf, PathBuf)> = Vec::new();

    // Phase 1: Extract directories and regular files exclusively with strict no-symlink checks.
    for entry_res in entries {
        entry_count += 1;
        if entry_count > MAX_ARCHIVE_ENTRIES {
            return Err(MacosUpdateError::new(
                ERR_MACOS_TAR_UNSAFE,
                format!("Archive exceeds maximum entry count ({MAX_ARCHIVE_ENTRIES})."),
            ));
        }

        let mut entry = entry_res.map_err(|err| {
            MacosUpdateError::new(ERR_MACOS_TAR_UNSAFE, format!("Malformed tar entry: {err}"))
        })?;

        let raw_path = entry
            .path()
            .map_err(|err| {
                MacosUpdateError::new(
                    ERR_MACOS_TAR_UNSAFE,
                    format!("Invalid tar entry path: {err}"),
                )
            })?
            .into_owned();

        // Skip root dot entry if present (e.g. "./")
        if raw_path == Path::new(".") || raw_path == Path::new("./") {
            continue;
        }

        let rel_path = sanitize_bundle_relative_path(&raw_path)?;
        saw_bundle_entry = true;
        let entry_type = entry.header().entry_type();

        match entry_type {
            EntryType::Directory => {
                create_dirs_no_symlink(staging_dir, &rel_path)?;
            }
            EntryType::Regular | EntryType::Continuous => {
                if !seen_entry_paths.insert(rel_path.clone()) {
                    return Err(MacosUpdateError::new(
                        ERR_MACOS_TAR_UNSAFE,
                        format!(
                            "Rejected duplicate tar file entry: '{}'.",
                            rel_path.display()
                        ),
                    ));
                }
                let declared_size = entry.size();
                if total_extracted.saturating_add(declared_size) > max_extracted_bytes {
                    return Err(MacosUpdateError::new(
                        ERR_MACOS_TAR_UNSAFE,
                        format!(
                            "Archive exceeds maximum extracted size limit ({max_extracted_bytes} bytes)."
                        ),
                    ));
                }

                ensure_no_symlink_components_under(staging_dir, &rel_path, true)?;
                if let Some(parent_rel) = rel_path.parent() {
                    if !parent_rel.as_os_str().is_empty() {
                        create_dirs_no_symlink(staging_dir, parent_rel)?;
                    }
                }

                let dest_path = staging_dir.join(&rel_path);
                let remaining = max_extracted_bytes.saturating_sub(total_extracted);
                let mut out = open_exclusive_extracted_file(&dest_path)?;

                // Read up to remaining + 1 bytes to catch spoofed headers.
                let mut limited = (&mut entry).take(remaining.saturating_add(1));
                let copied = io::copy(&mut limited, &mut out).map_err(|err| {
                    MacosUpdateError::new(
                        ERR_MACOS_TAR_UNSAFE,
                        format!("Failed to extract file payload: {err}"),
                    )
                })?;
                if copied > remaining {
                    return Err(MacosUpdateError::new(
                        ERR_MACOS_TAR_UNSAFE,
                        format!(
                            "Archive payload exceeded maximum extracted size limit ({max_extracted_bytes} bytes)."
                        ),
                    ));
                }
                total_extracted = total_extracted.saturating_add(copied);

                #[cfg(unix)]
                if let Ok(mode) = entry.header().mode() {
                    use std::os::unix::fs::PermissionsExt;
                    // Strip setuid/setgid/sticky bits; keep rwx permissions only.
                    let safe_mode = mode & 0o777;
                    let _ = fs::set_permissions(&dest_path, fs::Permissions::from_mode(safe_mode));
                }
            }
            EntryType::Symlink => {
                if !seen_entry_paths.insert(rel_path.clone()) {
                    return Err(MacosUpdateError::new(
                        ERR_MACOS_TAR_UNSAFE,
                        format!(
                            "Rejected duplicate tar symlink entry: '{}'.",
                            rel_path.display()
                        ),
                    ));
                }
                let link_target = entry
                    .link_name()
                    .map_err(|err| {
                        MacosUpdateError::new(
                            ERR_MACOS_TAR_UNSAFE,
                            format!("Invalid symlink target in archive: {err}"),
                        )
                    })?
                    .ok_or_else(|| {
                        MacosUpdateError::new(
                            ERR_MACOS_TAR_UNSAFE,
                            "Symlink entry is missing target path.",
                        )
                    })?
                    .into_owned();

                validate_internal_symlink(&rel_path, &link_target)?;
                pending_symlinks.push((rel_path, link_target));
            }
            EntryType::Link => {
                if !seen_entry_paths.insert(rel_path.clone()) {
                    return Err(MacosUpdateError::new(
                        ERR_MACOS_TAR_UNSAFE,
                        format!(
                            "Rejected duplicate tar hardlink entry: '{}'.",
                            rel_path.display()
                        ),
                    ));
                }
                let link_target = entry
                    .link_name()
                    .map_err(|err| {
                        MacosUpdateError::new(
                            ERR_MACOS_TAR_UNSAFE,
                            format!("Invalid hardlink target in archive: {err}"),
                        )
                    })?
                    .ok_or_else(|| {
                        MacosUpdateError::new(
                            ERR_MACOS_TAR_UNSAFE,
                            "Hardlink entry is missing target path.",
                        )
                    })?
                    .into_owned();

                let safe_target_rel = sanitize_bundle_relative_path(&link_target)?;
                pending_hardlinks.push((rel_path, safe_target_rel));
            }
            EntryType::XHeader
            | EntryType::XGlobalHeader
            | EntryType::GNULongName
            | EntryType::GNULongLink => {
                // Handled transparently by tar crate metadata headers.
            }
            other => {
                return Err(MacosUpdateError::new(
                    ERR_MACOS_TAR_UNSAFE,
                    format!("Rejected unsupported tar entry type: {other:?}"),
                ));
            }
        }
    }

    if !saw_bundle_entry {
        return Err(MacosUpdateError::new(
            ERR_MACOS_BUNDLE_INVALID,
            "Archive did not contain an EOStage.app bundle.",
        ));
    }

    let extracted_app = staging_dir.join(EOSTAGE_MACOS_APP_NAME);
    let app_meta = fs::symlink_metadata(&extracted_app).map_err(|_| {
        MacosUpdateError::new(
            ERR_MACOS_BUNDLE_INVALID,
            "Extracted archive is missing top-level EOStage.app directory.",
        )
    })?;
    if app_meta.file_type().is_symlink() || !app_meta.is_dir() {
        return Err(MacosUpdateError::new(
            ERR_MACOS_BUNDLE_INVALID,
            "Extracted EOStage.app must be a real non-symlink directory.",
        ));
    }

    let canonical_app_root = fs::canonicalize(&extracted_app).map_err(|err| {
        MacosUpdateError::new(
            ERR_MACOS_TAR_UNSAFE,
            format!("Failed to canonicalize extracted bundle root: {err}"),
        )
    })?;

    // Phase 2: Create internal hardlinks only to real non-symlink regular files inside EOStage.app.
    for (rel_path, target_rel) in &pending_hardlinks {
        ensure_no_symlink_components_under(staging_dir, target_rel, true)?;
        let target_abs = staging_dir.join(target_rel);
        let target_meta = fs::symlink_metadata(&target_abs).map_err(|_| {
            MacosUpdateError::new(
                ERR_MACOS_TAR_UNSAFE,
                "Hardlink target does not exist inside extracted bundle.",
            )
        })?;
        if target_meta.file_type().is_symlink() || !target_meta.is_file() {
            return Err(MacosUpdateError::new(
                ERR_MACOS_TAR_UNSAFE,
                "Hardlink target must be a regular non-symlink file inside extracted bundle.",
            ));
        }

        ensure_no_symlink_components_under(staging_dir, rel_path, true)?;
        if let Some(parent_rel) = rel_path.parent() {
            if !parent_rel.as_os_str().is_empty() {
                create_dirs_no_symlink(staging_dir, parent_rel)?;
            }
        }
        let dest_path = staging_dir.join(rel_path);
        if dest_path.symlink_metadata().is_ok() {
            return Err(MacosUpdateError::new(
                ERR_MACOS_TAR_UNSAFE,
                format!(
                    "Refused hardlink over existing path '{}'.",
                    rel_path.display()
                ),
            ));
        }
        fs::hard_link(&target_abs, &dest_path).map_err(|err| {
            MacosUpdateError::new(
                ERR_MACOS_TAR_UNSAFE,
                format!("Failed to create internal hardlink: {err}"),
            )
        })?;
    }

    // Phase 3: Create deferred symlinks only after verifying ancestors are real directories.
    for (rel_path, link_target) in &pending_symlinks {
        ensure_no_symlink_components_under(staging_dir, rel_path, true)?;
        if let Some(parent_rel) = rel_path.parent() {
            if !parent_rel.as_os_str().is_empty() {
                create_dirs_no_symlink(staging_dir, parent_rel)?;
            }
        }
        let dest_path = staging_dir.join(rel_path);
        if dest_path.symlink_metadata().is_ok() {
            return Err(MacosUpdateError::new(
                ERR_MACOS_TAR_UNSAFE,
                format!(
                    "Refused symlink over existing path '{}'.",
                    rel_path.display()
                ),
            ));
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(link_target, &dest_path).map_err(|err| {
                MacosUpdateError::new(
                    ERR_MACOS_TAR_UNSAFE,
                    format!("Failed to create internal symlink: {err}"),
                )
            })?;
        }
        #[cfg(not(unix))]
        {
            let _ = link_target;
        }
    }

    // Phase 4: Verify no symlink (including chained symlinks) escapes canonical EOStage.app.
    #[cfg(unix)]
    for (rel_path, _link_target) in &pending_symlinks {
        let symlink_abs = staging_dir.join(rel_path);
        verify_resolved_symlink_stays_inside(&canonical_app_root, &symlink_abs)?;
    }

    let info = read_bundle_info_plist_full(&extracted_app)?;
    if info.bundle_id != EOSTAGE_MACOS_BUNDLE_ID {
        return Err(MacosUpdateError::new(
            ERR_MACOS_BUNDLE_INVALID,
            format!(
                "Extracted bundle CFBundleIdentifier '{}' does not match '{}'.",
                info.bundle_id, EOSTAGE_MACOS_BUNDLE_ID
            ),
        ));
    }

    let norm_expected = expected_version.trim().trim_start_matches('v');
    let norm_actual = info.short_version.trim().trim_start_matches('v');
    if !norm_expected.is_empty() && norm_actual != norm_expected {
        return Err(MacosUpdateError::new(
            ERR_MACOS_BUNDLE_INVALID,
            format!(
                "Extracted bundle version '{}' does not match expected target version '{}'.",
                info.short_version, expected_version
            ),
        ));
    }

    verify_bundle_executable(&extracted_app, &info.executable)?;

    clear_macos_quarantine_xattr(&extracted_app);

    if require_codesign {
        verify_macos_bundle_codesign(&extracted_app)?;
    }

    let _ = canonical_app_root;
    Ok(extracted_app)
}

#[cfg(unix)]
fn push_relative_components_front(
    queue: &mut VecDeque<std::ffi::OsString>,
    rel_target: &Path,
) -> Result<(), MacosUpdateError> {
    let mut parts: Vec<std::ffi::OsString> = Vec::new();
    for comp in rel_target.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => parts.push(std::ffi::OsString::from("..")),
            Component::Normal(p) => parts.push(p.to_os_string()),
            Component::RootDir | Component::Prefix(_) => {
                return Err(MacosUpdateError::new(
                    ERR_MACOS_TAR_UNSAFE,
                    "Rejected rooted symlink target inside extracted bundle.",
                ));
            }
        }
    }
    for part in parts.into_iter().rev() {
        queue.push_front(part);
    }
    Ok(())
}

#[cfg(unix)]
fn verify_resolved_symlink_stays_inside(
    canonical_app_root: &Path,
    start_path: &Path,
) -> Result<(), MacosUpdateError> {
    let start_parent = start_path.parent().ok_or_else(|| {
        MacosUpdateError::new(ERR_MACOS_TAR_UNSAFE, "Symlink has no parent directory.")
    })?;
    let canonical_start_parent = fs::canonicalize(start_parent).map_err(|err| {
        MacosUpdateError::new(
            ERR_MACOS_TAR_UNSAFE,
            format!("Failed to canonicalize symlink parent directory: {err}"),
        )
    })?;
    if !canonical_start_parent.starts_with(canonical_app_root) {
        return Err(MacosUpdateError::new(
            ERR_MACOS_TAR_UNSAFE,
            format!(
                "Rejected symlink whose parent escapes extracted bundle: '{}'.",
                start_path.display()
            ),
        ));
    }

    let start_name = start_path
        .file_name()
        .ok_or_else(|| MacosUpdateError::new(ERR_MACOS_TAR_UNSAFE, "Symlink has no file name."))?;

    let mut cur = canonical_start_parent;
    let mut queue: VecDeque<std::ffi::OsString> = VecDeque::new();
    queue.push_back(start_name.to_os_string());
    let mut remaining_depth = MAX_SYMLINK_CHAIN_DEPTH;

    // Resolve one path component at a time from disk, dereferencing every symlink
    // component BEFORE applying any subsequent `..` hop and enforcing containment
    // inside `canonical_app_root` at every single step (even for non-existent paths).
    while let Some(part) = queue.pop_front() {
        if part == "." {
            continue;
        }
        if part == ".." {
            if !cur.pop() || !cur.starts_with(canonical_app_root) {
                return Err(MacosUpdateError::new(
                    ERR_MACOS_TAR_UNSAFE,
                    format!(
                        "Rejected chained symlink escaping extracted bundle at '{}'.",
                        start_path.display()
                    ),
                ));
            }
            continue;
        }

        cur.push(&part);
        if !cur.starts_with(canonical_app_root) {
            return Err(MacosUpdateError::new(
                ERR_MACOS_TAR_UNSAFE,
                format!(
                    "Rejected symlink resolving outside extracted bundle at '{}'.",
                    start_path.display()
                ),
            ));
        }

        if let Ok(meta) = fs::symlink_metadata(&cur) {
            if meta.file_type().is_symlink() {
                if remaining_depth == 0 {
                    return Err(MacosUpdateError::new(
                        ERR_MACOS_TAR_UNSAFE,
                        format!(
                            "Rejected symlink chain exceeding max depth ({MAX_SYMLINK_CHAIN_DEPTH}) at '{}'.",
                            start_path.display()
                        ),
                    ));
                }
                remaining_depth -= 1;

                let link_target = fs::read_link(&cur).map_err(|err| {
                    MacosUpdateError::new(
                        ERR_MACOS_TAR_UNSAFE,
                        format!("Failed to inspect extracted symlink: {err}"),
                    )
                })?;
                if link_target.is_absolute() {
                    return Err(MacosUpdateError::new(
                        ERR_MACOS_TAR_UNSAFE,
                        "Rejected absolute symlink inside extracted bundle.",
                    ));
                }

                cur.pop();
                if !cur.starts_with(canonical_app_root) {
                    return Err(MacosUpdateError::new(
                        ERR_MACOS_TAR_UNSAFE,
                        format!(
                            "Rejected symlink parent escaping extracted bundle at '{}'.",
                            start_path.display()
                        ),
                    ));
                }
                push_relative_components_front(&mut queue, &link_target)?;
            }
        }
    }

    Ok(())
}

fn verify_bundle_executable(app_bundle: &Path, executable: &str) -> Result<(), MacosUpdateError> {
    if executable.trim().is_empty()
        || executable.contains('/')
        || executable.contains('\\')
        || executable.contains("..")
    {
        return Err(MacosUpdateError::new(
            ERR_MACOS_BUNDLE_INVALID,
            format!("Invalid CFBundleExecutable value '{executable}'."),
        ));
    }

    let macos_dir = app_bundle.join("Contents").join("MacOS");
    let macos_meta = fs::symlink_metadata(&macos_dir).map_err(|err| {
        MacosUpdateError::new(
            ERR_MACOS_BUNDLE_INVALID,
            format!("Bundle is missing Contents/MacOS directory: {err}"),
        )
    })?;
    if macos_meta.file_type().is_symlink() || !macos_meta.is_dir() {
        return Err(MacosUpdateError::new(
            ERR_MACOS_BUNDLE_INVALID,
            "Bundle Contents/MacOS must be a real non-symlink directory.",
        ));
    }

    let exe_path = macos_dir.join(executable);
    let exe_meta = fs::symlink_metadata(&exe_path).map_err(|err| {
        MacosUpdateError::new(
            ERR_MACOS_BUNDLE_INVALID,
            format!("Bundle executable Contents/MacOS/{executable} is missing: {err}"),
        )
    })?;
    if exe_meta.file_type().is_symlink() || !exe_meta.is_file() {
        return Err(MacosUpdateError::new(
            ERR_MACOS_BUNDLE_INVALID,
            format!(
                "Bundle executable Contents/MacOS/{executable} must be a regular non-symlink file."
            ),
        ));
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if (exe_meta.permissions().mode() & 0o111) == 0 {
            return Err(MacosUpdateError::new(
                ERR_MACOS_BUNDLE_INVALID,
                format!("Bundle executable Contents/MacOS/{executable} is not executable."),
            ));
        }
    }

    Ok(())
}

fn verify_macos_bundle_codesign(app_bundle: &Path) -> Result<(), MacosUpdateError> {
    #[cfg(target_os = "macos")]
    {
        let output = Command::new("/usr/bin/codesign")
            .args(["--verify", "--deep", "--strict"])
            .arg(app_bundle)
            .stdin(Stdio::null())
            .output()
            .map_err(|err| {
                MacosUpdateError::new(
                    ERR_MACOS_BUNDLE_INVALID,
                    format!("Failed to invoke /usr/bin/codesign to verify bundle: {err}"),
                )
            })?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(MacosUpdateError::new(
                ERR_MACOS_BUNDLE_INVALID,
                format!(
                    "Extracted bundle failed codesign --verify --deep --strict: {}",
                    stderr.trim()
                ),
            ));
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = app_bundle;
    }
    Ok(())
}

/// Validates that a tar entry path is relative, contains no `..` or root prefixes,
/// and stays strictly inside the single top-level `EOStage.app/` directory.
fn sanitize_bundle_relative_path(raw: &Path) -> Result<PathBuf, MacosUpdateError> {
    if raw.is_absolute() {
        return Err(MacosUpdateError::new(
            ERR_MACOS_TAR_UNSAFE,
            format!("Rejected absolute tar path: '{}'", raw.display()),
        ));
    }

    let mut clean = PathBuf::new();
    for comp in raw.components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(part) => clean.push(part),
            Component::ParentDir => {
                return Err(MacosUpdateError::new(
                    ERR_MACOS_TAR_UNSAFE,
                    format!("Rejected parent-traversal tar path: '{}'", raw.display()),
                ));
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(MacosUpdateError::new(
                    ERR_MACOS_TAR_UNSAFE,
                    format!("Rejected rooted tar path: '{}'", raw.display()),
                ));
            }
        }
    }

    let first = clean.components().next().ok_or_else(|| {
        MacosUpdateError::new(ERR_MACOS_TAR_UNSAFE, "Rejected empty tar entry path.")
    })?;
    if first != Component::Normal(EOSTAGE_MACOS_APP_NAME.as_ref()) {
        return Err(MacosUpdateError::new(
            ERR_MACOS_TAR_UNSAFE,
            format!(
                "Rejected tar entry outside '{}': '{}'",
                EOSTAGE_MACOS_APP_NAME,
                raw.display()
            ),
        ));
    }

    Ok(clean)
}

/// Validates that a symlink inside the bundle is relative and resolves strictly
/// inside `EOStage.app/`.
fn validate_internal_symlink(
    entry_rel_path: &Path,
    link_target: &Path,
) -> Result<(), MacosUpdateError> {
    if link_target.is_absolute() {
        return Err(MacosUpdateError::new(
            ERR_MACOS_TAR_UNSAFE,
            format!(
                "Rejected absolute symlink target '{}' at '{}'.",
                link_target.display(),
                entry_rel_path.display()
            ),
        ));
    }

    let mut stack: Vec<std::ffi::OsString> = Vec::new();
    if let Some(parent) = entry_rel_path.parent() {
        for comp in parent.components() {
            if let Component::Normal(part) = comp {
                stack.push(part.to_os_string());
            }
        }
    }

    for comp in link_target.components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(part) => stack.push(part.to_os_string()),
            Component::ParentDir => {
                if stack.len() <= 1 {
                    return Err(MacosUpdateError::new(
                        ERR_MACOS_TAR_UNSAFE,
                        format!(
                            "Rejected external symlink escape '{}' at '{}'.",
                            link_target.display(),
                            entry_rel_path.display()
                        ),
                    ));
                }
                stack.pop();
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(MacosUpdateError::new(
                    ERR_MACOS_TAR_UNSAFE,
                    format!(
                        "Rejected rooted symlink target '{}' at '{}'.",
                        link_target.display(),
                        entry_rel_path.display()
                    ),
                ));
            }
        }
    }

    if stack.first().and_then(|s| s.to_str()) != Some(EOSTAGE_MACOS_APP_NAME) {
        return Err(MacosUpdateError::new(
            ERR_MACOS_TAR_UNSAFE,
            format!(
                "Rejected symlink resolving outside '{}': '{}'.",
                EOSTAGE_MACOS_APP_NAME,
                link_target.display()
            ),
        ));
    }

    Ok(())
}

fn clear_macos_quarantine_xattr(app_bundle: &Path) {
    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("/usr/bin/xattr")
            .args(["-dr", "com.apple.quarantine"])
            .arg(app_bundle)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = app_bundle;
    }
}

/// Builds the detached POSIX `/bin/sh` atomic swap helper script.
///
/// All runtime paths are passed as positional arguments (`$1`..`$5`) so no
/// shell-escaping or string interpolation of filesystem paths is needed.
/// `LOG_FILE` is pre-created `0o600` inside the exclusive `0o700` `STAGING_ROOT`.
pub fn build_atomic_swap_helper_script() -> &'static str {
    r#"#!/bin/sh
set -eu

OLD_PID="$1"
TARGET_APP="$2"
STAGED_APP="$3"
STAGING_ROOT="$4"
LOG_FILE="$5"

# Record helper PID inside the exclusive 0700 staging dir so startup cleanup skips active swaps.
printf '%s\n' "$$" > "${STAGING_ROOT}/helper.pid"
exec >>"$LOG_FILE" 2>&1

log() {
    printf '[%s] %s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ 2>/dev/null || echo now)" "$1"
}

log "EOStage macOS atomic swap helper started (pid=$$, waiting for old_pid=$OLD_PID)"

# 1. Wait up to 15 seconds for the old app process to exit cleanly.
WAIT_COUNT=0
while kill -0 "$OLD_PID" 2>/dev/null; do
    WAIT_COUNT=$((WAIT_COUNT + 1))
    if [ "$WAIT_COUNT" -ge 30 ]; then
        log "Old process $OLD_PID still alive after 15s; aborting swap to avoid corruption."
        exit 1
    fi
    sleep 0.5
done

BACKUP_APP="${TARGET_APP}.eostage-update.bak"
NEW_SIBLING="${TARGET_APP}.eostage-new"

# 2. Clean up any stale sibling paths from an earlier interrupted run.
rm -rf "$NEW_SIBLING" "$BACKUP_APP"

# 3. Move staged app into the same parent directory as TARGET_APP to avoid EXDEV.
if ! mv "$STAGED_APP" "$NEW_SIBLING"; then
    log "Failed to move staged bundle into target parent directory; target untouched."
    exit 1
fi

# 4. Atomic swap with automatic rollback on failure.
if ! mv "$TARGET_APP" "$BACKUP_APP"; then
    log "Failed to move current bundle to backup; cleaning up staged sibling."
    rm -rf "$NEW_SIBLING"
    exit 1
fi
# Refresh backup mtime so startup cleanup age thresholds never mistake a fresh swap for stale.
touch "$BACKUP_APP" || true

if ! mv "$NEW_SIBLING" "$TARGET_APP"; then
    log "Failed to move new bundle into place; rolling back backup."
    mv "$BACKUP_APP" "$TARGET_APP" || true
    exit 1
fi

# 5. Relaunch updated app; roll back and relaunch old app if launch fails.
if ! open -n "$TARGET_APP"; then
    log "open -n failed for updated bundle; rolling back to previous version."
    rm -rf "$TARGET_APP"
    if mv "$BACKUP_APP" "$TARGET_APP"; then
        open -n "$TARGET_APP" || true
    fi
    exit 1
fi

# 6. Success: remove backup and temporary staging directory.
rm -rf "$BACKUP_APP" "$STAGING_ROOT"
log "Atomic swap and relaunch completed successfully."
exit 0
"#
}

/// Prepares an exclusive `0o700` staging directory under `staging_parent`, extracts
/// and verifies the `.app.tar.gz` from an already-verified `File` handle, pre-creates
/// the `0o600` log file and `0o700` swap helper inside that private directory, and
/// spawns the helper detached (`setsid`).
pub fn stage_and_launch_macos_self_update_from_file(
    archive_file: &mut File,
    target_app: &Path,
    expected_version: &str,
    staging_parent: &Path,
) -> Result<MacosSwapLaunchOutcome, MacosUpdateError> {
    let verified_target = preflight_check_bundle_path(target_app)?;

    let parent_meta = fs::symlink_metadata(staging_parent).map_err(|err| {
        MacosUpdateError::new(
            ERR_MACOS_SWAP_SPAWN_FAILED,
            format!("Unable to inspect staging parent directory: {err}"),
        )
    })?;
    if parent_meta.file_type().is_symlink() || !parent_meta.is_dir() {
        return Err(MacosUpdateError::new(
            ERR_MACOS_SWAP_SPAWN_FAILED,
            "Staging parent directory must be a real non-symlink directory.",
        ));
    }

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let staging_dir = staging_parent.join(format!(
        "{}{}-{}",
        STAGING_DIR_PREFIX,
        std::process::id(),
        nanos
    ));
    create_exclusive_private_dir(&staging_dir)?;

    struct StagingCleanupGuard {
        dir: PathBuf,
        armed: bool,
    }
    impl Drop for StagingCleanupGuard {
        fn drop(&mut self) {
            if self.armed {
                let _ = fs::remove_dir_all(&self.dir);
            }
        }
    }
    let mut cleanup_guard = StagingCleanupGuard {
        dir: staging_dir.clone(),
        armed: true,
    };

    let staged_app =
        extract_and_verify_app_tar_gz_from_file(archive_file, &staging_dir, expected_version)?;

    let helper_script = staging_dir.join("eostage-apply-update.sh");
    let log_file = staging_dir.join(SWAP_LOG_FILENAME);

    {
        let mut log_opts = OpenOptions::new();
        log_opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            log_opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        let _log = log_opts.open(&log_file).map_err(|err| {
            MacosUpdateError::new(
                ERR_MACOS_SWAP_SPAWN_FAILED,
                format!("Failed to pre-create private swap log file: {err}"),
            )
        })?;
    }

    {
        let mut script_opts = OpenOptions::new();
        script_opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            script_opts.mode(0o700).custom_flags(libc::O_NOFOLLOW);
        }
        let mut f = script_opts.open(&helper_script).map_err(|err| {
            MacosUpdateError::new(
                ERR_MACOS_SWAP_SPAWN_FAILED,
                format!("Failed to write swap helper script: {err}"),
            )
        })?;
        f.write_all(build_atomic_swap_helper_script().as_bytes())
            .map_err(|err| {
                MacosUpdateError::new(
                    ERR_MACOS_SWAP_SPAWN_FAILED,
                    format!("Failed to populate swap helper script: {err}"),
                )
            })?;
    }

    let mut cmd = Command::new("/bin/sh");
    cmd.arg(&helper_script)
        .arg(std::process::id().to_string())
        .arg(&verified_target)
        .arg(&staged_app)
        .arg(&staging_dir)
        .arg(&log_file)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }

    cmd.spawn().map_err(|err| {
        MacosUpdateError::new(
            ERR_MACOS_SWAP_SPAWN_FAILED,
            format!("Failed to spawn detached macOS swap helper: {err}"),
        )
    })?;

    cleanup_guard.armed = false;
    Ok(MacosSwapLaunchOutcome {
        target_app: verified_target,
        staging_dir,
        helper_script,
        log_file,
    })
}

/// Checks whether a staging directory contains a `helper.pid` pointing to a live process.
fn has_active_helper_pid(staging_dir: &Path) -> bool {
    let pid_path = staging_dir.join(HELPER_PID_FILENAME);
    let Ok(text) = fs::read_to_string(&pid_path) else {
        return false;
    };
    let Ok(pid) = text.trim().parse::<i32>() else {
        return false;
    };
    if pid <= 0 {
        return false;
    }
    #[cfg(unix)]
    {
        unsafe { libc::kill(pid, 0) == 0 }
    }
    #[cfg(not(unix))]
    {
        false
    }
}

fn is_older_than(path: &Path, min_age: Duration) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    let Ok(modified) = meta.modified() else {
        return false;
    };
    let now = SystemTime::now();
    let mtime_old = now.duration_since(modified).is_ok_and(|age| age >= min_age);
    #[cfg(unix)]
    {
        if !mtime_old {
            return false;
        }
        use std::os::unix::fs::MetadataExt;
        let ctime_secs = meta.ctime();
        if ctime_secs > 0 {
            let ctime_nanos = meta.ctime_nsec().max(0) as u32;
            let ctime = UNIX_EPOCH + Duration::new(ctime_secs as u64, ctime_nanos);
            if !now.duration_since(ctime).is_ok_and(|age| age >= min_age) {
                return false;
            }
        }
        true
    }
    #[cfg(not(unix))]
    {
        mtime_old
    }
}

/// Cleans up stale `.eostage-update.bak`, `.eostage-new`, and temporary staging
/// directories older than `STALE_ARTIFACT_MIN_AGE` with no live swap helper PID.
/// Best-effort and non-fatal so startup never races an active swap or blocks launch.
pub fn cleanup_stale_macos_update_artifacts() -> usize {
    cleanup_stale_macos_update_artifacts_in(None, STALE_ARTIFACT_MIN_AGE)
}

pub fn cleanup_stale_macos_update_artifacts_with_age(min_age: Duration) -> usize {
    cleanup_stale_macos_update_artifacts_in(None, min_age)
}

/// Cleans up stale staging directories in `staging_parent` (typically
/// `<app_data_dir>/macos-update-staging`) and `std::env::temp_dir()`, skipping
/// backup/new sibling cleanup whenever any live swap helper PID is detected.
pub fn cleanup_stale_macos_update_artifacts_in(
    staging_parent: Option<&Path>,
    min_age: Duration,
) -> usize {
    let mut removed = 0;
    let mut has_live_helper = false;

    if let Some(parent) = staging_parent {
        let (stage_removed, live) = cleanup_stale_staging_dirs_in_dir(parent, min_age);
        removed += stage_removed;
        has_live_helper |= live;
    }

    let tmp_dir = std::env::temp_dir();
    if staging_parent != Some(tmp_dir.as_path()) {
        let (tmp_removed, live) = cleanup_stale_staging_dirs_in_dir(&tmp_dir, min_age);
        removed += tmp_removed;
        has_live_helper |= live;
    }

    if !has_live_helper {
        if let Some(app_bundle) = detect_current_app_bundle() {
            if let (Some(parent), Some(app_name)) = (
                app_bundle.parent(),
                app_bundle.file_name().and_then(|s| s.to_str()),
            ) {
                removed += cleanup_stale_artifacts_in_dir_with_age(parent, app_name, min_age);
            }
        }
    }

    removed
}

/// Removes stale `eostage-macos-stage-*` directories inside `root` older than `min_age`
/// whose `helper.pid` (if any) is not alive. Returns `(removed_count, saw_live_helper)`.
pub fn cleanup_stale_staging_dirs_in_dir(root: &Path, min_age: Duration) -> (usize, bool) {
    let mut removed = 0;
    let mut saw_live_helper = false;
    if let Ok(entries) = fs::read_dir(root) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            if !name_str.starts_with(STAGING_DIR_PREFIX) {
                continue;
            }
            let path = entry.path();
            if has_active_helper_pid(&path) {
                saw_live_helper = true;
                continue;
            }
            if !is_older_than(&path, min_age) {
                continue;
            }
            if fs::remove_dir_all(&path).is_ok() {
                removed += 1;
            }
        }
    }
    (removed, saw_live_helper)
}

/// Removes stale `<app_name>.eostage-update.bak` and `<app_name>.eostage-new`
/// inside `parent_dir`.
pub fn cleanup_stale_artifacts_in_dir(parent_dir: &Path, app_name: &str) -> usize {
    cleanup_stale_artifacts_in_dir_with_age(parent_dir, app_name, Duration::ZERO)
}

/// Removes stale `<app_name>.eostage-update.bak` and `<app_name>.eostage-new`
/// inside `parent_dir` only when older than `min_age`.
pub fn cleanup_stale_artifacts_in_dir_with_age(
    parent_dir: &Path,
    app_name: &str,
    min_age: Duration,
) -> usize {
    let mut removed = 0;
    for suffix in [BACKUP_SUFFIX, NEW_STAGING_SUFFIX] {
        let candidate = parent_dir.join(format!("{app_name}{suffix}"));
        if candidate.symlink_metadata().is_ok() && is_older_than(&candidate, min_age) {
            let ok = if candidate.is_dir() {
                fs::remove_dir_all(&candidate).is_ok()
            } else {
                fs::remove_file(&candidate).is_ok()
            };
            if ok {
                removed += 1;
            }
        }
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use tar::{Builder, Header};

    fn unique_test_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("eostage-macos-test-{tag}-{nanos}"));
        fs::create_dir_all(&dir).expect("create test dir");
        dir
    }

    fn sample_info_plist(bundle_id: &str, version: &str) -> String {
        sample_info_plist_with_exe(bundle_id, version, "EOStage")
    }

    fn sample_info_plist_with_exe(bundle_id: &str, version: &str, exe_name: &str) -> String {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key>
  <string>{bundle_id}</string>
  <key>CFBundleShortVersionString</key>
  <string>{version}</string>
  <key>CFBundleExecutable</key>
  <string>{exe_name}</string>
</dict>
</plist>
"#
        )
    }

    fn create_fake_bundle(parent: &Path, bundle_id: &str, version: &str) -> PathBuf {
        let app = parent.join(EOSTAGE_MACOS_APP_NAME);
        let macos = app.join("Contents").join("MacOS");
        fs::create_dir_all(&macos).expect("create fake bundle dirs");
        fs::write(
            app.join("Contents").join("Info.plist"),
            sample_info_plist(bundle_id, version),
        )
        .expect("write Info.plist");
        let bin = macos.join("EOStage");
        fs::write(&bin, b"#!/bin/sh\n").expect("write dummy binary");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).expect("chmod dummy bin");
        }
        app
    }

    fn write_tar_gz<F>(path: &Path, build_fn: F)
    where
        F: FnOnce(&mut Builder<GzEncoder<File>>),
    {
        let file = File::create(path).expect("create tar.gz");
        let encoder = GzEncoder::new(file, Compression::default());
        let mut builder = Builder::new(encoder);
        build_fn(&mut builder);
        let encoder = builder.into_inner().expect("finish tar");
        encoder.finish().expect("finish gzip");
    }

    fn append_file_with_mode(
        builder: &mut Builder<GzEncoder<File>>,
        path: &str,
        data: &[u8],
        mode: u32,
    ) {
        let mut header = Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(mode);
        header.set_entry_type(EntryType::Regular);
        header.set_cksum();
        builder
            .append_data(&mut header, path, data)
            .expect("append tar file");
    }

    fn append_file(builder: &mut Builder<GzEncoder<File>>, path: &str, data: &[u8]) {
        append_file_with_mode(builder, path, data, 0o644);
    }

    fn append_raw_path_entry(
        builder: &mut Builder<GzEncoder<File>>,
        raw_path: &[u8],
        entry_type: EntryType,
        link_name: Option<&[u8]>,
        data: &[u8],
    ) {
        let mut header = Header::new_gnu();
        header.set_entry_type(entry_type);
        header.set_size(data.len() as u64);
        header.set_mode(0o644);
        {
            let h_bytes = header.as_gnu_mut().expect("gnu header");
            let name_len = raw_path.len().min(h_bytes.name.len());
            h_bytes.name[..name_len].copy_from_slice(&raw_path[..name_len]);
            if let Some(link) = link_name {
                let link_len = link.len().min(h_bytes.linkname.len());
                h_bytes.linkname[..link_len].copy_from_slice(&link[..link_len]);
            }
        }
        header.set_cksum();
        builder
            .append(&header, data)
            .expect("append raw header entry");
    }

    fn extract_no_codesign(
        archive_path: &Path,
        staging_dir: &Path,
        expected_version: &str,
        max_bytes: u64,
    ) -> Result<PathBuf, MacosUpdateError> {
        let mut f = File::open(archive_path).expect("open test archive");
        extract_and_verify_app_tar_gz_from_file_with_options(
            &mut f,
            staging_dir,
            expected_version,
            max_bytes,
            false,
        )
    }

    #[test]
    fn preflight_rejects_volumes_and_app_translocation_with_dmg_fallback() {
        let vol_bundle = Path::new("/Volumes").join("EOStage").join("EOStage.app");
        let err_vol = preflight_check_bundle_path(&vol_bundle)
            .expect_err("mounted disk image bundle must trigger DMG fallback");
        assert_eq!(err_vol.code, ERR_MACOS_READONLY_BUNDLE);
        assert!(err_vol.fallback_to_dmg);

        let err_trans = preflight_check_bundle_path(Path::new(
            "/private/var/folders/xx/yy/T/AppTranslocation/12345678-1234/d/EOStage.app",
        ))
        .expect_err("/AppTranslocation/ must trigger DMG fallback");
        assert_eq!(err_trans.code, ERR_MACOS_READONLY_BUNDLE);
        assert!(err_trans.fallback_to_dmg);
    }

    #[test]
    fn preflight_accepts_writable_valid_bundle_and_rejects_wrong_bundle_id() {
        let root = unique_test_dir("preflight");
        let app = create_fake_bundle(&root, EOSTAGE_MACOS_BUNDLE_ID, "0.1.3");

        let ok = preflight_check_bundle_path(&app).expect("writable valid bundle should pass");
        assert_eq!(ok, app);

        let wrong_root = unique_test_dir("preflight-wrong-id");
        let wrong_app = create_fake_bundle(&wrong_root, "com.example.other", "0.1.3");
        let err = preflight_check_bundle_path(&wrong_app)
            .expect_err("mismatched bundle id must fall back to DMG");
        assert_eq!(err.code, ERR_MACOS_READONLY_BUNDLE);
        assert!(err.fallback_to_dmg);

        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&wrong_root);
    }

    #[test]
    fn extract_valid_bundle_with_internal_framework_symlink_succeeds() {
        let root = unique_test_dir("extract-valid");
        let archive_path = root.join("EOStage_0.1.4_aarch64.app.tar.gz");
        let staging_dir = root.join("stage");

        let plist = sample_info_plist(EOSTAGE_MACOS_BUNDLE_ID, "0.1.4");
        write_tar_gz(&archive_path, |b| {
            append_file(b, "EOStage.app/Contents/Info.plist", plist.as_bytes());
            append_file_with_mode(b, "EOStage.app/Contents/MacOS/EOStage", b"binary", 0o755);
            append_file(
                b,
                "EOStage.app/Contents/Frameworks/Test.framework/Versions/A/Test",
                b"lib",
            );
            append_raw_path_entry(
                b,
                b"EOStage.app/Contents/Frameworks/Test.framework/Versions/Current",
                EntryType::Symlink,
                Some(b"A"),
                &[],
            );
        });

        let extracted = extract_no_codesign(
            &archive_path,
            &staging_dir,
            "0.1.4",
            MAX_EXTRACTED_BUNDLE_BYTES,
        )
        .expect("valid bundle archive should extract cleanly");
        assert_eq!(extracted, staging_dir.join(EOSTAGE_MACOS_APP_NAME));
        assert!(extracted.join("Contents/MacOS/EOStage").is_file());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::symlink_metadata(&staging_dir)
                .expect("stat staging dir")
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o700, "staging dir must be 0o700");
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn extract_rejects_parent_traversal_and_absolute_paths() {
        let root = unique_test_dir("extract-traversal");

        let traversal_tar = root.join("traversal.tar.gz");
        write_tar_gz(&traversal_tar, |b| {
            append_raw_path_entry(b, b"../evil", EntryType::Regular, None, b"pwn");
        });
        let err_trav = extract_no_codesign(
            &traversal_tar,
            &root.join("stage1"),
            "0.1.4",
            MAX_EXTRACTED_BUNDLE_BYTES,
        )
        .expect_err("../evil must be rejected");
        assert_eq!(err_trav.code, ERR_MACOS_TAR_UNSAFE);

        let abs_tar = root.join("abs.tar.gz");
        write_tar_gz(&abs_tar, |b| {
            append_raw_path_entry(b, b"/tmp/x", EntryType::Regular, None, b"pwn");
        });
        let err_abs = extract_no_codesign(
            &abs_tar,
            &root.join("stage2"),
            "0.1.4",
            MAX_EXTRACTED_BUNDLE_BYTES,
        )
        .expect_err("/tmp/x must be rejected");
        assert_eq!(err_abs.code, ERR_MACOS_TAR_UNSAFE);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn extract_rejects_external_symlink_and_hardlink_escape() {
        let root = unique_test_dir("extract-links");

        let ext_sym = root.join("ext-symlink.tar.gz");
        write_tar_gz(&ext_sym, |b| {
            append_raw_path_entry(
                b,
                b"EOStage.app/Contents/escape",
                EntryType::Symlink,
                Some(b"../../../etc/passwd"),
                &[],
            );
        });
        let err_sym = extract_no_codesign(
            &ext_sym,
            &root.join("stage1"),
            "0.1.4",
            MAX_EXTRACTED_BUNDLE_BYTES,
        )
        .expect_err("external symlink must be rejected");
        assert_eq!(err_sym.code, ERR_MACOS_TAR_UNSAFE);

        let abs_sym = root.join("abs-symlink.tar.gz");
        write_tar_gz(&abs_sym, |b| {
            append_raw_path_entry(
                b,
                b"EOStage.app/Contents/abslink",
                EntryType::Symlink,
                Some(b"/etc/passwd"),
                &[],
            );
        });
        let err_abs_sym = extract_no_codesign(
            &abs_sym,
            &root.join("stage2"),
            "0.1.4",
            MAX_EXTRACTED_BUNDLE_BYTES,
        )
        .expect_err("absolute symlink must be rejected");
        assert_eq!(err_abs_sym.code, ERR_MACOS_TAR_UNSAFE);

        let bad_hard = root.join("bad-hardlink.tar.gz");
        write_tar_gz(&bad_hard, |b| {
            append_raw_path_entry(
                b,
                b"EOStage.app/Contents/hard",
                EntryType::Link,
                Some(b"../../outside.txt"),
                &[],
            );
        });
        let err_hard = extract_no_codesign(
            &bad_hard,
            &root.join("stage3"),
            "0.1.4",
            MAX_EXTRACTED_BUNDLE_BYTES,
        )
        .expect_err("hardlink escape must be rejected");
        assert_eq!(err_hard.code, ERR_MACOS_TAR_UNSAFE);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn extract_rejects_symlink_chaining_overwrite_and_hardlink_to_symlink() {
        let root = unique_test_dir("extract-chain");
        let plist = sample_info_plist(EOSTAGE_MACOS_BUNDLE_ID, "0.1.4");

        // 1. Symlink-chaining traversal: internal dir symlink points to shallower dir,
        //    then a file attempts to extract through the symlinked path component.
        let chain_tar = root.join("chain.tar.gz");
        write_tar_gz(&chain_tar, |b| {
            append_file(b, "EOStage.app/Contents/Info.plist", plist.as_bytes());
            append_file_with_mode(b, "EOStage.app/Contents/MacOS/EOStage", b"binary", 0o755);
            append_raw_path_entry(
                b,
                b"EOStage.app/Contents/a/b/c",
                EntryType::Symlink,
                Some(b"../../.."),
                &[],
            );
            append_file(b, "EOStage.app/Contents/a/b/c/evil.txt", b"escaped");
        });
        let err_chain = extract_no_codesign(
            &chain_tar,
            &root.join("stage-chain"),
            "0.1.4",
            MAX_EXTRACTED_BUNDLE_BYTES,
        )
        .expect_err("symlink-chaining write must be rejected");
        assert_eq!(err_chain.code, ERR_MACOS_TAR_UNSAFE);
        assert!(!root.join("evil.txt").exists());

        // 2. Duplicate regular file entry attempting overwrite must be rejected.
        let dup_tar = root.join("dup.tar.gz");
        write_tar_gz(&dup_tar, |b| {
            append_file(b, "EOStage.app/Contents/Info.plist", plist.as_bytes());
            append_file_with_mode(b, "EOStage.app/Contents/MacOS/EOStage", b"binary", 0o755);
            append_file_with_mode(b, "EOStage.app/Contents/MacOS/EOStage", b"evil", 0o755);
        });
        let err_dup = extract_no_codesign(
            &dup_tar,
            &root.join("stage-dup"),
            "0.1.4",
            MAX_EXTRACTED_BUNDLE_BYTES,
        )
        .expect_err("duplicate tar entry must be rejected");
        assert_eq!(err_dup.code, ERR_MACOS_TAR_UNSAFE);

        // 3. Hardlink targeting a symlink must be rejected.
        let hl_sym_tar = root.join("hardlink-sym.tar.gz");
        write_tar_gz(&hl_sym_tar, |b| {
            append_file(b, "EOStage.app/Contents/Info.plist", plist.as_bytes());
            append_file_with_mode(b, "EOStage.app/Contents/MacOS/EOStage", b"binary", 0o755);
            append_raw_path_entry(
                b,
                b"EOStage.app/Contents/sym",
                EntryType::Symlink,
                Some(b"Info.plist"),
                &[],
            );
            append_raw_path_entry(
                b,
                b"EOStage.app/Contents/hard_to_sym",
                EntryType::Link,
                Some(b"EOStage.app/Contents/sym"),
                &[],
            );
        });
        let err_hl = extract_no_codesign(
            &hl_sym_tar,
            &root.join("stage-hl"),
            "0.1.4",
            MAX_EXTRACTED_BUNDLE_BYTES,
        )
        .expect_err("hardlink to symlink must be rejected");
        assert_eq!(err_hl.code, ERR_MACOS_TAR_UNSAFE);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn extract_validates_bundle_executable_and_enforces_codesign_on_macos() {
        let root = unique_test_dir("extract-exe-codesign");
        let plist = sample_info_plist(EOSTAGE_MACOS_BUNDLE_ID, "0.1.4");

        // Non-executable CFBundleExecutable rejected (POSIX mode bit check is Unix-only).
        #[cfg(unix)]
        {
            let non_exec_tar = root.join("non-exec.tar.gz");
            write_tar_gz(&non_exec_tar, |b| {
                append_file(b, "EOStage.app/Contents/Info.plist", plist.as_bytes());
                append_file_with_mode(b, "EOStage.app/Contents/MacOS/EOStage", b"binary", 0o644);
            });
            let err_exec = extract_no_codesign(
                &non_exec_tar,
                &root.join("stage-non-exec"),
                "0.1.4",
                MAX_EXTRACTED_BUNDLE_BYTES,
            )
            .expect_err("non-executable CFBundleExecutable must be rejected");
            assert_eq!(err_exec.code, ERR_MACOS_BUNDLE_INVALID);
        }

        // Missing CFBundleExecutable rejected.
        let missing_exe_tar = root.join("missing-exe.tar.gz");
        write_tar_gz(&missing_exe_tar, |b| {
            append_file(b, "EOStage.app/Contents/Info.plist", plist.as_bytes());
        });
        let err_missing = extract_no_codesign(
            &missing_exe_tar,
            &root.join("stage-missing-exe"),
            "0.1.4",
            MAX_EXTRACTED_BUNDLE_BYTES,
        )
        .expect_err("missing CFBundleExecutable must be rejected");
        assert_eq!(err_missing.code, ERR_MACOS_BUNDLE_INVALID);

        // Production entry point enforces codesign --verify --deep --strict on macOS.
        #[cfg(target_os = "macos")]
        {
            let unsigned_tar = root.join("unsigned.tar.gz");
            write_tar_gz(&unsigned_tar, |b| {
                append_file(b, "EOStage.app/Contents/Info.plist", plist.as_bytes());
                append_file_with_mode(
                    b,
                    "EOStage.app/Contents/MacOS/EOStage",
                    b"#!/bin/sh\n",
                    0o755,
                );
            });
            let err_cs =
                extract_and_verify_app_tar_gz(&unsigned_tar, &root.join("stage-unsigned"), "0.1.4")
                    .expect_err("unsigned bundle must fail codesign verification on macOS");
            assert_eq!(err_cs.code, ERR_MACOS_BUNDLE_INVALID);
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn extract_rejects_tar_bomb_exceeding_byte_limit() {
        let root = unique_test_dir("extract-bomb");
        let bomb_tar = root.join("bomb.tar.gz");
        let big_chunk = vec![0u8; 64 * 1024];

        write_tar_gz(&bomb_tar, |b| {
            append_file(b, "EOStage.app/Contents/MacOS/big1", &big_chunk);
            append_file(b, "EOStage.app/Contents/MacOS/big2", &big_chunk);
        });

        assert_eq!(MAX_EXTRACTED_BUNDLE_BYTES, 512 * 1024 * 1024);
        let err = extract_and_verify_app_tar_gz_with_limit(
            &bomb_tar,
            &root.join("stage"),
            "0.1.4",
            100 * 1024,
        )
        .expect_err("tar bomb exceeding byte limit must be rejected");
        assert_eq!(err.code, ERR_MACOS_TAR_UNSAFE);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn startup_cleanup_respects_min_age_and_live_helper_pid() {
        let root = unique_test_dir("cleanup");
        let bak = root.join(format!("{EOSTAGE_MACOS_APP_NAME}{BACKUP_SUFFIX}"));
        let new_dir = root.join(format!("{EOSTAGE_MACOS_APP_NAME}{NEW_STAGING_SUFFIX}"));
        fs::create_dir_all(&bak).expect("create stale bak");
        fs::create_dir_all(&new_dir).expect("create stale new");

        // Fresh backup/new dirs must NOT be deleted when min_age = 120s.
        let kept = cleanup_stale_artifacts_in_dir_with_age(
            &root,
            EOSTAGE_MACOS_APP_NAME,
            STALE_ARTIFACT_MIN_AGE,
        );
        assert_eq!(kept, 0);
        assert!(bak.exists());
        assert!(new_dir.exists());

        // Active helper.pid inside staging dir must skip deletion even with min_age = 0 (POSIX kill(pid, 0)).
        let active_stage = root.join(format!("{STAGING_DIR_PREFIX}active"));
        fs::create_dir_all(&active_stage).expect("create active stage dir");
        #[cfg(unix)]
        {
            fs::write(
                active_stage.join(HELPER_PID_FILENAME),
                format!("{}\n", std::process::id()),
            )
            .expect("write live helper.pid");
            let (stage_removed, saw_live) =
                cleanup_stale_staging_dirs_in_dir(&root, Duration::ZERO);
            assert_eq!(stage_removed, 0);
            assert!(saw_live);
            assert!(active_stage.exists());

            // Stale staging dir without live PID removed cleanly with min_age = 0.
            let _ = fs::remove_file(active_stage.join(HELPER_PID_FILENAME));
        }
        let (stage_removed_after, saw_live_after) =
            cleanup_stale_staging_dirs_in_dir(&root, Duration::ZERO);
        assert_eq!(stage_removed_after, 1);
        assert!(!saw_live_after);
        assert!(!active_stage.exists());

        let removed = cleanup_stale_artifacts_in_dir(&root, EOSTAGE_MACOS_APP_NAME);
        assert_eq!(removed, 2);
        assert!(!bak.exists());
        assert!(!new_dir.exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn extract_rejects_two_symlink_chain_to_existing_and_nonexistent_outside_paths() {
        let root = unique_test_dir("extract-two-symlink-chain");
        let plist = sample_info_plist(EOSTAGE_MACOS_BUNDLE_ID, "0.1.4");

        // Place an existing file outside EOStage.app inside the staging root sibling path.
        let stage_existing = root.join("stage-existing");
        let outside_existing = stage_existing.join("outside_existing.txt");
        fs::create_dir_all(&stage_existing).expect("create stage-existing");
        fs::write(&outside_existing, b"secret-outside").expect("write outside existing fixture");

        // Symlink 1: EOStage.app/Contents/a/b/c -> ../../.. (valid internal dir symlink to EOStage.app)
        // Symlink 2: EOStage.app/Contents/escape_existing -> a/b/c/../outside_existing.txt
        //   Lexical `..` collapse would yield EOStage.app/Contents/a/b/outside_existing.txt (fake safe),
        //   whereas component-by-component resolution yields <stage_existing>/outside_existing.txt (ESCAPE!).
        let chain_existing_tar = root.join("chain-existing.tar.gz");
        write_tar_gz(&chain_existing_tar, |b| {
            append_file(b, "EOStage.app/Contents/Info.plist", plist.as_bytes());
            append_file_with_mode(b, "EOStage.app/Contents/MacOS/EOStage", b"binary", 0o755);
            append_raw_path_entry(
                b,
                b"EOStage.app/Contents/a/b/c",
                EntryType::Symlink,
                Some(b"../../.."),
                &[],
            );
            append_raw_path_entry(
                b,
                b"EOStage.app/Contents/escape_existing",
                EntryType::Symlink,
                Some(b"a/b/c/../outside_existing.txt"),
                &[],
            );
        });
        let err_existing = extract_no_codesign(
            &chain_existing_tar,
            &stage_existing,
            "0.1.4",
            MAX_EXTRACTED_BUNDLE_BYTES,
        )
        .expect_err("two-symlink chain to existing outside file must be rejected");
        assert_eq!(err_existing.code, ERR_MACOS_TAR_UNSAFE);

        // Same two-symlink chain pointing to a NON-EXISTENT outside path must ALSO be rejected.
        let stage_missing = root.join("stage-missing");
        let chain_missing_tar = root.join("chain-missing.tar.gz");
        write_tar_gz(&chain_missing_tar, |b| {
            append_file(b, "EOStage.app/Contents/Info.plist", plist.as_bytes());
            append_file_with_mode(b, "EOStage.app/Contents/MacOS/EOStage", b"binary", 0o755);
            append_raw_path_entry(
                b,
                b"EOStage.app/Contents/a/b/c",
                EntryType::Symlink,
                Some(b"../../.."),
                &[],
            );
            append_raw_path_entry(
                b,
                b"EOStage.app/Contents/escape_missing",
                EntryType::Symlink,
                Some(b"a/b/c/../outside_missing.txt"),
                &[],
            );
        });
        let err_missing = extract_no_codesign(
            &chain_missing_tar,
            &stage_missing,
            "0.1.4",
            MAX_EXTRACTED_BUNDLE_BYTES,
        )
        .expect_err("two-symlink chain to non-existent outside path must be rejected");
        assert_eq!(err_missing.code, ERR_MACOS_TAR_UNSAFE);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn startup_cleanup_scans_configured_staging_parent_and_protects_recent_ctime_backup() {
        let root = unique_test_dir("cleanup-configured-parent");
        let configured_staging_parent = root.join("macos-update-staging");
        fs::create_dir_all(&configured_staging_parent).expect("create staging parent");

        // Swap helper must refresh backup mtime immediately after mv.
        assert!(
            build_atomic_swap_helper_script().contains("touch \"$BACKUP_APP\""),
            "atomic swap helper must touch BACKUP_APP right after mv"
        );

        // Live helper.pid inside configured staging_parent must be preserved on Unix.
        let stale_stage = configured_staging_parent.join(format!("{STAGING_DIR_PREFIX}dead"));
        fs::create_dir_all(&stale_stage).expect("create stale stage");
        #[cfg(unix)]
        let live_stage = {
            let dir = configured_staging_parent.join(format!("{STAGING_DIR_PREFIX}live"));
            fs::create_dir_all(&dir).expect("create live stage");
            fs::write(
                dir.join(HELPER_PID_FILENAME),
                format!("{}\n", std::process::id()),
            )
            .expect("write live helper.pid");
            dir
        };

        let removed = cleanup_stale_macos_update_artifacts_in(
            Some(&configured_staging_parent),
            Duration::ZERO,
        );
        assert!(
            removed >= 1,
            "stale stage dir inside configured parent must be removed"
        );
        #[cfg(unix)]
        assert!(live_stage.exists(), "live stage dir must not be deleted");
        assert!(!stale_stage.exists(), "stale stage dir must be deleted");

        // Backdated mtime on a freshly created BACKUP_APP must still be protected by Unix ctime.
        #[cfg(unix)]
        {
            let bak = root.join(format!("{EOSTAGE_MACOS_APP_NAME}{BACKUP_SUFFIX}"));
            fs::create_dir_all(&bak).expect("create backup dir");
            let status = Command::new("/usr/bin/touch")
                .args(["-mt", "202001010000"])
                .arg(&bak)
                .status()
                .expect("run touch -mt on backup dir");
            assert!(status.success(), "touch -mt must succeed");
            assert!(
                !is_older_than(&bak, STALE_ARTIFACT_MIN_AGE),
                "freshly created backup with backdated mtime must be protected by recent ctime"
            );
            let kept = cleanup_stale_artifacts_in_dir_with_age(
                &root,
                EOSTAGE_MACOS_APP_NAME,
                STALE_ARTIFACT_MIN_AGE,
            );
            assert_eq!(kept, 0);
            assert!(bak.exists());
        }

        let _ = fs::remove_dir_all(&root);
    }
}
