//! Cross-platform output filename validation and session directory confinement.
//!
//! Enforces strict filename rules (no path separators, traversal segments,
//! NUL/control characters, surrounding whitespace/dots, or Windows reserved
//! device stems on any OS), verifies non-symlink directory ancestry, and opens
//! new output files atomically with `create_new(true)` (plus `O_NOFOLLOW` on
//! Unix) so existing files are never clobbered.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

use crate::recoverable_error::StructuredMcpError;

/// Maximum UTF-8 byte length permitted for an `output_name` argument.
pub const MAX_OUTPUT_NAME_BYTES: usize = 128;

/// Verified identity of a canonical session output root directory.
///
/// On Unix, pins the root directory's `(st_dev, st_ino)` so subsequent
/// `openat`-anchored operations detect ancestor directory swaps even if an
/// attacker substitutes a real directory with the same path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RootDirIdentity {
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
}

/// Verified output destination strictly confined to a canonical session output root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfinedOutputTarget {
    canonical_root: PathBuf,
    root_identity: RootDirIdentity,
    relative_name: String,
    target_path: PathBuf,
}

impl ConfinedOutputTarget {
    pub fn canonical_root(&self) -> &Path {
        &self.canonical_root
    }

    pub(crate) fn root_identity(&self) -> RootDirIdentity {
        self.root_identity
    }

    pub fn relative_name(&self) -> &str {
        &self.relative_name
    }

    pub fn target_path(&self) -> &Path {
        &self.target_path
    }

    /// Atomically creates a brand-new output file at this confined target.
    ///
    /// On Unix, anchors creation directly to a verified directory descriptor
    /// (`openat` with `O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC`) after
    /// verifying full non-symlink ancestry and matching `(st_dev, st_ino)`.
    /// On Windows, re-verifies every ancestor component for symlinks and NTFS
    /// reparse points and confirms canonical path stability before and after
    /// `create_new(true)`.
    pub fn create_new_file(&self) -> Result<File, StructuredMcpError> {
        #[cfg(unix)]
        {
            create_new_file_unix(
                &self.canonical_root,
                self.root_identity,
                &self.relative_name,
            )
        }
        #[cfg(not(unix))]
        {
            create_new_file_non_unix(&self.canonical_root, &self.relative_name, &self.target_path)
        }
    }
}

/// Atomically created output file paired with its verified confined target.
#[derive(Debug)]
pub struct ConfinedOutputFile {
    target: ConfinedOutputTarget,
    file: File,
}

impl ConfinedOutputFile {
    pub fn target(&self) -> &ConfinedOutputTarget {
        &self.target
    }

    pub fn file(&self) -> &File {
        &self.file
    }

    pub fn file_mut(&mut self) -> &mut File {
        &mut self.file
    }

    pub fn into_parts(self) -> (ConfinedOutputTarget, File) {
        (self.target, self.file)
    }
}

/// Validates a caller-supplied `output_name` against cross-platform confinement
/// rules and an optional extension allowlist.
///
/// Performs zero filesystem I/O so invalid names fail before any disk access.
pub fn validate_output_name(
    output_name: &str,
    allowed_extensions: &[&str],
) -> Result<String, StructuredMcpError> {
    if output_name.is_empty() {
        return Err(StructuredMcpError::invalid_output_name(
            "output_name must not be empty.",
        ));
    }
    if output_name.len() > MAX_OUTPUT_NAME_BYTES {
        return Err(StructuredMcpError::invalid_output_name(format!(
            "output_name exceeds maximum length of {MAX_OUTPUT_NAME_BYTES} bytes."
        )));
    }
    if output_name.bytes().any(|b| b == 0 || b < 0x20 || b == 0x7F)
        || output_name.chars().any(char::is_control)
    {
        return Err(StructuredMcpError::invalid_output_name(
            "output_name must not contain NUL or control characters.",
        ));
    }
    if output_name.contains(['/', '\\', ':']) {
        return Err(StructuredMcpError::output_path_confined(
            "output_name must not contain path separators or drive/stream colons.",
        ));
    }
    if output_name.chars().next().is_some_and(char::is_whitespace)
        || output_name.chars().last().is_some_and(char::is_whitespace)
    {
        return Err(StructuredMcpError::invalid_output_name(
            "output_name must not have leading or trailing whitespace.",
        ));
    }
    if output_name == "."
        || output_name == ".."
        || output_name.starts_with('.')
        || output_name.ends_with('.')
    {
        return Err(StructuredMcpError::output_path_confined(
            "output_name must not be a dot segment or have leading/trailing dots.",
        ));
    }
    if output_name.contains(['*', '?', '"', '<', '>', '|']) {
        return Err(StructuredMcpError::invalid_output_name(
            "output_name contains characters prohibited on cross-platform filesystems.",
        ));
    }

    let first_stem = output_name.split('.').next().unwrap_or("");
    if is_windows_reserved_device_stem(first_stem) {
        return Err(StructuredMcpError::output_path_confined(format!(
            "output_name stem '{}' is a Windows reserved device name.",
            crate::recoverable_error::sanitize_error_token(first_stem)
        )));
    }

    if !allowed_extensions.is_empty() {
        let lower_name = output_name.to_ascii_lowercase();
        let matched = allowed_extensions.iter().any(|ext| {
            let trimmed = ext.trim().to_ascii_lowercase();
            if trimmed.is_empty() {
                return false;
            }
            let dotted = if trimmed.starts_with('.') {
                trimmed
            } else {
                format!(".{trimmed}")
            };
            lower_name.len() > dotted.len() && lower_name.ends_with(&dotted)
        });
        if !matched {
            return Err(StructuredMcpError::invalid_output_extension(format!(
                "output_name '{}' does not match allowed extensions: {}",
                crate::recoverable_error::sanitize_error_token(output_name),
                allowed_extensions.join(", ")
            )));
        }
    }

    Ok(output_name.to_owned())
}

/// Returns `true` if `stem` matches a Windows DOS/Win32 reserved device name
/// (`CON`, `PRN`, `AUX`, `NUL`, `CONIN$`, `CONOUT$`, `CLOCK$`, `COM1`..`COM9`,
/// `LPT1`..`LPT9`, or superscript variants `COM¹²³`, `LPT¹²³`)
/// case-insensitively after trimming trailing spaces.
pub fn is_windows_reserved_device_stem(stem: &str) -> bool {
    let trimmed = stem.trim_end();
    if trimmed.is_empty() {
        return false;
    }
    let upper = trimmed.to_ascii_uppercase();
    if matches!(
        upper.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" | "CLOCK$"
    ) {
        return true;
    }
    if let Some(rest) = upper
        .strip_prefix("COM")
        .or_else(|| upper.strip_prefix("LPT"))
    {
        let mut chars = rest.chars();
        if let (Some(digit), None) = (chars.next(), chars.next()) {
            return matches!(digit, '1'..='9' | '\u{00B9}' | '\u{00B2}' | '\u{00B3}');
        }
    }
    false
}

/// Verifies `session_output_root` exists, is a real non-symlink directory, has
/// no symlink ancestor components (except macOS OS root aliases `/var`/`/tmp`),
/// and returns its canonicalized path with every canonical ancestor verified
/// non-symlink.
pub fn verify_session_output_root(
    session_output_root: &Path,
) -> Result<PathBuf, StructuredMcpError> {
    if session_output_root.as_os_str().is_empty() {
        return Err(StructuredMcpError::output_path_confined(
            "Session output root path is empty.",
        ));
    }
    if session_output_root
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(StructuredMcpError::output_path_confined(
            "Session output root must not contain parent-directory traversal segments.",
        ));
    }

    let root_meta = fs::symlink_metadata(session_output_root).map_err(|_| {
        StructuredMcpError::output_path_confined(
            "Session output root does not exist or cannot be inspected.",
        )
    })?;
    if root_meta.file_type().is_symlink() || is_reparse_point(&root_meta) {
        return Err(StructuredMcpError::output_path_confined(
            "Session output root must not be a symlink.",
        ));
    }
    if !root_meta.is_dir() {
        return Err(StructuredMcpError::output_path_confined(
            "Session output root must be a directory.",
        ));
    }

    // Verify every existing ancestor of the provided root is non-symlink/non-reparse.
    let mut cursor = session_output_root.parent();
    while let Some(ancestor) = cursor {
        if !ancestor.as_os_str().is_empty() {
            let meta = fs::symlink_metadata(ancestor).map_err(|_| {
                StructuredMcpError::output_path_confined(
                    "Unable to inspect ancestor of session output root.",
                )
            })?;
            if (meta.file_type().is_symlink() || is_reparse_point(&meta))
                && !is_allowed_os_root_symlink(ancestor)
            {
                return Err(StructuredMcpError::output_path_confined(
                    "Session output root contains a symlink ancestor component.",
                ));
            }
        }
        cursor = ancestor.parent();
    }

    let canonical_root = fs::canonicalize(session_output_root).map_err(|_| {
        StructuredMcpError::output_path_confined("Failed to canonicalize session output root.")
    })?;

    // Every ancestor of the canonical path must be a real non-symlink directory.
    verify_canonical_ancestors_no_symlinks(&canonical_root)?;
    verify_canonical_root_live(&canonical_root)?;
    Ok(canonical_root)
}

/// Validates `output_name`, verifies `session_output_root` confinement, and
/// checks that the destination does not already exist and is not a symlink.
pub fn resolve_confined_output_path(
    session_output_root: &Path,
    output_name: &str,
    allowed_extensions: &[&str],
) -> Result<ConfinedOutputTarget, StructuredMcpError> {
    let validated_name = validate_output_name(output_name, allowed_extensions)?;
    let canonical_root = verify_session_output_root(session_output_root)?;
    let root_identity = capture_root_identity(&canonical_root)?;
    let target_path = canonical_root.join(&validated_name);

    if target_path.parent() != Some(canonical_root.as_path()) {
        return Err(StructuredMcpError::output_path_confined(
            "Resolved output path escaped the session output root.",
        ));
    }

    match fs::symlink_metadata(&target_path) {
        Ok(meta) if meta.file_type().is_symlink() || is_reparse_point(&meta) => {
            return Err(StructuredMcpError::output_path_confined(
                "Target output path is a symlink.",
            ));
        }
        Ok(_) => {
            return Err(StructuredMcpError::output_file_exists(&validated_name));
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(_) => {
            return Err(StructuredMcpError::output_path_confined(
                "Unable to inspect target output path.",
            ));
        }
    }

    Ok(ConfinedOutputTarget {
        canonical_root,
        root_identity,
        relative_name: validated_name,
        target_path,
    })
}

/// Validates and atomically creates a brand-new output file inside
/// `session_output_root`, guaranteeing no symlinks are followed and no existing
/// file is ever overwritten.
pub fn create_confined_output_file(
    session_output_root: &Path,
    output_name: &str,
    allowed_extensions: &[&str],
) -> Result<ConfinedOutputFile, StructuredMcpError> {
    let target =
        resolve_confined_output_path(session_output_root, output_name, allowed_extensions)?;
    let file = target.create_new_file()?;
    Ok(ConfinedOutputFile { target, file })
}

/// Opens an existing confined regular file strictly anchored to `canonical_root`
/// (verifying full non-symlink ancestry and matching root identity before open).
pub(crate) fn open_confined_file_readonly(
    canonical_root: &Path,
    relative_name: &str,
    expected_identity: Option<RootDirIdentity>,
) -> Result<File, StructuredMcpError> {
    let validated_name = validate_output_name(relative_name, &[])?;
    #[cfg(unix)]
    {
        open_confined_file_readonly_unix(canonical_root, &validated_name, expected_identity)
    }
    #[cfg(not(unix))]
    {
        let _ = expected_identity;
        open_confined_file_readonly_non_unix(canonical_root, &validated_name)
    }
}

/// Re-verifies an existing confined file inside `session_output_root` before
/// reading (blocking symlinks, reparse points, directory swaps, or escapes).
pub fn verify_confined_existing_file(
    session_output_root: &Path,
    relative_name: &str,
) -> Result<PathBuf, StructuredMcpError> {
    let validated_name = validate_output_name(relative_name, &[])?;
    let canonical_root = verify_session_output_root(session_output_root)?;
    let candidate = canonical_root.join(&validated_name);

    let lmeta = fs::symlink_metadata(&candidate).map_err(|_| {
        StructuredMcpError::output_path_confined(
            "Confined result file does not exist or cannot be inspected.",
        )
    })?;
    if lmeta.file_type().is_symlink() || is_reparse_point(&lmeta) {
        return Err(StructuredMcpError::output_path_confined(
            "Confined result file was replaced by a symlink.",
        ));
    }
    if !lmeta.is_file() {
        return Err(StructuredMcpError::output_path_confined(
            "Confined result target is not a regular file.",
        ));
    }

    let canonical_target = fs::canonicalize(&candidate).map_err(|_| {
        StructuredMcpError::output_path_confined("Unable to canonicalize confined result file.")
    })?;
    if !canonical_target.starts_with(&canonical_root)
        || canonical_target.parent() != Some(canonical_root.as_path())
    {
        return Err(StructuredMcpError::output_path_confined(
            "Confined result file escaped session output directory.",
        ));
    }

    Ok(canonical_target)
}

fn capture_root_identity(canonical_root: &Path) -> Result<RootDirIdentity, StructuredMcpError> {
    let meta = fs::symlink_metadata(canonical_root).map_err(|_| {
        StructuredMcpError::output_path_confined("Session output root is no longer accessible.")
    })?;
    if meta.file_type().is_symlink() || is_reparse_point(&meta) || !meta.is_dir() {
        return Err(StructuredMcpError::output_path_confined(
            "Session output root is no longer a regular directory.",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(RootDirIdentity {
            dev: meta.dev(),
            ino: meta.ino(),
        })
    }
    #[cfg(not(unix))]
    {
        Ok(RootDirIdentity {})
    }
}

fn verify_canonical_ancestors_no_symlinks(canonical_path: &Path) -> Result<(), StructuredMcpError> {
    let mut cursor = Some(canonical_path);
    while let Some(path) = cursor {
        if !path.as_os_str().is_empty() {
            let meta = fs::symlink_metadata(path).map_err(|_| {
                StructuredMcpError::output_path_confined(
                    "Unable to verify canonical ancestor metadata.",
                )
            })?;
            if meta.file_type().is_symlink() || is_reparse_point(&meta) {
                return Err(StructuredMcpError::output_path_confined(
                    "Canonical session output root contains a symlink component.",
                ));
            }
        }
        cursor = path.parent();
    }
    Ok(())
}

fn verify_canonical_root_live(canonical_root: &Path) -> Result<(), StructuredMcpError> {
    verify_canonical_ancestors_no_symlinks(canonical_root)?;
    let meta = fs::symlink_metadata(canonical_root).map_err(|_| {
        StructuredMcpError::output_path_confined("Session output root is no longer accessible.")
    })?;
    if meta.file_type().is_symlink() || is_reparse_point(&meta) || !meta.is_dir() {
        return Err(StructuredMcpError::output_path_confined(
            "Session output root is no longer a regular directory.",
        ));
    }
    let resolved = fs::canonicalize(canonical_root).map_err(|_| {
        StructuredMcpError::output_path_confined("Failed to re-canonicalize session output root.")
    })?;
    if resolved != canonical_root {
        return Err(StructuredMcpError::output_path_confined(
            "Session output root canonical path changed.",
        ));
    }
    Ok(())
}

#[cfg(unix)]
#[allow(clippy::unnecessary_cast)]
fn stat_dev_ino(st: &libc::stat) -> (u64, u64) {
    // `st_dev` / `st_ino` widths vary across macOS (`i32`/`u64`) and Linux (`u64`/`u64`).
    (st.st_dev as u64, st.st_ino as u64)
}

#[cfg(unix)]
fn open_verified_root_dir_fd(
    canonical_root: &Path,
    expected_identity: Option<RootDirIdentity>,
) -> Result<std::os::fd::OwnedFd, StructuredMcpError> {
    use std::ffi::CString;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;

    verify_canonical_ancestors_no_symlinks(canonical_root)?;
    let c_root = CString::new(canonical_root.as_os_str().as_bytes()).map_err(|_| {
        StructuredMcpError::output_path_confined("Session output root contains an interior NUL.")
    })?;

    // SAFETY: `c_root` is a valid NUL-terminated path; `O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC`
    // refuses symlinks and non-directories atomically in the kernel.
    let raw_fd = unsafe {
        libc::open(
            c_root.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if raw_fd < 0 {
        return Err(StructuredMcpError::output_path_confined(
            "Unable to open verified session output root directory.",
        ));
    }
    // SAFETY: `raw_fd >= 0` was just returned exclusively by `libc::open`.
    let dir_fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };

    let mut st = std::mem::MaybeUninit::<libc::stat>::uninit();
    // SAFETY: `dir_fd` is a valid open descriptor and `st` points to writable `libc::stat`.
    if unsafe { libc::fstat(dir_fd.as_raw_fd(), st.as_mut_ptr()) } != 0 {
        return Err(StructuredMcpError::output_path_confined(
            "Unable to inspect opened session output root descriptor.",
        ));
    }
    // SAFETY: `fstat` succeeded and initialized `st`.
    let st = unsafe { st.assume_init() };
    if (st.st_mode & libc::S_IFMT) != libc::S_IFDIR {
        return Err(StructuredMcpError::output_path_confined(
            "Opened session output root descriptor is not a directory.",
        ));
    }
    let (opened_dev, opened_ino) = stat_dev_ino(&st);
    if let Some(expected) = expected_identity {
        if opened_dev != expected.dev || opened_ino != expected.ino {
            return Err(StructuredMcpError::output_path_confined(
                "Session output root directory identity changed after verification.",
            ));
        }
    }

    // Re-verify full ancestor chain and root identity after open so any swap
    // racing with `open` is caught before any `openat` executes.
    verify_canonical_ancestors_no_symlinks(canonical_root)?;
    let live_meta = fs::symlink_metadata(canonical_root).map_err(|_| {
        StructuredMcpError::output_path_confined("Session output root is no longer accessible.")
    })?;
    if live_meta.file_type().is_symlink()
        || !live_meta.is_dir()
        || live_meta.dev() != opened_dev
        || live_meta.ino() != opened_ino
    {
        return Err(StructuredMcpError::output_path_confined(
            "Session output root changed while verifying directory descriptor.",
        ));
    }

    Ok(dir_fd)
}

#[cfg(unix)]
fn verify_fd_matches_dir_leaf(
    dir_fd: std::os::fd::RawFd,
    c_leaf: &std::ffi::CString,
    file: &File,
) -> Result<(), StructuredMcpError> {
    use std::os::unix::fs::MetadataExt;

    let file_meta = file.metadata().map_err(|_| {
        StructuredMcpError::output_path_confined("Unable to inspect opened file metadata.")
    })?;
    if !file_meta.is_file() {
        return Err(StructuredMcpError::output_path_confined(
            "Opened output target is not a regular file.",
        ));
    }

    let mut leaf_st = std::mem::MaybeUninit::<libc::stat>::uninit();
    // SAFETY: `dir_fd` is an open directory fd, `c_leaf` is NUL-terminated, and
    // `AT_SYMLINK_NOFOLLOW` inspects the directory entry itself without following symlinks.
    if unsafe {
        libc::fstatat(
            dir_fd,
            c_leaf.as_ptr(),
            leaf_st.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    } != 0
    {
        return Err(StructuredMcpError::output_path_confined(
            "Unable to verify confined leaf metadata in directory descriptor.",
        ));
    }
    // SAFETY: `fstatat` succeeded and initialized `leaf_st`.
    let leaf_st = unsafe { leaf_st.assume_init() };
    if (leaf_st.st_mode & libc::S_IFMT) != libc::S_IFREG {
        return Err(StructuredMcpError::output_path_confined(
            "Confined leaf resolved to a symlink or non-regular file.",
        ));
    }
    let (leaf_dev, leaf_ino) = stat_dev_ino(&leaf_st);
    if file_meta.dev() != leaf_dev || file_meta.ino() != leaf_ino {
        return Err(StructuredMcpError::output_path_confined(
            "Confined file identity changed during open.",
        ));
    }
    Ok(())
}

#[cfg(unix)]
fn create_new_file_unix(
    canonical_root: &Path,
    root_identity: RootDirIdentity,
    relative_name: &str,
) -> Result<File, StructuredMcpError> {
    use std::ffi::CString;
    use std::os::fd::{AsRawFd, FromRawFd};

    let dir_fd = open_verified_root_dir_fd(canonical_root, Some(root_identity))?;
    let c_leaf = CString::new(relative_name.as_bytes()).map_err(|_| {
        StructuredMcpError::invalid_output_name("output_name contains an interior NUL byte.")
    })?;

    // SAFETY: `dir_fd` is a verified open directory descriptor, `c_leaf` is a validated
    // single filename component with no slashes or NULs, and mode is passed as `c_uint`
    // for C variadic promotion parity on both macOS and Linux.
    let raw_fd = unsafe {
        libc::openat(
            dir_fd.as_raw_fd(),
            c_leaf.as_ptr(),
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            0o600 as libc::c_uint,
        )
    };
    if raw_fd < 0 {
        let os_err = io::Error::last_os_error();
        if os_err.raw_os_error() == Some(libc::EEXIST) {
            let mut st = std::mem::MaybeUninit::<libc::stat>::uninit();
            // SAFETY: inspect existing leaf entry anchored to `dir_fd` without following symlinks.
            let stat_rc = unsafe {
                libc::fstatat(
                    dir_fd.as_raw_fd(),
                    c_leaf.as_ptr(),
                    st.as_mut_ptr(),
                    libc::AT_SYMLINK_NOFOLLOW,
                )
            };
            if stat_rc == 0 {
                // SAFETY: `fstatat` succeeded.
                let st = unsafe { st.assume_init() };
                if (st.st_mode & libc::S_IFMT) == libc::S_IFLNK {
                    return Err(StructuredMcpError::output_path_confined(
                        "Target output path is a symlink and cannot be written.",
                    ));
                }
            }
            return Err(StructuredMcpError::output_file_exists(relative_name));
        }
        if os_err.raw_os_error() == Some(libc::ELOOP) {
            return Err(StructuredMcpError::output_path_confined(
                "Target output path involves a symlink and cannot be written.",
            ));
        }
        return Err(StructuredMcpError::output_path_confined(
            "Unable to create confined output file.",
        ));
    }

    // SAFETY: `raw_fd >= 0` was just returned exclusively by `libc::openat`.
    let file = unsafe { File::from_raw_fd(raw_fd) };
    verify_fd_matches_dir_leaf(dir_fd.as_raw_fd(), &c_leaf, &file)?;
    Ok(file)
}

#[cfg(unix)]
fn open_confined_file_readonly_unix(
    canonical_root: &Path,
    validated_name: &str,
    expected_identity: Option<RootDirIdentity>,
) -> Result<File, StructuredMcpError> {
    use std::ffi::CString;
    use std::os::fd::{AsRawFd, FromRawFd};

    let dir_fd = open_verified_root_dir_fd(canonical_root, expected_identity)?;
    let c_leaf = CString::new(validated_name.as_bytes()).map_err(|_| {
        StructuredMcpError::output_path_confined("Result filename contains an interior NUL byte.")
    })?;

    // SAFETY: `dir_fd` is a verified open directory descriptor and `c_leaf` is a validated
    // single filename component. `O_NOFOLLOW | O_CLOEXEC` refuses symlinks atomically.
    let raw_fd = unsafe {
        libc::openat(
            dir_fd.as_raw_fd(),
            c_leaf.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if raw_fd < 0 {
        return Err(StructuredMcpError::output_path_confined(
            "Unable to open confined result file without following symlinks.",
        ));
    }
    // SAFETY: `raw_fd >= 0` was just returned exclusively by `libc::openat`.
    let file = unsafe { File::from_raw_fd(raw_fd) };
    verify_fd_matches_dir_leaf(dir_fd.as_raw_fd(), &c_leaf, &file)?;
    Ok(file)
}

#[cfg(not(unix))]
fn create_new_file_non_unix(
    canonical_root: &Path,
    relative_name: &str,
    target_path: &Path,
) -> Result<File, StructuredMcpError> {
    use std::fs::OpenOptions;

    verify_canonical_root_live(canonical_root)?;
    let file = match OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(target_path)
    {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
            if fs::symlink_metadata(target_path)
                .is_ok_and(|meta| meta.file_type().is_symlink() || is_reparse_point(&meta))
            {
                return Err(StructuredMcpError::output_path_confined(
                    "Target output path is a symlink or reparse point and cannot be written.",
                ));
            }
            return Err(StructuredMcpError::output_file_exists(relative_name));
        }
        Err(_) => {
            return Err(StructuredMcpError::output_path_confined(
                "Unable to create confined output file.",
            ));
        }
    };

    verify_canonical_root_live(canonical_root)?;
    verify_opened_regular_file_non_unix(&file, target_path)?;
    Ok(file)
}

#[cfg(not(unix))]
fn open_confined_file_readonly_non_unix(
    canonical_root: &Path,
    validated_name: &str,
) -> Result<File, StructuredMcpError> {
    use std::fs::OpenOptions;

    verify_canonical_root_live(canonical_root)?;
    let canonical_file = verify_confined_existing_file(canonical_root, validated_name)?;
    let file = OpenOptions::new()
        .read(true)
        .open(&canonical_file)
        .map_err(|_| {
            StructuredMcpError::output_path_confined(
                "Unable to open confined result file without following symlinks.",
            )
        })?;
    verify_canonical_root_live(canonical_root)?;
    verify_opened_regular_file_non_unix(&file, &canonical_file)?;
    Ok(file)
}

#[cfg(not(unix))]
fn verify_opened_regular_file_non_unix(
    file: &File,
    target_path: &Path,
) -> Result<(), StructuredMcpError> {
    let file_meta = file.metadata().map_err(|_| {
        StructuredMcpError::output_path_confined("Unable to inspect opened output file metadata.")
    })?;
    if !file_meta.is_file() {
        return Err(StructuredMcpError::output_path_confined(
            "Opened output target is not a regular file.",
        ));
    }
    let lmeta = fs::symlink_metadata(target_path).map_err(|_| {
        StructuredMcpError::output_path_confined("Unable to verify output file path metadata.")
    })?;
    if lmeta.file_type().is_symlink() || is_reparse_point(&lmeta) || !lmeta.is_file() {
        return Err(StructuredMcpError::output_path_confined(
            "Output target resolved to a symlink, reparse point, or non-regular file.",
        ));
    }
    Ok(())
}

#[cfg(windows)]
fn is_reparse_point(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
}

#[cfg(not(windows))]
fn is_reparse_point(_meta: &fs::Metadata) -> bool {
    false
}

#[cfg(target_os = "macos")]
fn is_allowed_os_root_symlink(ancestor: &Path) -> bool {
    let Some(path_str) = ancestor.to_str() else {
        return false;
    };
    let expected_target = match path_str {
        "/var" => "private/var",
        "/tmp" => "private/tmp",
        "/etc" => "private/etc",
        _ => return false,
    };
    fs::read_link(ancestor).is_ok_and(|target| target == Path::new(expected_target))
}

#[cfg(not(target_os = "macos"))]
fn is_allowed_os_root_symlink(_ancestor: &Path) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recoverable_error::McpErrorCode;
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;

    static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

    struct TempDirGuard {
        path: PathBuf,
    }

    impl TempDirGuard {
        fn new(label: &str) -> Self {
            let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "eostage_mcp_confinement_{label}_{}_{seq}",
                std::process::id()
            ));
            fs::create_dir_all(&dir).expect("create temp test dir");
            let canonical = fs::canonicalize(&dir).expect("canonicalize temp test dir");
            Self { path: canonical }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn rejects_traversal_separators_and_symlinks() {
        let root = TempDirGuard::new("t1");

        let bad_names = [
            "../../.ssh/authorized_keys",
            "../escape.tif",
            "sub/nested.tif",
            "sub\\nested.tif",
            "C:drive.tif",
            "file.tif:ads_stream",
            ".",
            "..",
            ".hidden.tif",
            "trailing_dot.",
            "",
            " leading.tif",
            "trailing.tif ",
            "null\0byte.tif",
            "ctrl\x07bell.tif",
            "wild*card.tif",
            "pipe|name.tif",
        ];

        for bad in bad_names {
            let err = resolve_confined_output_path(root.path(), bad, &[".tif"])
                .expect_err("invalid output_name must be rejected");
            assert!(!err.ok);
            assert!(err.recoverable, "name error should be recoverable: {bad:?}");
            assert!(
                matches!(
                    err.code,
                    McpErrorCode::InvalidOutputName | McpErrorCode::OutputPathConfined
                ),
                "unexpected error code {:?} for {bad:?}",
                err.code
            );
        }

        let too_long = format!("{}.tif", "a".repeat(MAX_OUTPUT_NAME_BYTES));
        let long_err = resolve_confined_output_path(root.path(), &too_long, &[".tif"])
            .expect_err("oversized output_name must fail");
        assert_eq!(long_err.code, McpErrorCode::InvalidOutputName);

        let wrong_ext = resolve_confined_output_path(root.path(), "valid.exe", &[".tif", ".json"])
            .expect_err("disallowed extension must fail");
        assert_eq!(wrong_ext.code, McpErrorCode::InvalidOutputExtension);
        assert!(wrong_ext.recoverable);
        assert_eq!(wrong_ext.suggested_tool.as_deref(), Some("schema"));

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let outside = TempDirGuard::new("t1_outside");

            // Symlink as session output root itself.
            let symlink_root = root.path().join("link_root");
            symlink(outside.path(), &symlink_root).expect("create symlink root");
            let err = resolve_confined_output_path(&symlink_root, "out.tif", &[".tif"])
                .expect_err("symlink root must be rejected");
            assert_eq!(err.code, McpErrorCode::OutputPathConfined);

            // Symlink as an ancestor of session output root.
            let nested_inside_outside = outside.path().join("nested_dir");
            fs::create_dir_all(&nested_inside_outside).expect("create nested dir");
            let through_symlink_ancestor = symlink_root.join("nested_dir");
            let err = resolve_confined_output_path(&through_symlink_ancestor, "out.tif", &[".tif"])
                .expect_err("symlink ancestor must be rejected");
            assert_eq!(err.code, McpErrorCode::OutputPathConfined);

            // Symlink at target filename inside real root.
            let outside_target = outside.path().join("victim.tif");
            fs::write(&outside_target, b"do-not-overwrite").expect("seed outside file");
            let link_target = root.path().join("link_out.tif");
            symlink(&outside_target, &link_target).expect("create target symlink");
            let err = create_confined_output_file(root.path(), "link_out.tif", &[".tif"])
                .expect_err("symlink target must be rejected");
            assert_eq!(err.code, McpErrorCode::OutputPathConfined);
            assert_eq!(
                fs::read(&outside_target).expect("read victim"),
                b"do-not-overwrite"
            );
        }
    }

    #[test]
    fn rejects_windows_reserved_names_cross_platform() {
        let root = TempDirGuard::new("t2");
        let reserved = [
            "CON",
            "con",
            "Con.tif",
            "PRN.json",
            "AUX.txt",
            "NUL",
            "nul.tif",
            "CON .tif",
            "CONIN$",
            "conin$.tif",
            "CONOUT$.json",
            "CLOCK$.txt",
            "COM1",
            "com9.tif",
            "LPT1.json",
            "lpt9.tif",
            "COM\u{00B9}.tif",
            "com\u{00B2}.json",
            "COM\u{00B3}",
            "LPT\u{00B9}.tif",
            "lpt\u{00B2}",
            "LPT\u{00B3}.json",
        ];
        for name in reserved {
            let err = resolve_confined_output_path(root.path(), name, &[])
                .expect_err("reserved Windows device name must be rejected on all OSes");
            assert_eq!(
                err.code,
                McpErrorCode::OutputPathConfined,
                "expected OutputPathConfined for {name:?}"
            );
            assert!(err.recoverable);
        }

        // Non-reserved similar names remain valid.
        let ok_target = resolve_confined_output_path(root.path(), "CONSOLE.tif", &[".tif"])
            .expect("CONSOLE.tif is not a reserved device name");
        assert_eq!(ok_target.relative_name(), "CONSOLE.tif");

        let ok_com10 = resolve_confined_output_path(root.path(), "COM10.tif", &[".tif"])
            .expect("COM10.tif is not a reserved device name");
        assert_eq!(ok_com10.relative_name(), "COM10.tif");
    }

    #[test]
    fn never_clobbers_existing_file_or_race() {
        let root = TempDirGuard::new("t3");

        // Sequential creation + collision check.
        let mut created =
            create_confined_output_file(root.path(), "filtered_coh.tif", &[".tif", ".tiff"])
                .expect("first create should succeed");
        created
            .file_mut()
            .write_all(b"original-payload")
            .expect("write original payload");
        created.file().sync_all().expect("sync file");
        drop(created);

        let err = create_confined_output_file(root.path(), "filtered_coh.tif", &[".tif"])
            .expect_err("second create on same name must fail without clobbering");
        assert_eq!(err.code, McpErrorCode::OutputFileExists);
        assert!(err.recoverable);
        assert_eq!(
            fs::read(root.path().join("filtered_coh.tif")).expect("read original"),
            b"original-payload"
        );

        // Concurrent atomic race across 8 threads targeting the same output_name.
        let barrier = Arc::new(std::sync::Barrier::new(8));
        let root_path = Arc::new(root.path().to_path_buf());
        let mut handles = Vec::new();
        for idx in 0..8usize {
            let b = Arc::clone(&barrier);
            let rp = Arc::clone(&root_path);
            handles.push(std::thread::spawn(move || {
                b.wait();
                match create_confined_output_file(&rp, "race_output.json", &[".json"]) {
                    Ok(mut file) => {
                        let _ = write!(file.file_mut(), "winner-{idx}");
                        Ok(idx)
                    }
                    Err(err) => Err(err.code),
                }
            }));
        }

        let mut winners = 0usize;
        let mut exists_errors = 0usize;
        for h in handles {
            match h.join().expect("thread join") {
                Ok(_) => winners += 1,
                Err(McpErrorCode::OutputFileExists) => exists_errors += 1,
                Err(other) => panic!("unexpected error in race: {other:?}"),
            }
        }
        assert_eq!(winners, 1, "exactly one writer must win create_new");
        assert_eq!(
            exists_errors, 7,
            "remaining writers must get OutputFileExists"
        );
    }

    #[test]
    fn verify_confined_existing_file_detects_symlink_swap() {
        let root = TempDirGuard::new("t3_existing");
        let mut created = create_confined_output_file(root.path(), "result.json", &[".json"])
            .expect("create confined file");
        created
            .file_mut()
            .write_all(b"{\"ok\":true}")
            .expect("write json");
        drop(created);

        let verified = verify_confined_existing_file(root.path(), "result.json")
            .expect("regular confined file verifies");
        assert_eq!(verified, root.path().join("result.json"));

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let outside = TempDirGuard::new("t3_existing_out");
            let decoy = outside.path().join("decoy.json");
            fs::write(&decoy, b"{\"secret\":true}").expect("write decoy");
            fs::remove_file(root.path().join("result.json")).expect("remove original");
            symlink(&decoy, root.path().join("result.json")).expect("swap symlink");

            let err = verify_confined_existing_file(root.path(), "result.json")
                .expect_err("swapped symlink must be rejected");
            assert_eq!(err.code, McpErrorCode::OutputPathConfined);
        }
    }

    #[cfg(unix)]
    #[test]
    fn ancestor_directory_symlink_swap_is_blocked_before_create_and_read() {
        use std::os::unix::fs::symlink;

        let base = TempDirGuard::new("ancestor_swap_base");
        let outside = TempDirGuard::new("ancestor_swap_outside");

        let real_parent = base.path().join("parent");
        let real_session = real_parent.join("session");
        fs::create_dir_all(&real_session).expect("create real session dir");

        let evil_parent = outside.path().join("evil_parent");
        let evil_session = evil_parent.join("session");
        fs::create_dir_all(&evil_session).expect("create evil session dir");

        // Resolve target while ancestry is clean.
        let target = resolve_confined_output_path(&real_session, "escaped.json", &[".json"])
            .expect("resolve confined target");

        // Seed an existing valid file before the swap to also test anchored read rejection.
        let mut seeded = create_confined_output_file(&real_session, "existing.json", &[".json"])
            .expect("create seeded file");
        seeded
            .file_mut()
            .write_all(br#"{"legit":true}"#)
            .expect("write seeded");
        let seeded_target = seeded.target().clone();
        drop(seeded);

        // Place a decoy with the same filename in the outside directory.
        fs::write(evil_session.join("existing.json"), br#"{"decoy":true}"#).expect("write decoy");

        // Swap the ancestor `/base/parent` to a symlink pointing to `/outside/evil_parent`.
        let moved_parent = base.path().join("parent_moved");
        fs::rename(&real_parent, &moved_parent).expect("move original parent");
        symlink(&evil_parent, &real_parent).expect("swap ancestor symlink");

        // 1. `create_new_file` MUST fail closed and MUST NOT create any file outside.
        let create_err = target
            .create_new_file()
            .expect_err("ancestor symlink swap must block create_new_file");
        assert_eq!(create_err.code, McpErrorCode::OutputPathConfined);
        assert!(
            !evil_session.join("escaped.json").exists(),
            "no file may be created inside redirected outside directory"
        );

        // 2. `open_confined_file_readonly` MUST also fail closed on ancestor swap.
        let read_err = open_confined_file_readonly(
            seeded_target.canonical_root(),
            seeded_target.relative_name(),
            Some(seeded_target.root_identity()),
        )
        .expect_err("ancestor symlink swap must block anchored readonly open");
        assert_eq!(read_err.code, McpErrorCode::OutputPathConfined);
    }
}
