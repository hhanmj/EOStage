//! Cross-platform output filename validation and session directory confinement.
//!
//! Enforces strict filename rules (no path separators, traversal segments,
//! NUL/control characters, surrounding whitespace/dots, or Windows reserved
//! device stems on any OS), verifies non-symlink directory ancestry, and opens
//! new output files atomically with `create_new(true)` (plus `O_NOFOLLOW` on
//! Unix) so existing files are never clobbered.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use crate::recoverable_error::StructuredMcpError;

/// Maximum UTF-8 byte length permitted for an `output_name` argument.
pub const MAX_OUTPUT_NAME_BYTES: usize = 128;

/// Verified output destination strictly confined to a canonical session output root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfinedOutputTarget {
    canonical_root: PathBuf,
    relative_name: String,
    target_path: PathBuf,
}

impl ConfinedOutputTarget {
    pub fn canonical_root(&self) -> &Path {
        &self.canonical_root
    }

    pub fn relative_name(&self) -> &str {
        &self.relative_name
    }

    pub fn target_path(&self) -> &Path {
        &self.target_path
    }

    /// Atomically creates a brand-new output file at this confined target.
    ///
    /// Uses `OpenOptions::create_new(true)` (and `O_NOFOLLOW` on Unix) so
    /// existing files are never truncated or overwritten and symlinks cannot be
    /// followed during creation.
    pub fn create_new_file(&self) -> Result<File, StructuredMcpError> {
        verify_canonical_root_live(&self.canonical_root)?;

        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.custom_flags(libc::O_NOFOLLOW);
        }

        let file = match opts.open(&self.target_path) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                // On Unix, O_CREAT | O_EXCL | O_NOFOLLOW yields EEXIST even when
                // the existing entry is a symlink; classify symlinks distinctly.
                if fs::symlink_metadata(&self.target_path)
                    .is_ok_and(|meta| meta.file_type().is_symlink())
                {
                    return Err(StructuredMcpError::output_path_confined(
                        "Target output path is a symlink and cannot be written.",
                    ));
                }
                return Err(StructuredMcpError::output_file_exists(&self.relative_name));
            }
            Err(err) => {
                #[cfg(unix)]
                if err.raw_os_error() == Some(libc::ELOOP) {
                    return Err(StructuredMcpError::output_path_confined(
                        "Target output path involves a symlink and cannot be written.",
                    ));
                }
                let _ = err;
                return Err(StructuredMcpError::output_path_confined(
                    "Unable to create confined output file.",
                ));
            }
        };

        verify_opened_regular_file(&file, &self.target_path)?;
        Ok(file)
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
    if root_meta.file_type().is_symlink() {
        return Err(StructuredMcpError::output_path_confined(
            "Session output root must not be a symlink.",
        ));
    }
    if !root_meta.is_dir() {
        return Err(StructuredMcpError::output_path_confined(
            "Session output root must be a directory.",
        ));
    }

    // Verify every existing ancestor of the provided root is non-symlink.
    let mut cursor = session_output_root.parent();
    while let Some(ancestor) = cursor {
        if !ancestor.as_os_str().is_empty() {
            let meta = fs::symlink_metadata(ancestor).map_err(|_| {
                StructuredMcpError::output_path_confined(
                    "Unable to inspect ancestor of session output root.",
                )
            })?;
            if meta.file_type().is_symlink() && !is_allowed_os_root_symlink(ancestor) {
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
    let target_path = canonical_root.join(&validated_name);

    if target_path.parent() != Some(canonical_root.as_path()) {
        return Err(StructuredMcpError::output_path_confined(
            "Resolved output path escaped the session output root.",
        ));
    }

    match fs::symlink_metadata(&target_path) {
        Ok(meta) if meta.file_type().is_symlink() => {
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

/// Re-verifies an existing confined file inside `session_output_root` before
/// reading (blocking symlinks, directory swaps, or escapes).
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
    if lmeta.file_type().is_symlink() {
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

fn verify_canonical_ancestors_no_symlinks(canonical_path: &Path) -> Result<(), StructuredMcpError> {
    let mut cursor = Some(canonical_path);
    while let Some(path) = cursor {
        if !path.as_os_str().is_empty() {
            let meta = fs::symlink_metadata(path).map_err(|_| {
                StructuredMcpError::output_path_confined(
                    "Unable to verify canonical ancestor metadata.",
                )
            })?;
            if meta.file_type().is_symlink() {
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
    let meta = fs::symlink_metadata(canonical_root).map_err(|_| {
        StructuredMcpError::output_path_confined("Session output root is no longer accessible.")
    })?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(StructuredMcpError::output_path_confined(
            "Session output root is no longer a regular directory.",
        ));
    }
    Ok(())
}

fn verify_opened_regular_file(file: &File, target_path: &Path) -> Result<(), StructuredMcpError> {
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
    if lmeta.file_type().is_symlink() || !lmeta.is_file() {
        return Err(StructuredMcpError::output_path_confined(
            "Output target resolved to a symlink or non-regular file.",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if file_meta.dev() != lmeta.dev() || file_meta.ino() != lmeta.ino() {
            return Err(StructuredMcpError::output_path_confined(
                "Output file inode changed during open.",
            ));
        }
    }
    Ok(())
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
}
