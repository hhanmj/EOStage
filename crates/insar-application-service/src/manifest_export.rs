use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::{ApplicationService, ApplicationServiceError};

const MAX_MANIFEST_CSV_BYTES: usize = 32 * 1024 * 1024;
const MAX_SUGGESTED_FILE_NAME_CHARS: usize = 180;

static TEMP_NONCE_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ExportDownloadTaskManifestCsvRequest {
    pub task_id: String,
    pub csv_content: String,
    #[serde(default)]
    pub suggested_file_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportDownloadTaskManifestCsvResponse {
    pub ok: bool,
    pub output_path: String,
    pub directory: String,
}

const RESERVED_WINDOWS_DEVICE_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

fn is_windows_reserved_device_name(raw: &str) -> bool {
    let trimmed = raw.trim_end_matches([' ', '.']);
    let stem = trimmed
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches(' ');
    if stem.is_empty() {
        return false;
    }
    let upper = stem.to_ascii_uppercase();
    RESERVED_WINDOWS_DEVICE_NAMES.contains(&upper.as_str())
}

fn sanitize_task_id_stem(task_id: &str) -> String {
    let sanitized: String = task_id
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
                ch
            } else {
                '_'
            }
        })
        .collect();
    if sanitized.is_empty() {
        "task".to_owned()
    } else {
        sanitized
    }
}

fn validate_task_id(task_id: &str) -> Result<(), ApplicationServiceError> {
    if task_id.is_empty()
        || task_id == "."
        || task_id.chars().count() > 128
        || task_id.trim() != task_id
        || task_id.chars().any(char::is_control)
        || task_id.contains('/')
        || task_id.contains('\\')
        || task_id.contains(':')
        || task_id.contains("..")
        || !task_id.chars().any(|ch| ch.is_ascii_alphanumeric())
        || is_windows_reserved_device_name(task_id)
    {
        return Err(ApplicationServiceError::InvalidRequest {
            reason: "manifest csv task id is invalid".to_owned(),
        });
    }
    let stem = sanitize_task_id_stem(task_id);
    if is_windows_reserved_device_name(&stem) {
        return Err(ApplicationServiceError::InvalidRequest {
            reason: "manifest csv task id is invalid".to_owned(),
        });
    }
    Ok(())
}

fn has_csv_extension_ci(raw: &str) -> bool {
    let mut rev = raw.chars().rev();
    matches!(
        (rev.next(), rev.next(), rev.next(), rev.next(), rev.next()),
        (
            Some('v' | 'V'),
            Some('s' | 'S'),
            Some('c' | 'C'),
            Some('.'),
            Some(_),
        )
    )
}

fn resolve_manifest_file_name(
    task_id: &str,
    suggested_file_name: Option<&str>,
) -> Result<String, ApplicationServiceError> {
    let canonical = format!("{}-manifest.csv", sanitize_task_id_stem(task_id));
    if is_windows_reserved_device_name(&canonical) {
        return Err(ApplicationServiceError::InvalidRequest {
            reason: "manifest csv task id is invalid".to_owned(),
        });
    }
    match suggested_file_name {
        None => Ok(canonical),
        Some(raw) => {
            if raw.is_empty()
                || raw.trim() != raw
                || raw.chars().count() > MAX_SUGGESTED_FILE_NAME_CHARS
                || raw.chars().any(char::is_control)
                || raw.contains('/')
                || raw.contains('\\')
                || raw.contains(':')
                || raw.contains("..")
                || raw.starts_with('.')
                || is_windows_reserved_device_name(raw)
            {
                return Err(ApplicationServiceError::InvalidRequest {
                    reason: "manifest csv filename is invalid".to_owned(),
                });
            }
            if !has_csv_extension_ci(raw) {
                return Err(ApplicationServiceError::InvalidRequest {
                    reason: "manifest csv filename must end with .csv".to_owned(),
                });
            }
            if raw != canonical {
                return Err(ApplicationServiceError::InvalidRequest {
                    reason: "manifest csv filename must match the task canonical manifest filename"
                        .to_owned(),
                });
            }
            Ok(canonical)
        }
    }
}

fn validate_csv_content(csv_content: &str) -> Result<(), ApplicationServiceError> {
    if csv_content.trim().is_empty() {
        return Err(ApplicationServiceError::InvalidRequest {
            reason: "manifest csv content must not be empty".to_owned(),
        });
    }
    if csv_content.len() > MAX_MANIFEST_CSV_BYTES {
        return Err(ApplicationServiceError::InvalidRequest {
            reason: "manifest csv content exceeds 32 MiB safety limit".to_owned(),
        });
    }
    if csv_content.contains('\0') {
        return Err(ApplicationServiceError::InvalidRequest {
            reason: "manifest csv content contains null bytes".to_owned(),
        });
    }
    Ok(())
}

fn ensure_safe_directory(dir: &Path) -> Result<(), ApplicationServiceError> {
    match fs::symlink_metadata(dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(ApplicationServiceError::InvalidRequest {
                    reason: "manifest csv directory symlink refused".to_owned(),
                });
            }
            if !meta.is_dir() {
                return Err(ApplicationServiceError::InvalidRequest {
                    reason: "manifest csv destination is not a directory".to_owned(),
                });
            }
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            fs::create_dir_all(dir).map_err(|create_err| {
                ApplicationServiceError::InvalidRequest {
                    reason: format!(
                        "manifest csv directory could not be created ({})",
                        create_err.kind()
                    ),
                }
            })?;
            let meta = fs::symlink_metadata(dir).map_err(|stat_err| {
                ApplicationServiceError::InvalidRequest {
                    reason: format!(
                        "manifest csv directory could not be verified ({})",
                        stat_err.kind()
                    ),
                }
            })?;
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(ApplicationServiceError::InvalidRequest {
                    reason: "manifest csv directory symlink refused".to_owned(),
                });
            }
            Ok(())
        }
        Err(err) => Err(ApplicationServiceError::InvalidRequest {
            reason: format!("manifest csv directory is inaccessible ({})", err.kind()),
        }),
    }
}

fn ensure_target_not_symlink_or_dir(target: &Path) -> Result<(), ApplicationServiceError> {
    match fs::symlink_metadata(target) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(ApplicationServiceError::InvalidRequest {
                    reason: "manifest csv target symlink refused".to_owned(),
                });
            }
            if meta.is_dir() {
                return Err(ApplicationServiceError::InvalidRequest {
                    reason: "manifest csv target is a directory".to_owned(),
                });
            }
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(ApplicationServiceError::InvalidRequest {
            reason: format!("manifest csv target could not be checked ({})", err.kind()),
        }),
    }
}

struct OwnedTempFile<'a> {
    path: Option<&'a Path>,
}

impl<'a> OwnedTempFile<'a> {
    fn arm(path: &'a Path) -> Self {
        Self { path: Some(path) }
    }

    fn defuse(mut self) {
        self.path = None;
    }
}

impl Drop for OwnedTempFile<'_> {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            let _ = fs::remove_file(path);
        }
    }
}

fn create_unique_temp_path(dir: &Path, file_name: &str) -> std::path::PathBuf {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let seq = TEMP_NONCE_COUNTER.fetch_add(1, Ordering::Relaxed);
    dir.join(format!(
        ".{file_name}.tmp-{}-{nonce}-{seq}",
        std::process::id()
    ))
}

fn replace_target_file(src: &Path, dst: &Path) -> io::Result<()> {
    fs::rename(src, dst)
}

fn write_opened_temp_and_replace<F>(
    mut file: fs::File,
    temp_path: &Path,
    target_path: &Path,
    payload: &[u8],
    replace_fn: F,
) -> Result<(), ApplicationServiceError>
where
    F: FnOnce(&Path, &Path) -> io::Result<()>,
{
    // Cleanup is armed only after `create_new(true)` succeeded, so we never
    // unlink a pre-existing file owned by another process or writer.
    let owned_temp = OwnedTempFile::arm(temp_path);

    file.write_all(payload)
        .and_then(|()| file.sync_all())
        .map_err(|err| ApplicationServiceError::InvalidRequest {
            reason: format!("manifest csv could not be written ({})", err.kind()),
        })?;
    drop(file);

    ensure_target_not_symlink_or_dir(target_path)?;

    // Replace atomically in place without unlinking `target_path` beforehand.
    replace_fn(temp_path, target_path).map_err(|err| ApplicationServiceError::InvalidRequest {
        reason: format!("manifest csv could not be saved ({})", err.kind()),
    })?;
    owned_temp.defuse();
    Ok(())
}

#[cfg(test)]
fn write_atomic_csv_with_replacer<F>(
    temp_path: &Path,
    target_path: &Path,
    payload: &[u8],
    replace_fn: F,
) -> Result<(), ApplicationServiceError>
where
    F: FnOnce(&Path, &Path) -> io::Result<()>,
{
    let file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(temp_path)
        .map_err(|err| ApplicationServiceError::InvalidRequest {
            reason: format!("manifest csv could not be written ({})", err.kind()),
        })?;
    write_opened_temp_and_replace(file, temp_path, target_path, payload, replace_fn)
}

fn write_atomic_csv(
    dir: &Path,
    file_name: &str,
    target_path: &Path,
    payload: &[u8],
) -> Result<(), ApplicationServiceError> {
    const MAX_TEMP_ATTEMPTS: usize = 8;
    for attempt in 0..MAX_TEMP_ATTEMPTS {
        let temp_path = create_unique_temp_path(dir, file_name);
        let file = match OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&temp_path)
        {
            Ok(file) => file,
            Err(err)
                if err.kind() == io::ErrorKind::AlreadyExists
                    && attempt + 1 < MAX_TEMP_ATTEMPTS =>
            {
                continue;
            }
            Err(err) => {
                return Err(ApplicationServiceError::InvalidRequest {
                    reason: format!("manifest csv could not be written ({})", err.kind()),
                });
            }
        };
        return write_opened_temp_and_replace(
            file,
            &temp_path,
            target_path,
            payload,
            replace_target_file,
        );
    }
    unreachable!("MAX_TEMP_ATTEMPTS loop always returns")
}

impl ApplicationService {
    /// Export a task's manifest CSV directly into the persisted `output_root`
    /// resolved from `TaskStore` for `task_id`. Callers never supply a directory
    /// path, and invalid/traversal/symlink inputs are rejected before touching disk.
    pub fn export_download_task_manifest_csv(
        &self,
        request: &ExportDownloadTaskManifestCsvRequest,
    ) -> Result<ExportDownloadTaskManifestCsvResponse, ApplicationServiceError> {
        validate_task_id(&request.task_id)?;
        validate_csv_content(&request.csv_content)?;
        let file_name =
            resolve_manifest_file_name(&request.task_id, request.suggested_file_name.as_deref())?;

        self.startup()?;
        let store = self.store_handle()?;
        let destination_root = store
            .lock()
            .map_err(|_| ApplicationServiceError::StatePoisoned)?
            .resolve_task_output_root_unversioned(&request.task_id)?;

        if !destination_root.is_absolute() {
            return Err(ApplicationServiceError::InvalidRequest {
                reason: "manifest csv directory must be an absolute path".to_owned(),
            });
        }

        ensure_safe_directory(&destination_root)?;
        let target_path = destination_root.join(&file_name);
        ensure_target_not_symlink_or_dir(&target_path)?;

        let body = request
            .csv_content
            .strip_prefix('\u{FEFF}')
            .unwrap_or(&request.csv_content);
        let mut payload = Vec::with_capacity(3 + body.len());
        payload.extend_from_slice("\u{FEFF}".as_bytes());
        payload.extend_from_slice(body.as_bytes());

        write_atomic_csv(&destination_root, &file_name, &target_path, &payload)?;

        Ok(ExportDownloadTaskManifestCsvResponse {
            ok: true,
            output_path: target_path.to_string_lossy().into_owned(),
            directory: destination_root.to_string_lossy().into_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use insar_core::{
        DownloadLayout, FrozenSearchBatch, SearchWorkbenchState, SnapshotItem,
        StoreCreateTaskRequest, StoreSearchBatchRequest,
    };
    use insar_store::TaskStore;
    use serde_json::{json, Map, Value};
    use std::path::PathBuf;

    struct TempDirGuard(PathBuf);

    impl TempDirGuard {
        fn new(label: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let seq = SEQ.fetch_add(1, Ordering::Relaxed);
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "eostage-manifest-export-{label}-{}-{nonce}-{seq}",
                std::process::id()
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn obj(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    fn seed_service(base: &Path, task_id: &str, output_root: &Path) -> ApplicationService {
        let store_path = base.join("tasks.sqlite3");
        let mut store = TaskStore::open(&store_path).unwrap();
        let item = SnapshotItem {
            item_id: "S1-A".to_owned(),
            provider_id: "asf.sentinel1".to_owned(),
            display_name: "S1-A.zip".to_owned(),
            acquisition_datetime: Some("2026-12-13T21:11:05.000000Z".to_owned()),
            footprint_geojson: None,
            metadata: Map::new(),
            payload: obj(json!({"file_name": "S1-A.zip"})),
            asset_access: None,
            execution_policy: None,
        };
        store
            .save_search_batch(&StoreSearchBatchRequest {
                activate_workbench: true,
                batch: FrozenSearchBatch {
                    schema_version: 1,
                    batch_id: format!("batch-{task_id}"),
                    provider_id: "asf.sentinel1".to_owned(),
                    created_at: "2026-12-13T21:00:00Z".to_owned(),
                    aoi_name: "AOI".to_owned(),
                    aoi_geojson: Some(obj(json!({
                        "type": "Polygon",
                        "coordinates": [[[100, 30], [101, 30], [101, 31], [100, 31], [100, 30]]]
                    }))),
                    query: obj(json!({"product_type": "SLC"})),
                    search_stats: None,
                    candidates: vec![item],
                },
                workbench: SearchWorkbenchState {
                    batch_id: format!("batch-{task_id}"),
                    checked_item_ids: vec!["S1-A".to_owned()],
                    page_index: 0,
                    page_size: 24,
                    revision: 0,
                },
            })
            .unwrap();
        store
            .create_task(&StoreCreateTaskRequest {
                task_id: task_id.to_owned(),
                batch_id: format!("batch-{task_id}"),
                selected_item_ids: vec!["S1-A".to_owned()],
                checked_item_ids: vec!["S1-A".to_owned()],
                page_index: 0,
                page_size: 24,
                output_root: output_root.to_path_buf(),
                layout: DownloadLayout::Direct,
                concurrency: 1,
                created_at: "2026-12-13T21:01:00Z".to_owned(),
            })
            .unwrap();
        drop(store);
        ApplicationService::new(crate::ApplicationServiceConfig::business_store(&store_path))
    }

    #[test]
    fn manifest_export_refuses_path_traversal_and_invalid_filenames_with_zero_side_effects() {
        let dir = TempDirGuard::new("traversal");
        let output_root = dir.path().join("downloads");
        let service = seed_service(dir.path(), "task-1", &output_root);

        for bad_name in [
            "../evil.csv",
            "..\\evil.csv",
            "sub/evil.csv",
            "sub\\evil.csv",
            "C:evil.csv",
            ".hidden.csv",
            "manifest.txt",
            ".csv",
            "",
            // Multi-byte non-ASCII UTF-8 inputs must be rejected safely without panicking
            "éabc",
            "é.csv",
            "é-task-1-manifest.csv",
            "日本語.csv",
            "other.csv",
            "manifest.csv",
            "task-2-manifest.csv",
            "task-1.csv",
            "task-1-other.csv",
            "task-1..csv",
            // Windows reserved device names
            "CON.csv",
            "prn.csv",
            "AUX.csv",
            "nul.csv",
            "COM1.csv",
            "com9.csv",
            "LPT1.csv",
            "lpt9.csv",
            "CON.task-1.csv",
        ] {
            let err = service
                .export_download_task_manifest_csv(&ExportDownloadTaskManifestCsvRequest {
                    task_id: "task-1".to_owned(),
                    csv_content: "filename,scene_id\na,b\n".to_owned(),
                    suggested_file_name: Some(bad_name.to_owned()),
                })
                .unwrap_err();
            assert_eq!(err.code(), "V3_APPLICATION_INVALID_REQUEST", "{bad_name}");
            assert!(
                !output_root.exists(),
                "rejected filename '{bad_name}' must not create output_root"
            );
        }

        for bad_task in [
            "../task", "task/1", "task\\1", "", "___", "CON", "nul", "COM1", "LPT9",
        ] {
            let err = service
                .export_download_task_manifest_csv(&ExportDownloadTaskManifestCsvRequest {
                    task_id: bad_task.to_owned(),
                    csv_content: "filename,scene_id\na,b\n".to_owned(),
                    suggested_file_name: None,
                })
                .unwrap_err();
            assert_eq!(err.code(), "V3_APPLICATION_INVALID_REQUEST", "{bad_task}");
            assert!(
                !output_root.exists(),
                "rejected task_id '{bad_task}' must not create output_root"
            );
        }
    }

    #[test]
    fn manifest_export_accepts_task_owned_manifest_patterns_and_preserves_files_on_temp_or_replace_failure(
    ) {
        let dir = TempDirGuard::new("atomic-guards");
        let output_root = dir.path().join("atomic-downloads");
        fs::create_dir_all(&output_root).unwrap();

        // Strict canonical task-owned filename check: task `foo` accepts only `foo-manifest.csv`,
        // rejecting any prefixed/suffixed lookalikes like `bar-foo-manifest.csv`.
        assert_eq!(
            resolve_manifest_file_name("foo", None).unwrap(),
            "foo-manifest.csv"
        );
        assert_eq!(
            resolve_manifest_file_name("foo", Some("foo-manifest.csv")).unwrap(),
            "foo-manifest.csv"
        );
        for non_canonical in [
            "bar-foo-manifest.csv",
            "bar_foo_manifest.csv",
            "eostage_manifest_foo.csv",
            "eostage-manifest-foo.csv",
            "foo_manifest.csv",
            "foo-manifest.CSV",
            "éabc",
            "é.csv",
        ] {
            let err = resolve_manifest_file_name("foo", Some(non_canonical)).unwrap_err();
            assert_eq!(
                err.code(),
                "V3_APPLICATION_INVALID_REQUEST",
                "expected '{non_canonical}' to be rejected for task 'foo'"
            );
        }

        // Bug A guard: if temp_path already exists before create_new(true), it must NOT be unlinked.
        let occupied_temp = output_root.join(".task-1-manifest.csv.tmp-existing");
        fs::write(&occupied_temp, "do-not-delete").unwrap();
        let target_path = output_root.join("task-1-manifest.csv");
        let err_a = write_atomic_csv_with_replacer(
            &occupied_temp,
            &target_path,
            b"new",
            replace_target_file,
        )
        .unwrap_err();
        assert_eq!(err_a.code(), "V3_APPLICATION_INVALID_REQUEST");
        assert!(
            occupied_temp.exists(),
            "pre-existing temp file not created by us must remain intact"
        );
        assert_eq!(fs::read_to_string(&occupied_temp).unwrap(), "do-not-delete");

        // Bug B guard: if replacement fails, existing manifest at target_path must remain intact.
        fs::write(&target_path, "prior-manifest-content").unwrap();
        let fresh_temp = output_root.join(".task-1-manifest.csv.tmp-fresh");
        let err_b = write_atomic_csv_with_replacer(
            &fresh_temp,
            &target_path,
            b"replacement-content",
            |_src, _dst| Err(io::Error::new(io::ErrorKind::PermissionDenied, "locked")),
        )
        .unwrap_err();
        assert_eq!(err_b.code(), "V3_APPLICATION_INVALID_REQUEST");
        assert!(
            !fresh_temp.exists(),
            "our newly created temp file must be cleaned up on replacement failure"
        );
        assert_eq!(
            fs::read_to_string(&target_path).unwrap(),
            "prior-manifest-content",
            "existing manifest must never be deleted when replacement fails"
        );
    }

    #[cfg(unix)]
    #[test]
    fn manifest_export_refuses_symlinked_directory_and_symlinked_target_file() {
        use std::os::unix::fs::symlink;

        let dir = TempDirGuard::new("symlink");
        let real_outside = dir.path().join("outside");
        fs::create_dir_all(&real_outside).unwrap();

        // Case 1: output_root itself is a symlink -> refused
        let symlinked_root = dir.path().join("linked-downloads");
        symlink(&real_outside, &symlinked_root).unwrap();
        let service_linked_dir = seed_service(dir.path(), "task-sym-dir", &symlinked_root);
        let err = service_linked_dir
            .export_download_task_manifest_csv(&ExportDownloadTaskManifestCsvRequest {
                task_id: "task-sym-dir".to_owned(),
                csv_content: "filename,scene_id\na,b\n".to_owned(),
                suggested_file_name: None,
            })
            .unwrap_err();
        assert_eq!(err.code(), "V3_APPLICATION_INVALID_REQUEST");
        assert_eq!(fs::read_dir(&real_outside).unwrap().count(), 0);

        // Case 2: target manifest file is an existing symlink -> refused without modifying target
        let real_output = dir.path().join("real-downloads");
        fs::create_dir_all(&real_output).unwrap();
        let protected_outside_file = real_outside.join("protected.txt");
        fs::write(&protected_outside_file, "untouched").unwrap();
        symlink(
            &protected_outside_file,
            real_output.join("task-sym-file-manifest.csv"),
        )
        .unwrap();

        let service_linked_file = seed_service(&real_output, "task-sym-file", &real_output);
        let err = service_linked_file
            .export_download_task_manifest_csv(&ExportDownloadTaskManifestCsvRequest {
                task_id: "task-sym-file".to_owned(),
                csv_content: "filename,scene_id\na,b\n".to_owned(),
                suggested_file_name: None,
            })
            .unwrap_err();
        assert_eq!(err.code(), "V3_APPLICATION_INVALID_REQUEST");
        assert_eq!(
            fs::read_to_string(&protected_outside_file).unwrap(),
            "untouched"
        );
    }

    #[test]
    fn manifest_export_writes_utf8_bom_csv_to_task_destination_root_atomically() {
        let dir = TempDirGuard::new("write");
        let output_root = dir.path().join("task-downloads");
        let service = seed_service(dir.path(), "task-export-1", &output_root);

        let csv_body = "filename,scene_id,status\nS1-A.zip,S1-A,completed\n";
        let res = service
            .export_download_task_manifest_csv(&ExportDownloadTaskManifestCsvRequest {
                task_id: "task-export-1".to_owned(),
                csv_content: csv_body.to_owned(),
                suggested_file_name: None,
            })
            .unwrap();

        assert!(res.ok);
        let expected_path = output_root.join("task-export-1-manifest.csv");
        assert_eq!(res.output_path, expected_path.to_string_lossy());
        assert_eq!(res.directory, output_root.to_string_lossy());

        let written = fs::read(&expected_path).unwrap();
        assert!(written.starts_with("\u{FEFF}".as_bytes()));
        assert_eq!(std::str::from_utf8(&written[3..]).unwrap(), csv_body);

        // Re-export overwrites cleanly with single BOM and leaves no stray temp files.
        let updated_body =
            "filename,scene_id,status\nS1-A.zip,S1-A,completed\nS1-B.zip,S1-B,failed\n";
        let res2 = service
            .export_download_task_manifest_csv(&ExportDownloadTaskManifestCsvRequest {
                task_id: "task-export-1".to_owned(),
                csv_content: format!("\u{FEFF}{updated_body}"),
                suggested_file_name: Some("task-export-1-manifest.csv".to_owned()),
            })
            .unwrap();
        assert_eq!(res2.output_path, expected_path.to_string_lossy());
        let written2 = fs::read(&expected_path).unwrap();
        assert!(written2.starts_with("\u{FEFF}".as_bytes()));
        assert_eq!(std::str::from_utf8(&written2[3..]).unwrap(), updated_body);

        let entries: Vec<_> = fs::read_dir(&output_root)
            .unwrap()
            .filter_map(Result::ok)
            .collect();
        assert_eq!(entries.len(), 1);
    }
}
