//! macOS in-place atomic `.app.tar.gz` self-updater with `.eostage-update.bak` rollback.
//!
//! Flow:
//! 1. Pre-flight checks on the running `.app` bundle:
//!    - Reject DMG mounts (`/Volumes/`), read-only filesystems (`ST_RDONLY`),
//!      and Gatekeeper App Translocation (`/AppTranslocation/`).
//!    - Verify parent directory writability via an atomic probe file create+unlink.
//!    - Verify `.app` suffix, non-symlink directory, and `CFBundleIdentifier == "org.eostage.desktop"`.
//!    - Any pre-flight failure returns `UPDATE_MACOS_READONLY_BUNDLE` so callers
//!      gracefully fall back to the `.dmg` installer flow.
//! 2. Safe `.app.tar.gz` extraction into an isolated staging directory:
//!    - Rejects `..`, absolute paths, hardlink escapes, external symlinks,
//!      special device nodes, and tar bombs exceeding 512 MiB.
//!    - Requires a single top-level `EOStage.app/` whose `Contents/Info.plist`
//!      matches `org.eostage.desktop` and the expected target version.
//!    - Clears `com.apple.quarantine` on macOS.
//! 3. Detached `/bin/sh` (`setsid`) atomic swap helper:
//!    - Waits for the old PID to exit (up to 15s).
//!    - Moves staged bundle into the same parent directory (`${TARGET}.eostage-new`)
//!      to guarantee an atomic same-filesystem `rename(2)` without `EXDEV`.
//!    - Swaps `TARGET` -> `${TARGET}.eostage-update.bak` and `${TARGET}.eostage-new` -> `TARGET`.
//!    - Relaunches via `open -n "$TARGET"` and rolls back automatically if swap
//!      or relaunch fails.
//! 4. Startup stale artifact cleanup removes leftover `.eostage-update.bak` and
//!    `.eostage-new` directories after a successful relaunch.

use flate2::read::GzDecoder;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};
use tar::{Archive, EntryType};

pub const EOSTAGE_MACOS_BUNDLE_ID: &str = "org.eostage.desktop";
pub const EOSTAGE_MACOS_APP_NAME: &str = "EOStage.app";
pub const MAX_EXTRACTED_BUNDLE_BYTES: u64 = 512 * 1024 * 1024;
pub const MAX_ARCHIVE_ENTRIES: usize = 50_000;
pub const BACKUP_SUFFIX: &str = ".eostage-update.bak";
pub const NEW_STAGING_SUFFIX: &str = ".eostage-new";
pub const STAGING_DIR_PREFIX: &str = "eostage-macos-stage-";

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
/// On read-only mounts (`/Volumes/`, `ST_RDONLY`), Gatekeeper App Translocation
/// (`/AppTranslocation/`), or unwritable parent directories, returns
/// `UPDATE_MACOS_READONLY_BUNDLE` with `fallback_to_dmg = true`.
pub fn preflight_check_bundle_path(app_bundle: &Path) -> Result<PathBuf, MacosUpdateError> {
    let raw_str = app_bundle.to_string_lossy();

    if raw_str.starts_with("/Volumes/") || raw_str == "/Volumes" {
        return Err(MacosUpdateError::readonly_fallback(
            "Application is running from a mounted /Volumes/ disk image; falling back to DMG.",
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
    let plist_path = app_bundle.join("Contents").join("Info.plist");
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
    Ok((bundle_id, short_version))
}

/// Safely extracts a verified `.app.tar.gz` archive into `staging_dir`, validates
/// the extracted `EOStage.app` bundle ID and version, and clears quarantine xattrs.
pub fn extract_and_verify_app_tar_gz(
    archive_path: &Path,
    staging_dir: &Path,
    expected_version: &str,
) -> Result<PathBuf, MacosUpdateError> {
    extract_and_verify_app_tar_gz_with_limit(
        archive_path,
        staging_dir,
        expected_version,
        MAX_EXTRACTED_BUNDLE_BYTES,
    )
}

/// Internal entry point with configurable extracted byte ceiling for unit testing.
pub fn extract_and_verify_app_tar_gz_with_limit(
    archive_path: &Path,
    staging_dir: &Path,
    expected_version: &str,
    max_extracted_bytes: u64,
) -> Result<PathBuf, MacosUpdateError> {
    fs::create_dir_all(staging_dir).map_err(|err| {
        MacosUpdateError::new(
            ERR_MACOS_TAR_UNSAFE,
            format!("Failed to create staging directory: {err}"),
        )
    })?;

    let archive_file = File::open(archive_path).map_err(|err| {
        MacosUpdateError::new(
            ERR_MACOS_TAR_UNSAFE,
            format!("Failed to open .app.tar.gz archive: {err}"),
        )
    })?;
    let decoder = GzDecoder::new(archive_file);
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

        let dest_path = staging_dir.join(&rel_path);
        let entry_type = entry.header().entry_type();

        match entry_type {
            EntryType::Directory => {
                fs::create_dir_all(&dest_path).map_err(|err| {
                    MacosUpdateError::new(
                        ERR_MACOS_TAR_UNSAFE,
                        format!("Failed to create extracted directory: {err}"),
                    )
                })?;
            }
            EntryType::Regular | EntryType::Continuous => {
                let declared_size = entry.size();
                if total_extracted.saturating_add(declared_size) > max_extracted_bytes {
                    return Err(MacosUpdateError::new(
                        ERR_MACOS_TAR_UNSAFE,
                        format!(
                            "Archive exceeds maximum extracted size limit ({max_extracted_bytes} bytes)."
                        ),
                    ));
                }

                if let Some(parent) = dest_path.parent() {
                    fs::create_dir_all(parent).map_err(|err| {
                        MacosUpdateError::new(
                            ERR_MACOS_TAR_UNSAFE,
                            format!("Failed to create parent directory for file: {err}"),
                        )
                    })?;
                }

                let remaining = max_extracted_bytes.saturating_sub(total_extracted);
                let mut out = File::create(&dest_path).map_err(|err| {
                    MacosUpdateError::new(
                        ERR_MACOS_TAR_UNSAFE,
                        format!("Failed to create extracted file: {err}"),
                    )
                })?;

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

                if let Some(parent) = dest_path.parent() {
                    fs::create_dir_all(parent).map_err(|err| {
                        MacosUpdateError::new(
                            ERR_MACOS_TAR_UNSAFE,
                            format!("Failed to create symlink parent directory: {err}"),
                        )
                    })?;
                }
                #[cfg(unix)]
                {
                    if dest_path.symlink_metadata().is_ok() {
                        let _ = fs::remove_file(&dest_path);
                    }
                    std::os::unix::fs::symlink(&link_target, &dest_path).map_err(|err| {
                        MacosUpdateError::new(
                            ERR_MACOS_TAR_UNSAFE,
                            format!("Failed to create internal symlink: {err}"),
                        )
                    })?;
                }
            }
            EntryType::Link => {
                // Reject hardlinks that escape EOStage.app or use absolute/parent traversal.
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
                let target_abs = staging_dir.join(&safe_target_rel);
                if !target_abs.exists() {
                    return Err(MacosUpdateError::new(
                        ERR_MACOS_TAR_UNSAFE,
                        "Hardlink target does not exist inside extracted bundle.",
                    ));
                }
                if let Some(parent) = dest_path.parent() {
                    fs::create_dir_all(parent).map_err(|err| {
                        MacosUpdateError::new(
                            ERR_MACOS_TAR_UNSAFE,
                            format!("Failed to create hardlink parent directory: {err}"),
                        )
                    })?;
                }
                fs::hard_link(&target_abs, &dest_path).map_err(|err| {
                    MacosUpdateError::new(
                        ERR_MACOS_TAR_UNSAFE,
                        format!("Failed to create internal hardlink: {err}"),
                    )
                })?;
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
    if !extracted_app.is_dir() {
        return Err(MacosUpdateError::new(
            ERR_MACOS_BUNDLE_INVALID,
            "Extracted archive is missing top-level EOStage.app directory.",
        ));
    }

    let (bundle_id, short_version) = read_bundle_info_plist(&extracted_app)?;
    if bundle_id != EOSTAGE_MACOS_BUNDLE_ID {
        return Err(MacosUpdateError::new(
            ERR_MACOS_BUNDLE_INVALID,
            format!(
                "Extracted bundle CFBundleIdentifier '{}' does not match '{}'.",
                bundle_id, EOSTAGE_MACOS_BUNDLE_ID
            ),
        ));
    }

    let norm_expected = expected_version.trim().trim_start_matches('v');
    let norm_actual = short_version.trim().trim_start_matches('v');
    if !norm_expected.is_empty() && norm_actual != norm_expected {
        return Err(MacosUpdateError::new(
            ERR_MACOS_BUNDLE_INVALID,
            format!(
                "Extracted bundle version '{}' does not match expected target version '{}'.",
                short_version, expected_version
            ),
        ));
    }

    clear_macos_quarantine_xattr(&extracted_app);

    Ok(extracted_app)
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
                    // Attempting to traverse above `EOStage.app`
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
pub fn build_atomic_swap_helper_script() -> &'static str {
    r#"#!/bin/sh
set -eu

OLD_PID="$1"
TARGET_APP="$2"
STAGED_APP="$3"
STAGING_ROOT="$4"
LOG_FILE="$5"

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

/// Prepares the staging directory, extracts and verifies the `.app.tar.gz`,
/// writes the `0700` swap helper, and spawns it detached (`setsid`).
pub fn stage_and_launch_macos_self_update(
    archive_path: &Path,
    target_app: &Path,
    expected_version: &str,
) -> Result<MacosSwapLaunchOutcome, MacosUpdateError> {
    let verified_target = preflight_check_bundle_path(target_app)?;

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let staging_dir = std::env::temp_dir().join(format!(
        "{}{}-{}",
        STAGING_DIR_PREFIX,
        std::process::id(),
        nanos
    ));

    let staged_app = extract_and_verify_app_tar_gz(archive_path, &staging_dir, expected_version)?;

    let helper_script = staging_dir.join("eostage-apply-update.sh");
    let log_file = std::env::temp_dir().join(format!("eostage-macos-update-{nanos}.log"));

    {
        let mut f = File::create(&helper_script).map_err(|err| {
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

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&helper_script, fs::Permissions::from_mode(0o700)).map_err(|err| {
            MacosUpdateError::new(
                ERR_MACOS_SWAP_SPAWN_FAILED,
                format!("Failed to chmod 0700 swap helper script: {err}"),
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

    Ok(MacosSwapLaunchOutcome {
        target_app: verified_target,
        staging_dir,
        helper_script,
        log_file,
    })
}

/// Cleans up stale `.eostage-update.bak`, `.eostage-new`, and temporary staging
/// directories left behind by a previous macOS self-update. Best-effort and
/// non-fatal so startup is never blocked.
pub fn cleanup_stale_macos_update_artifacts() -> usize {
    let mut removed = 0;

    if let Some(app_bundle) = detect_current_app_bundle() {
        if let (Some(parent), Some(app_name)) = (
            app_bundle.parent(),
            app_bundle.file_name().and_then(|s| s.to_str()),
        ) {
            removed += cleanup_stale_artifacts_in_dir(parent, app_name);
        }
    }

    let tmp_dir = std::env::temp_dir();
    if let Ok(entries) = fs::read_dir(&tmp_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if let Some(name_str) = name.to_str() {
                if name_str.starts_with(STAGING_DIR_PREFIX)
                    && fs::remove_dir_all(entry.path()).is_ok()
                {
                    removed += 1;
                }
            }
        }
    }

    removed
}

/// Removes stale `<app_name>.eostage-update.bak` and `<app_name>.eostage-new`
/// inside `parent_dir`.
pub fn cleanup_stale_artifacts_in_dir(parent_dir: &Path, app_name: &str) -> usize {
    let mut removed = 0;
    for suffix in [BACKUP_SUFFIX, NEW_STAGING_SUFFIX] {
        let candidate = parent_dir.join(format!("{app_name}{suffix}"));
        if candidate.exists() {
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
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key>
  <string>{bundle_id}</string>
  <key>CFBundleShortVersionString</key>
  <string>{version}</string>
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
        fs::write(macos.join("EOStage"), b"#!/bin/sh\n").expect("write dummy binary");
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

    fn append_file(builder: &mut Builder<GzEncoder<File>>, path: &str, data: &[u8]) {
        let mut header = Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(0o644);
        header.set_entry_type(EntryType::Regular);
        header.set_cksum();
        builder
            .append_data(&mut header, path, data)
            .expect("append tar file");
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
            append_file(b, "EOStage.app/Contents/MacOS/EOStage", b"binary");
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

        let extracted = extract_and_verify_app_tar_gz(&archive_path, &staging_dir, "0.1.4")
            .expect("valid bundle archive should extract cleanly");
        assert_eq!(extracted, staging_dir.join(EOSTAGE_MACOS_APP_NAME));
        assert!(extracted.join("Contents/MacOS/EOStage").is_file());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn extract_rejects_parent_traversal_and_absolute_paths() {
        let root = unique_test_dir("extract-traversal");

        // 1. ../evil traversal
        let traversal_tar = root.join("traversal.tar.gz");
        write_tar_gz(&traversal_tar, |b| {
            append_raw_path_entry(b, b"../evil", EntryType::Regular, None, b"pwn");
        });
        let err_trav = extract_and_verify_app_tar_gz(&traversal_tar, &root.join("stage1"), "0.1.4")
            .expect_err("../evil must be rejected");
        assert_eq!(err_trav.code, ERR_MACOS_TAR_UNSAFE);

        // 2. /tmp/x absolute path
        let abs_tar = root.join("abs.tar.gz");
        write_tar_gz(&abs_tar, |b| {
            append_raw_path_entry(b, b"/tmp/x", EntryType::Regular, None, b"pwn");
        });
        let err_abs = extract_and_verify_app_tar_gz(&abs_tar, &root.join("stage2"), "0.1.4")
            .expect_err("/tmp/x must be rejected");
        assert_eq!(err_abs.code, ERR_MACOS_TAR_UNSAFE);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn extract_rejects_external_symlink_and_hardlink_escape() {
        let root = unique_test_dir("extract-links");

        // 1. External relative symlink escaping EOStage.app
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
        let err_sym = extract_and_verify_app_tar_gz(&ext_sym, &root.join("stage1"), "0.1.4")
            .expect_err("external symlink must be rejected");
        assert_eq!(err_sym.code, ERR_MACOS_TAR_UNSAFE);

        // 2. Absolute symlink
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
        let err_abs_sym = extract_and_verify_app_tar_gz(&abs_sym, &root.join("stage2"), "0.1.4")
            .expect_err("absolute symlink must be rejected");
        assert_eq!(err_abs_sym.code, ERR_MACOS_TAR_UNSAFE);

        // 3. Hardlink escape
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
        let err_hard = extract_and_verify_app_tar_gz(&bad_hard, &root.join("stage3"), "0.1.4")
            .expect_err("hardlink escape must be rejected");
        assert_eq!(err_hard.code, ERR_MACOS_TAR_UNSAFE);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn extract_rejects_tar_bomb_exceeding_byte_limit() {
        let root = unique_test_dir("extract-bomb");
        let bomb_tar = root.join("bomb.tar.gz");
        let big_chunk = vec![0u8; 64 * 1024]; // 64 KiB highly compressible payload

        write_tar_gz(&bomb_tar, |b| {
            append_file(b, "EOStage.app/Contents/MacOS/big1", &big_chunk);
            append_file(b, "EOStage.app/Contents/MacOS/big2", &big_chunk);
        });

        // Enforce a 100 KiB limit (production constant is MAX_EXTRACTED_BUNDLE_BYTES = 512 MiB).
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
    fn startup_cleanup_removes_stale_backup_and_new_staging_dirs() {
        let root = unique_test_dir("cleanup");
        let bak = root.join(format!("{EOSTAGE_MACOS_APP_NAME}{BACKUP_SUFFIX}"));
        let new_dir = root.join(format!("{EOSTAGE_MACOS_APP_NAME}{NEW_STAGING_SUFFIX}"));
        fs::create_dir_all(&bak).expect("create stale bak");
        fs::create_dir_all(&new_dir).expect("create stale new");

        let removed = cleanup_stale_artifacts_in_dir(&root, EOSTAGE_MACOS_APP_NAME);
        assert_eq!(removed, 2);
        assert!(!bak.exists());
        assert!(!new_dir.exists());

        let _ = fs::remove_dir_all(&root);
    }
}
