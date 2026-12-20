//! Renaming a conflicting file aside (downloader D3). The Owner's rule: a
//! file that cannot be reused is neither deleted nor overwritten; it is kept
//! in its directory as "<name>.eostage-conflict-<time>" for the user to
//! remove, and the planned file is downloaded anew.

use std::io;
use std::path::{Path, PathBuf};

/// The marker between the original name and the conflict time.
pub(crate) const CONFLICT_MARKER: &str = ".eostage-conflict-";

const MAX_NAME_ATTEMPTS: u32 = 99;

/// Why a conflicting file could not be renamed aside.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum QuarantineError {
    /// Every conflict name for this time already exists.
    NamesExhausted,
    /// The rename failed (in use, access denied, missing parent).
    Io(io::ErrorKind),
}

/// The conflict name of `file_name` for `stamp` (a compact UTC time such as
/// 20261020T010203Z); the second and later attempts add "-2", "-3", ...
pub(crate) fn conflict_name(file_name: &str, stamp: &str, attempt: u32) -> String {
    if attempt <= 1 {
        format!("{file_name}{CONFLICT_MARKER}{stamp}")
    } else {
        format!("{file_name}{CONFLICT_MARKER}{stamp}-{attempt}")
    }
}

/// The compact form of an RFC 3339 UTC time ("2026-10-20T01:02:03Z" becomes
/// "20261020T010203Z"), safe in Windows file names.
pub(crate) fn conflict_stamp(rfc3339_utc: &str) -> String {
    rfc3339_utc
        .chars()
        .filter(|character| !matches!(character, '-' | ':'))
        .collect()
}

/// Renames `destination` to its first free conflict name in the same
/// directory, never replacing an existing file, and returns the new path.
pub(crate) fn quarantine_conflict(
    destination: &Path,
    stamp: &str,
) -> Result<PathBuf, QuarantineError> {
    let parent = destination
        .parent()
        .ok_or(QuarantineError::Io(io::ErrorKind::InvalidInput))?;
    let file_name = destination
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or(QuarantineError::Io(io::ErrorKind::InvalidInput))?;
    for attempt in 1..=MAX_NAME_ATTEMPTS {
        let target = parent.join(conflict_name(file_name, stamp, attempt));
        match rename_no_replace(destination, &target) {
            Ok(()) => return Ok(target),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(QuarantineError::Io(error.kind())),
        }
    }
    Err(QuarantineError::NamesExhausted)
}

#[cfg(windows)]
fn rename_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;

    let wide = |path: &Path| -> Vec<u16> {
        crate::long_path::native_path(path)
            .as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect()
    };
    let (source, target) = (wide(from), wide(to));
    // Flags 0: never MOVEFILE_REPLACE_EXISTING, never a copy to another volume.
    // SAFETY: both buffers are NUL-terminated and outlive the call.
    if unsafe { MoveFileExW(source.as_ptr(), target.as_ptr(), 0) } == 0 {
        let error = io::Error::last_os_error();
        // ERROR_FILE_EXISTS, ERROR_ALREADY_EXISTS
        if matches!(error.raw_os_error(), Some(80 | 183)) {
            return Err(io::Error::new(io::ErrorKind::AlreadyExists, error));
        }
        return Err(error);
    }
    Ok(())
}

#[cfg(not(windows))]
fn is_hard_link_unsupported(error: &io::Error) -> bool {
    if error.kind() == io::ErrorKind::Unsupported {
        return true;
    }
    // macOS: ENOTSUP = 45, EOPNOTSUPP = 102, EXDEV = 18, EPERM = 1 (ExFAT/FAT32)
    // Linux: EOPNOTSUPP/ENOTSUP = 95, EXDEV = 18, EPERM = 1
    #[cfg(target_os = "macos")]
    {
        matches!(error.raw_os_error(), Some(45 | 102 | 18 | 1))
    }
    #[cfg(not(target_os = "macos"))]
    {
        matches!(error.raw_os_error(), Some(95 | 18 | 1))
    }
}

#[cfg(not(windows))]
fn copy_no_replace_and_remove(from: &Path, to: &Path) -> io::Result<()> {
    let expected_len = std::fs::metadata(from)?.len();
    let mut src = std::fs::File::open(from)?;
    // Atomically reserve the target path without replacing an existing file.
    let mut dst = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(to)?;
    let copy_result = (|| -> io::Result<()> {
        let copied = io::copy(&mut src, &mut dst)?;
        dst.sync_all()?;
        let written_len = dst.metadata()?.len();
        if copied != expected_len || written_len != expected_len {
            return Err(io::Error::other(
                "quarantine copy byte count did not match source file",
            ));
        }
        Ok(())
    })();
    drop(dst);
    drop(src);
    if let Err(error) = copy_result {
        let _ = std::fs::remove_file(to);
        return Err(error);
    }
    if let Err(error) = std::fs::remove_file(from) {
        let _ = std::fs::remove_file(to);
        return Err(error);
    }
    Ok(())
}

#[cfg(not(windows))]
fn rename_no_replace_with<F>(from: &Path, to: &Path, link_fn: F) -> io::Result<()>
where
    F: FnOnce(&Path, &Path) -> io::Result<()>,
{
    // A hard link fails when the target exists; the original name is removed
    // only after the conflict name holds the file. On filesystems that do not
    // support hard links (e.g. ExFAT/FAT32), fall back to an exclusive copy +
    // exact-size verification + remove.
    match link_fn(from, to) {
        Ok(()) => std::fs::remove_file(from),
        Err(error) if is_hard_link_unsupported(&error) => copy_no_replace_and_remove(from, to),
        Err(error) => Err(error),
    }
}

#[cfg(not(windows))]
fn rename_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    rename_no_replace_with(from, to, |src, dst| std::fs::hard_link(src, dst))
}

#[cfg(all(test, not(windows)))]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_test_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "insar-quarantine-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    #[test]
    fn rename_no_replace_falls_back_to_verified_copy_when_hard_link_is_unsupported() {
        let dir = unique_test_dir("unsupported");
        let src = dir.join("burst.tiff");
        let dst = dir.join("burst.tiff.eostage-conflict-20261220T000000Z");
        let payload = b"synthetic-exfat-burst-payload-1234567890";
        std::fs::write(&src, payload).expect("write source");

        rename_no_replace_with(&src, &dst, |_, _| {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "hard links unsupported on exfat",
            ))
        })
        .expect("fallback copy must succeed");

        assert!(
            !src.exists(),
            "source file must be removed after verified copy"
        );
        assert_eq!(std::fs::read(&dst).expect("read quarantined copy"), payload);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rename_no_replace_fallback_preserves_already_exists_without_overwriting() {
        let dir = unique_test_dir("exists");
        let src = dir.join("burst.xml");
        let dst = dir.join("burst.xml.eostage-conflict-20261220T000000Z");
        std::fs::write(&src, b"new-conflict").expect("write source");
        std::fs::write(&dst, b"existing-quarantined").expect("write existing");

        let err = rename_no_replace_with(&src, &dst, |_, _| {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "hard links unsupported on exfat",
            ))
        })
        .expect_err("existing target must not be overwritten");

        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert!(
            src.exists(),
            "source must remain untouched on AlreadyExists"
        );
        assert_eq!(
            std::fs::read(&dst).expect("read existing"),
            b"existing-quarantined"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
