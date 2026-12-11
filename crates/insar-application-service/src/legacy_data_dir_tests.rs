//! Legacy data directory compatibility tests for Store path resolution.
//!
//! Earlier releases of the desktop product kept the Store (SQLite DB),
//! credentials vault, settings, custom skills and connectors under brand
//! folders such as `InSAR Studio`, `ScenePort` or `insar-studio`. Upgrading
//! users must have that data still found and preserved byte-for-byte: the
//! resolver only *detects* an existing TaskStore database, never creates,
//! moves or deletes anything. These tests pin that contract, including the
//! base-directory isolation rules (an isolated `LOCALAPPDATA` or
//! `XDG_DATA_HOME` override must never fall through to the real user's
//! Store) and the newest-legacy-first brand order (`ScenePort` before
//! `InSAR Studio`).

use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::{
    default_store_path, is_valid_task_store_file, legacy_store_candidates,
    resolve_existing_store_path_in, LEGACY_APP_DATA_DIR_NAMES, LEGACY_STORE_LAYOUTS,
    MIN_VALID_STORE_BYTES, SQLITE_FORMAT_HEADER,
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

/// Write a fixture that looks like a real TaskStore database: the 16-byte
/// SQLite magic header plus padding up to at least `MIN_VALID_STORE_BYTES`.
fn touch_store(path: &Path) -> PathBuf {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let mut bytes = Vec::with_capacity(MIN_VALID_STORE_BYTES as usize);
    bytes.extend_from_slice(SQLITE_FORMAT_HEADER);
    while bytes.len() < MIN_VALID_STORE_BYTES as usize {
        bytes.push(b'x');
    }
    let mut file = fs::File::create(path).unwrap();
    file.write_all(&bytes).unwrap();
    file.flush().unwrap();
    path.to_path_buf()
}

fn touch_invalid_store(path: &Path, kind: u8) -> PathBuf {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let mut bytes = Vec::new();
    match kind {
        0 => {} // zero-byte file
        1 => {
            // valid header but below the minimum size
            bytes.extend_from_slice(SQLITE_FORMAT_HEADER);
        }
        _ => {
            // non-SQLite content of plausible size
            bytes.extend_from_slice(b"PYTHON");
            bytes.resize(MIN_VALID_STORE_BYTES as usize, b'~');
        }
    }
    let mut file = fs::File::create(path).unwrap();
    file.write_all(&bytes).unwrap();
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
    touch_store(&canonical);
    touch_store(&base.join("ScenePort/v3/tasks.sqlite3"));

    let resolved = resolve_existing_store_path_in(std::slice::from_ref(&base), &canonical);
    assert_eq!(resolved, canonical);
}

#[test]
fn legacy_store_is_found_when_canonical_is_absent() {
    let root = test_root("legacy-found");
    let base = root.join("user-data");
    let canonical = base.join("EOStage/v3/tasks.sqlite3");
    let legacy = base.join("ScenePort/v3/tasks.sqlite3");
    touch_store(&legacy);

    let resolved = resolve_existing_store_path_in(std::slice::from_ref(&base), &canonical);
    assert_eq!(resolved, legacy);
}

#[test]
fn every_legacy_brand_folder_is_found() {
    for name in LEGACY_APP_DATA_DIR_NAMES {
        let root = test_root("brand-variant");
        let base = root.join("user-data");
        let canonical = base.join("EOStage/v3/tasks.sqlite3");
        let legacy = base.join(format!("{name}/v3/tasks.sqlite3"));
        touch_store(&legacy);

        let resolved = resolve_existing_store_path_in(std::slice::from_ref(&base), &canonical);
        assert_eq!(resolved, legacy, "legacy brand folder {name} must be found");
    }
}

#[test]
fn scene_port_beats_insar_studio_so_latest_upgrade_data_wins() {
    let root = test_root("brand-order");
    let base = root.join("user-data");
    let canonical = base.join("EOStage/v3/tasks.sqlite3");
    let older = base.join("InSAR Studio/v3/tasks.sqlite3");
    let newer = base.join("ScenePort/v3/tasks.sqlite3");
    touch_store(&older);
    touch_store(&newer);

    let resolved = resolve_existing_store_path_in(std::slice::from_ref(&base), &canonical);
    assert_eq!(
        resolved, newer,
        "ScenePort data must win over stale InSAR Studio data"
    );
}

#[test]
fn eostage_store_in_a_second_base_is_found_when_the_first_base_is_empty() {
    let root = test_root("second-base");
    let first = root.join("first-base");
    let second = root.join("second-base");
    let canonical = first.join("EOStage/v3/tasks.sqlite3");
    let alt_base_store = second.join("EOStage/v3/tasks.sqlite3");
    touch_store(&alt_base_store);

    let resolved = resolve_existing_store_path_in(&[first, second], &canonical);
    assert_eq!(resolved, alt_base_store);
}

#[test]
fn legacy_store_in_a_second_base_is_found_when_the_first_base_is_empty() {
    let root = test_root("second-base-legacy");
    let first = root.join("first-base");
    let second = root.join("second-base");
    let canonical = first.join("EOStage/v3/tasks.sqlite3");
    let legacy = second.join("InSAR Studio/v3/tasks.sqlite3");
    touch_store(&legacy);

    let resolved = resolve_existing_store_path_in(&[first, second], &canonical);
    assert_eq!(resolved, legacy);
}

#[test]
fn zero_byte_and_non_sqlite_remnants_never_shadow_a_valid_store() {
    for kind in 0..3 {
        let root = test_root("invalid-remnant");
        let base = root.join(format!("user-data-{kind}"));
        let canonical = base.join("EOStage/v3/tasks.sqlite3");
        let remnant = base.join("ScenePort/v3/tasks.sqlite3");
        touch_invalid_store(&remnant, kind);
        let valid = base.join("InSAR Studio/v3/tasks.sqlite3");
        touch_store(&valid);

        let resolved = resolve_existing_store_path_in(std::slice::from_ref(&base), &canonical);
        assert_eq!(
            resolved, valid,
            "invalid remnant kind {kind} must be skipped"
        );
    }
}

#[test]
fn invalid_canonical_candidates_do_not_win() {
    let root = test_root("invalid-canonical");
    let base = root.join("user-data");
    let canonical = base.join("EOStage/v3/tasks.sqlite3");
    touch_invalid_store(&canonical, 2);
    let valid = base.join("InSAR Studio/v3/tasks.sqlite3");
    touch_store(&valid);

    let resolved = resolve_existing_store_path_in(std::slice::from_ref(&base), &canonical);
    assert_eq!(
        resolved, valid,
        "a non-SQLite canonical file must not shadow legacy data"
    );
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
    let legacy = base.join("ScenePort/v3/tasks.sqlite3");
    touch_store(&legacy);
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
}

#[test]
fn only_versioned_v3_task_store_layouts_are_probed() {
    // Unversioned root databases (Python-era v2 files) must never be probed:
    // a valid v3 store must win and a stale root file must be ignored.
    let root = test_root("layout-restriction");
    let base = root.join("user-data");
    let canonical = base.join("EOStage/v3/tasks.sqlite3");
    let valid = base.join("ScenePort/v3/tasks.sqlite3");
    touch_store(&valid);
    let stale_root = base.join("ScenePort/tasks.sqlite3");
    touch_invalid_store(&stale_root, 3);

    let resolved = resolve_existing_store_path_in(std::slice::from_ref(&base), &canonical);
    assert_eq!(resolved, valid);
    assert!(
        !LEGACY_STORE_LAYOUTS.iter().any(|layout| layout.len() == 1),
        "no unversioned layout may be probed"
    );
}

#[test]
fn task_store_validation_helpers() {
    let root = test_root("validation");
    let valid = root.join("valid.sqlite3");
    touch_store(&valid);
    assert!(is_valid_task_store_file(&valid));

    for kind in 0..3 {
        let invalid = root.join(format!("invalid-{kind}.sqlite3"));
        touch_invalid_store(&invalid, kind);
        assert!(
            !is_valid_task_store_file(&invalid),
            "invalid store kind {kind} must be rejected"
        );
    }
    assert!(!is_valid_task_store_file(&root.join("missing.sqlite3")));
}

#[test]
fn an_isolated_localappdata_override_never_falls_through_to_unrelated_appdata() {
    let local = std::env::temp_dir().join("isolated-local");
    let unrelated_roaming = std::env::temp_dir()
        .join("somewhere-else")
        .join("AppData")
        .join("Roaming");
    let bases = crate::windows_app_data_bases(Some(local.clone()), Some(unrelated_roaming));
    assert_eq!(
        bases,
        vec![local],
        "an isolated LOCALAPPDATA must be the only probed base"
    );
}

#[test]
fn appdata_is_probed_only_when_localappdata_is_unset_or_shares_its_parent() {
    let local = std::env::temp_dir()
        .join("user")
        .join("AppData")
        .join("Local");
    let roaming = std::env::temp_dir()
        .join("user")
        .join("AppData")
        .join("Roaming");
    assert_eq!(
        crate::windows_app_data_bases(Some(local.clone()), Some(roaming.clone())),
        vec![local.clone(), roaming.clone()],
        "same-parent AppData bases must both be probed"
    );

    let local_only = std::env::temp_dir().join("isolated").join("Local");
    assert_eq!(
        crate::windows_app_data_bases(Some(local_only.clone()), Some(roaming.clone())),
        vec![local_only]
    );

    assert_eq!(
        crate::windows_app_data_bases(None, Some(roaming.clone())),
        vec![roaming],
        "LOCALAPPDATA unset must fall back to APPDATA"
    );
    assert!(crate::windows_app_data_bases(None, None).is_empty());
}

#[cfg(target_os = "macos")]
#[test]
fn macos_ignores_an_explicit_xdg_data_home_override() {
    // macOS never reads XDG_DATA_HOME; the home fallback wins.
    let home = std::env::temp_dir().join("real-home");
    assert_eq!(
        crate::unix_app_data_bases(
            None,
            Some(std::env::temp_dir().join("isolated-xdg")),
            Some(home.clone())
        ),
        vec![home.join("Library").join("Application Support")]
    );
}

#[cfg(not(target_os = "macos"))]
#[test]
fn an_explicit_xdg_data_home_override_never_falls_through_to_home() {
    let xdg = std::env::temp_dir().join("isolated-xdg");
    let home = std::env::temp_dir().join("real-home");
    assert_eq!(
        crate::unix_app_data_bases(None, Some(xdg.clone()), Some(home)),
        vec![xdg],
        "an explicit XDG_DATA_HOME must be the only probed base"
    );
}

#[test]
fn unix_home_fallback_is_chosen_only_without_localappdata_and_xdg() {
    #[cfg(target_os = "macos")]
    {
        let home = std::env::temp_dir().join("real-home");
        assert_eq!(
            crate::unix_app_data_bases(None, None, Some(home.clone())),
            vec![home.join("Library").join("Application Support")]
        );
    }
    #[cfg(not(target_os = "macos"))]
    {
        let home = std::env::temp_dir().join("real-home");
        assert_eq!(
            crate::unix_app_data_bases(None, None, Some(home.clone())),
            vec![home.join(".local").join("share")]
        );
    }
    assert!(crate::unix_app_data_bases(None, None, None).is_empty());
}

#[test]
fn an_explicit_localappdata_override_is_a_single_base_on_unix() {
    // Unix/macOS LOCALAPPDATA parity: a non-empty LOCALAPPDATA is a
    // single-base override ahead of XDG_DATA_HOME and HOME, so an
    // isolated override never leaks into the real user Store.
    let local = std::env::temp_dir().join("isolated-local");
    let xdg = std::env::temp_dir().join("isolated-xdg");
    let home = std::env::temp_dir().join("real-home");
    assert_eq!(
        crate::unix_app_data_bases(Some(local.clone()), Some(xdg), Some(home)),
        vec![local],
        "LOCALAPPDATA must be the only probed base on Unix/macOS"
    );
}
