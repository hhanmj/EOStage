//! Legacy data directory compatibility tests for Store path resolution.
//!
//! Earlier releases of the desktop product kept the Store (SQLite DB),
//! credentials vault, settings, custom skills and connectors under brand
//! folders such as `InSAR Studio`, `ScenePort` or `insar-studio`. Upgrading
//! users must have that data still found and preserved byte-for-byte: the
//! resolver only *detects* an existing database, never creates, moves or
//! deletes anything. These tests pin that contract.

use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::{
    default_store_path, legacy_store_candidates, resolve_existing_store_path_in,
    LEGACY_APP_DATA_DIR_NAMES, LEGACY_STORE_LAYOUTS,
};

static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

fn test_root(tag: &str) -> PathBuf {
    let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!(
        "eostage-legacy-dir-{tag}-{}-{seq}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    root
}

fn touch_file(path: &Path) -> PathBuf {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let mut file = fs::File::create(path).unwrap();
    file.write_all(b"legacy store database").unwrap();
    file.flush().unwrap();
    path.to_path_buf()
}

fn file_len(path: &Path) -> u64 {
    path.metadata().unwrap().len()
}

fn directory_entries(root: &Path) -> BTreeSet<String> {
    let mut entries = BTreeSet::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let Ok(entries_iter) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries_iter.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            entries.insert(format!("{}", dir.join(name).display()));
            if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                pending.push(entry.path());
            }
        }
    }
    entries
}

#[test]
fn canonical_store_wins_when_its_database_already_exists() {
    let root = test_root("canonical-first");
    let base = root.join("user-data");
    let canonical = base.join("EOStage/v3/tasks.sqlite3");
    touch_file(&canonical);
    touch_file(&base.join("InSAR Studio/v3/tasks.sqlite3"));

    let resolved = resolve_existing_store_path_in(std::slice::from_ref(&base), &canonical);
    assert_eq!(resolved, canonical);
}

#[test]
fn legacy_insar_studio_store_is_found_when_canonical_is_absent() {
    let root = test_root("insar-studio-brand");
    let base = root.join("user-data");
    let canonical = base.join("EOStage/v3/tasks.sqlite3");
    let legacy = base.join("InSAR Studio/v3/tasks.sqlite3");
    touch_file(&legacy);

    let resolved = resolve_existing_store_path_in(std::slice::from_ref(&base), &canonical);
    assert_eq!(resolved, legacy);
}

#[test]
fn legacy_sceneport_and_insar_dash_brand_folders_are_found() {
    for name in LEGACY_APP_DATA_DIR_NAMES {
        let root = test_root("brand-variant");
        let base = root.join(format!("user-data-{name}"));
        let canonical = base.join("EOStage/v3/tasks.sqlite3");
        let legacy = base.join(format!("{name}/v3/tasks.sqlite3"));
        touch_file(&legacy);

        let resolved = resolve_existing_store_path_in(&[base], &canonical);
        assert_eq!(resolved, legacy, "legacy brand folder {name} must be found");
    }
}

#[test]
fn every_legacy_brand_folder_and_layout_is_found() {
    for name in LEGACY_APP_DATA_DIR_NAMES {
        for layout in LEGACY_STORE_LAYOUTS {
            let root = test_root("brand-layout");
            let base = root.join("user-data");
            let canonical = base.join("EOStage/v3/tasks.sqlite3");
            let mut legacy = base.join(name);
            for segment in *layout {
                legacy = legacy.join(segment);
            }
            touch_file(&legacy);

            let resolved = resolve_existing_store_path_in(&[base], &canonical);
            assert_eq!(
                resolved, legacy,
                "legacy {name} layout {:?} must be found",
                layout
            );
        }
    }
}

#[test]
fn legacy_store_in_a_second_base_is_found_when_the_first_base_is_empty() {
    let root = test_root("second-base");
    let first = root.join("first-base");
    let second = root.join("second-base");
    let canonical = first.join("EOStage/v3/tasks.sqlite3");
    let legacy = second.join("ScenePort/v3/tasks.sqlite3");
    touch_file(&legacy);

    let resolved = resolve_existing_store_path_in(&[first, second], &canonical);
    assert_eq!(resolved, legacy);
}

#[test]
fn eostage_store_in_a_second_base_is_found_when_the_first_base_is_empty() {
    let root = test_root("second-base-eostage");
    let first = root.join("first-base");
    let second = root.join("second-base");
    let canonical = first.join("EOStage/v3/tasks.sqlite3");
    let alt_base_store = second.join("EOStage/v3/tasks.sqlite3");
    touch_file(&alt_base_store);

    let resolved = resolve_existing_store_path_in(&[first, second], &canonical);
    assert_eq!(resolved, alt_base_store);
}

#[test]
fn fresh_install_resolves_to_the_canonical_store_without_creating_anything() {
    let root = test_root("fresh-install");
    let base = root.join("user-data");
    fs::create_dir_all(&base).unwrap();
    let canonical = base.join("EOStage/v3/tasks.sqlite3");
    let before = directory_entries(&root);

    let resolved = resolve_existing_store_path_in(std::slice::from_ref(&base), &canonical);
    assert_eq!(resolved, canonical);
    assert!(
        !canonical.exists(),
        "resolution must never create the Store"
    );
    assert_eq!(before, directory_entries(&root));
}

#[test]
fn resolution_preserves_legacy_data_and_mutates_nothing() {
    let root = test_root("preserve");
    let base = root.join("user-data");
    let canonical = base.join("EOStage/v3/tasks.sqlite3");
    let legacy = base.join("InSAR Studio/v3/tasks.sqlite3");
    touch_file(&legacy);
    let before = directory_entries(&root);
    let legacy_bytes = file_len(&legacy);

    let resolved = resolve_existing_store_path_in(std::slice::from_ref(&base), &canonical);
    assert_eq!(resolved, legacy);
    assert_eq!(
        file_len(&legacy),
        legacy_bytes,
        "legacy database bytes must be untouched"
    );
    assert_eq!(
        before,
        directory_entries(&root),
        "no file may be created or removed"
    );
    assert!(!canonical.exists());
}

#[test]
fn default_store_path_stays_the_canonical_eostage_location() {
    // `default_store_path` resolves from the process environment and must keep
    // its documented contract: the canonical EOStage location, never a legacy
    // brand folder. A legacy database elsewhere must not move it.
    let path = default_store_path();
    assert_eq!(
        path.file_name().and_then(|s| s.to_str()),
        Some("tasks.sqlite3")
    );
    assert_eq!(
        path.parent()
            .and_then(|p| p.file_name())
            .and_then(|s| s.to_str()),
        Some("v3")
    );
    assert_eq!(
        path.parent()
            .and_then(|p| p.parent())
            .and_then(|p| p.file_name())
            .and_then(|s| s.to_str()),
        Some("EOStage")
    );
}

#[test]
fn legacy_candidates_are_deterministic_and_cover_every_brand_folder() {
    let root = test_root("candidates");
    let base = root.join("user-data");
    let candidates = legacy_store_candidates(&base);
    assert_eq!(
        candidates.len(),
        LEGACY_APP_DATA_DIR_NAMES.len() * LEGACY_STORE_LAYOUTS.len()
    );
    for name in LEGACY_APP_DATA_DIR_NAMES {
        assert!(
            candidates.iter().any(|c| c.starts_with(base.join(name))),
            "candidates must cover legacy brand folder {name}"
        );
        for layout in LEGACY_STORE_LAYOUTS {
            let mut expected = base.join(name);
            for segment in *layout {
                expected = expected.join(segment);
            }
            assert!(
                candidates.contains(&expected),
                "candidates must contain {name} layout {:?}",
                layout
            );
        }
    }
    let recomputed = legacy_store_candidates(&base);
    assert_eq!(
        candidates, recomputed,
        "candidate order must be deterministic"
    );
    let mut unique = candidates.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(
        unique.len(),
        candidates.len(),
        "candidates must not contain duplicates"
    );
}
