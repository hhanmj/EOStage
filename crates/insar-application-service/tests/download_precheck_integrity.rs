//! Download precheck integrity (Item 51): the precheck must resolve
//! authoritative file names across all frozen-batch pages and must verify
//! real binary structure — never `meta.len() > 0` — so a 1-byte or
//! truncated file is never silently skipped.

use std::fs;
use std::path::{Path, PathBuf};

use insar_application_service::{
    ApplicationService, ApplicationServiceConfig, ExistingDownloadCheckItem,
    ExistingDownloadPrecheckRequest, ExistingDownloadProblemCode,
};
use insar_core::{FrozenSearchBatch, SearchWorkbenchState, StoreSearchBatchRequest};
use insar_store::TaskStore;

struct NoopPreflight;
impl insar_application_service::TaskAdmissionPreflight for NoopPreflight {
    fn check(
        &self,
        _batch: &insar_core::FrozenSearchBatch,
        _selected_items: &[insar_core::SnapshotItem],
        _item_ids: &[String],
    ) -> Result<(), insar_core::TypedError> {
        Ok(())
    }
}

struct TempWorkspace(PathBuf);

impl TempWorkspace {
    fn new(label: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("insar-precheck-{label}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn db_path(&self) -> PathBuf {
        self.0.join("store.sqlite3")
    }
}

impl Drop for TempWorkspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn service_for(ws: &TempWorkspace) -> ApplicationService {
    ApplicationService::new(ApplicationServiceConfig::business_store(ws.db_path()))
}

fn freeze_batch(ws: &TempWorkspace, batch_id: &str, candidates: Vec<serde_json::Value>) {
    let batch: FrozenSearchBatch = serde_json::from_value(serde_json::json!({
        "schema_version": 1,
        "batch_id": batch_id,
        "provider_id": "asf.catalog",
        "created_at": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        "aoi_name": "Precheck AOI",
        "aoi_geojson":serde_json::json!({"type": "Polygon", "coordinates": [[[0,0],[1,0],[1,1],[0,1],[0,0]]]}),
        "query": {"custom_only": true},
        "search_stats": null,
        "candidates": candidates
    }))
    .unwrap();
    TaskStore::open(ws.db_path())
        .unwrap()
        .save_search_batch(&StoreSearchBatchRequest {
            workbench: SearchWorkbenchState {
                batch_id: batch_id.to_owned(),
                checked_item_ids: vec![],
                page_index: 0,
                page_size: 24,
                revision: 0,
            },
            batch,
            activate_workbench: false,
        })
        .unwrap();
}

/// The Owner scenario: 116 scenes across multiple search pages, all 116
/// `.zip` files landed in the same folder. The frozen batch is the
/// authoritative cross-page source — the request carries only ids, so the
/// precheck can never miss a file because a page was not loaded.
#[test]
fn a_frozen_batch_precheck_reports_every_landed_scene_across_pages() {
    let ws = TempWorkspace::new("batch-116");
    let target = ws.0.join("downloads");
    fs::create_dir_all(&target).unwrap();

    let count = 116;
    let mut candidates = Vec::new();
    let mut landed = Vec::new();
    for index in 0..count {
        let scene_id = format!("scene-{index:03}");
        let file_name = format!("{scene_id}.zip");
        let payload = minimal_zip(b"scene-bytes");
        let size = payload.len() as u64;
        landed.push((scene_id.clone(), file_name.clone(), payload));
        candidates.push(serde_json::json!({
            "item_id": scene_id,
            "provider_id": "asf.catalog",
            "display_name": file_name.clone(),
            "acquisition_datetime": null,
            "footprint_geojson": null,
            "metadata": {"file_name": file_name.clone()},
            "payload": {
                "download_url": format!("https://example.invalid/{scene_id}"),
                "file_name": file_name,
                "file_size_remote": size,
            }
        }));
    }
    let selected_ids: Vec<String> = landed.iter().map(|(id, _, _)| id.clone()).collect();
    freeze_batch(&ws, "batch-116", candidates);
    let service = service_for(&ws);
    // Day one: only the first six scenes have landed; the precheck must
    // report exactly those six.
    for (_, file_name, payload) in landed.iter().take(6) {
        fs::write(target.join(file_name), payload).unwrap();
    }
    let early = service
        .check_existing_downloaded_scenes_precheck(ExistingDownloadPrecheckRequest {
            scenes: Vec::new(),
            target_dir: Some(target.to_string_lossy().into_owned()),
            search_batch_id: Some("batch-116".to_owned()),
            selected_ids: landed.iter().take(6).map(|(id, _, _)| id.clone()).collect(),
            all_matching: false,
            group_by_track_subdir: false,
            predicate: None,
        })
        .unwrap();
    assert_eq!(
        early.existing_count, 6,
        "day one must report only the six landed scenes"
    );

    // Day two: the remaining 110 scenes land in the same folder; without
    // re-searching, the precheck must now report all 116.
    for (_, file_name, payload) in landed.iter().skip(6) {
        fs::write(target.join(file_name), payload).unwrap();
    }
    let result = service
        .check_existing_downloaded_scenes_precheck(ExistingDownloadPrecheckRequest {
            scenes: Vec::new(),
            target_dir: Some(target.to_string_lossy().into_owned()),
            search_batch_id: Some("batch-116".to_owned()),
            selected_ids,
            all_matching: false,
            group_by_track_subdir: false,
            predicate: None,
        })
        .unwrap();
    assert_eq!(
        result.existing_count, count,
        "all 116 landed scenes must be reported, not only the loaded page"
    );
    assert_eq!(result.complete_existing.len(), count);
    assert!(result.corrupted_or_incomplete.is_empty());
    for state in &result.complete_existing {
        assert_eq!(
            state.expected_bytes,
            Some(minimal_zip(b"scene-bytes").len() as u64)
        );
    }
    // `all_matching` resolves the whole frozen array without any ids.
    let all = service
        .check_existing_downloaded_scenes_precheck(ExistingDownloadPrecheckRequest {
            scenes: Vec::new(),
            target_dir: Some(target.to_string_lossy().into_owned()),
            search_batch_id: Some("batch-116".to_owned()),
            selected_ids: Vec::new(),
            all_matching: true,
            group_by_track_subdir: false,
            predicate: None,
        })
        .unwrap();
    assert_eq!(all.existing_count, count);
}

/// The original bug's frontend half: bare `scene_id` without extension.
/// The canonical `<scene_id>.zip` fallback still finds every landed file,
/// without any false cross-asset collision.
#[test]
fn bare_scene_ids_still_match_their_canonical_archive_names() {
    let ws = TempWorkspace::new("bare-ids");
    let service = service_for(&ws);
    let target = ws.0.join("downloads");
    fs::create_dir_all(&target).unwrap();

    let count = 8;
    for index in 0..count {
        let scene_id = format!("scene-{index:03}");
        fs::write(target.join(format!("{scene_id}.zip")), minimal_zip(b"x")).unwrap();
    }
    let scenes: Vec<ExistingDownloadCheckItem> = (0..count)
        .map(|index| ExistingDownloadCheckItem {
            scene_id: format!("scene-{index:03}"),
            // The unloaded page sent the bare id as the file name.
            file_name: format!("scene-{index:03}"),
            target_relpath: None,
            expected_bytes: None,
        })
        .collect();
    let result = service
        .check_existing_downloaded_scenes_precheck(ExistingDownloadPrecheckRequest {
            scenes,
            target_dir: Some(target.to_string_lossy().into_owned()),
            search_batch_id: None,
            selected_ids: Vec::new(),
            all_matching: false,
            group_by_track_subdir: false,
            predicate: None,
        })
        .unwrap();
    assert_eq!(result.existing_count, count);
    assert!(result.corrupted_or_incomplete.is_empty());
}

/// A cross-asset collision guard: another scene's canonical name must not
/// satisfy a different scene's check.
#[test]
fn canonical_fallback_never_crosses_assets() {
    let ws = TempWorkspace::new("cross-asset");
    let service = service_for(&ws);
    let target = ws.0.join("downloads");
    fs::create_dir_all(&target).unwrap();
    fs::write(target.join("scene-000.zip"), minimal_zip(b"x")).unwrap();

    let result = service
        .check_existing_downloaded_scenes_precheck(ExistingDownloadPrecheckRequest {
            scenes: vec![ExistingDownloadCheckItem {
                scene_id: "scene-999".to_owned(),
                file_name: "scene-999".to_owned(),
                target_relpath: None,
                expected_bytes: None,
            }],
            target_dir: Some(target.to_string_lossy().into_owned()),
            search_batch_id: None,
            selected_ids: Vec::new(),
            all_matching: false,
            group_by_track_subdir: false,
            predicate: None,
        })
        .unwrap();
    assert_eq!(result.existing_count, 0);
    assert!(result.complete_existing.is_empty());
}

/// Every corrupted shape must land in `corrupted_or_incomplete`, never in
/// `complete_existing`.
#[test]
fn corrupted_files_are_never_reported_as_complete() {
    let ws = TempWorkspace::new("corrupt");
    let service = service_for(&ws);
    let target = ws.0.join("downloads");
    fs::create_dir_all(&target).unwrap();

    let complete_zip = minimal_zip(b"scene-bytes");
    // 1-byte fake zip.
    fs::write(target.join("one-byte.zip"), &complete_zip[..1]).unwrap();
    // Valid PK local header, truncated body, no end record.
    fs::write(target.join("truncated.zip"), &complete_zip[..12]).unwrap();
    // Truncated TIFF header.
    fs::write(target.join("broken.tif"), b"II*\0").unwrap();
    // HDF5 signature followed by garbage.
    let mut garbage = minimal_hdf5(64);
    garbage[8] = 9;
    fs::write(target.join("broken.h5"), &garbage).unwrap();
    // Orbit XML without its closing root tag.
    let eof = minimal_eof();
    fs::write(target.join("truncated.eof"), &eof[..eof.len() - 20]).unwrap();
    // Zero-byte file.
    fs::write(target.join("zero.zip"), b"").unwrap();
    // `.part` residual only: never finalized, never complete.
    fs::write(target.join("partial.zip.part"), b"still downloading").unwrap();

    let scenes = [
        ("scene-one-byte", "one-byte.zip"),
        ("scene-truncated", "truncated.zip"),
        ("scene-broken-tif", "broken.tif"),
        ("scene-broken-h5", "broken.h5"),
        ("scene-truncated-eof", "truncated.eof"),
        ("scene-zero", "zero.zip"),
        ("scene-partial", "partial.zip"),
    ];
    let items: Vec<ExistingDownloadCheckItem> = scenes
        .iter()
        .map(|(scene_id, file_name)| ExistingDownloadCheckItem {
            scene_id: (*scene_id).to_owned(),
            file_name: (*file_name).to_owned(),
            target_relpath: None,
            expected_bytes: None,
        })
        .collect();
    let result = service
        .check_existing_downloaded_scenes_precheck(ExistingDownloadPrecheckRequest {
            scenes: items,
            target_dir: Some(target.to_string_lossy().into_owned()),
            search_batch_id: None,
            selected_ids: Vec::new(),
            all_matching: false,
            group_by_track_subdir: false,
            predicate: None,
        })
        .unwrap();

    assert_eq!(
        result.existing_count, 0,
        "no corrupted file may be complete"
    );
    assert!(result.complete_existing.is_empty());
    assert_eq!(result.corrupted_or_incomplete.len(), 7);
    let by_scene = |scene_id: &str| {
        result
            .corrupted_or_incomplete
            .iter()
            .find(|problem| problem.scene_id == scene_id)
            .unwrap_or_else(|| panic!("missing problem for {scene_id}"))
    };
    assert_eq!(
        by_scene("scene-one-byte").reason_code,
        ExistingDownloadProblemCode::TruncatedZip
    );
    assert_eq!(
        by_scene("scene-truncated").reason_code,
        ExistingDownloadProblemCode::TruncatedZip
    );
    assert_eq!(
        by_scene("scene-broken-tif").reason_code,
        ExistingDownloadProblemCode::InvalidGeotiff
    );
    assert_eq!(
        by_scene("scene-broken-h5").reason_code,
        ExistingDownloadProblemCode::InvalidHdf5
    );
    assert_eq!(
        by_scene("scene-truncated-eof").reason_code,
        ExistingDownloadProblemCode::InvalidEof
    );
    assert_eq!(
        by_scene("scene-zero").reason_code,
        ExistingDownloadProblemCode::ZeroByte
    );
    assert_eq!(
        by_scene("scene-partial").reason_code,
        ExistingDownloadProblemCode::IncompletePart
    );
    assert_eq!(
        by_scene("scene-partial").path,
        target.join("partial.zip.part").to_string_lossy()
    );
}

/// Real intact ZIP / TIFF / orbit / HDF5 files are complete, and a frozen
/// expected size that no longer matches is a size mismatch — not a skip.
#[test]
fn intact_files_are_complete_and_a_wrong_size_is_not() {
    let ws = TempWorkspace::new("intact");
    let service = service_for(&ws);
    let target = ws.0.join("downloads");
    fs::create_dir_all(&target).unwrap();

    let zip = minimal_zip(b"scene-bytes");
    fs::write(target.join("good.zip"), &zip).unwrap();
    fs::write(target.join("good.tif"), minimal_tiff(b"raster-strip")).unwrap();
    fs::write(target.join("good.eof"), minimal_eof()).unwrap();
    fs::write(target.join("good.h5"), minimal_hdf5(64)).unwrap();
    fs::write(target.join("wrong-size.zip"), &zip).unwrap();

    let items = vec![
        ExistingDownloadCheckItem {
            scene_id: "scene-zip".to_owned(),
            file_name: "good.zip".to_owned(),
            target_relpath: None,
            expected_bytes: Some(zip.len() as u64),
        },
        ExistingDownloadCheckItem {
            scene_id: "scene-tif".to_owned(),
            file_name: "good.tif".to_owned(),
            target_relpath: None,
            expected_bytes: None,
        },
        ExistingDownloadCheckItem {
            scene_id: "scene-eof".to_owned(),
            file_name: "good.eof".to_owned(),
            target_relpath: None,
            expected_bytes: None,
        },
        ExistingDownloadCheckItem {
            scene_id: "scene-h5".to_owned(),
            file_name: "good.h5".to_owned(),
            target_relpath: None,
            expected_bytes: None,
        },
        ExistingDownloadCheckItem {
            scene_id: "scene-wrong".to_owned(),
            file_name: "wrong-size.zip".to_owned(),
            target_relpath: None,
            expected_bytes: Some(zip.len() as u64 + 10),
        },
    ];
    let result = service
        .check_existing_downloaded_scenes_precheck(ExistingDownloadPrecheckRequest {
            scenes: items,
            target_dir: Some(target.to_string_lossy().into_owned()),
            search_batch_id: None,
            selected_ids: Vec::new(),
            all_matching: false,
            group_by_track_subdir: false,
            predicate: None,
        })
        .unwrap();

    assert_eq!(result.existing_count, 4);
    assert_eq!(result.complete_existing.len(), 4);
    assert_eq!(result.corrupted_or_incomplete.len(), 1);
    assert_eq!(
        result.corrupted_or_incomplete[0].reason_code,
        ExistingDownloadProblemCode::SizeMismatch
    );
    assert_eq!(result.corrupted_or_incomplete[0].scene_id, "scene-wrong");
}

/// The precheck is read-only: a non-existent output directory stays
/// non-existent, and nothing is created anywhere.
#[test]
fn precheck_on_a_missing_output_dir_creates_nothing() {
    let ws = TempWorkspace::new("zero-side-effects");
    let service = service_for(&ws);
    let missing = ws.0.join("never-created");

    // Warm-up call so the service's own startup (which creates its Store
    // files) is part of the baseline; the precheck itself must add nothing.
    let warm = service
        .check_existing_downloaded_scenes_precheck(ExistingDownloadPrecheckRequest {
            scenes: vec![ExistingDownloadCheckItem {
                scene_id: "scene-missing".to_owned(),
                file_name: "MISSING.zip".to_owned(),
                target_relpath: None,
                expected_bytes: Some(1024),
            }],
            target_dir: Some(missing.to_string_lossy().into_owned()),
            search_batch_id: None,
            selected_ids: Vec::new(),
            all_matching: false,
            group_by_track_subdir: false,
            predicate: None,
        })
        .unwrap();
    assert_eq!(warm.existing_count, 0);
    let snapshot = walk(&ws.0);

    let result = service
        .check_existing_downloaded_scenes_precheck(ExistingDownloadPrecheckRequest {
            scenes: vec![ExistingDownloadCheckItem {
                scene_id: "scene-missing".to_owned(),
                file_name: "MISSING.zip".to_owned(),
                target_relpath: None,
                expected_bytes: Some(1024),
            }],
            target_dir: Some(missing.to_string_lossy().into_owned()),
            search_batch_id: None,
            selected_ids: Vec::new(),
            all_matching: false,
            group_by_track_subdir: false,
            predicate: None,
        })
        .unwrap();
    assert_eq!(result.existing_count, 0);
    assert!(result.corrupted_or_incomplete.is_empty());
    assert!(
        !missing.exists(),
        "the precheck must never create the output dir"
    );
    assert_eq!(
        walk(&ws.0),
        snapshot,
        "the precheck must never write anything"
    );
}

/// A Sentinel-1 SAFE ZIP: the manifest under <product>.SAFE/manifest.safe
/// plus one payload entry (what probe_zip requires for S1-named zips).
fn safe_zip(product: &str, data: &[u8]) -> Vec<u8> {
    let manifest = format!("{product}.SAFE/manifest.safe");
    let names = vec![
        (manifest.as_str(), b"<xfdu/>".as_slice()),
        ("payload.bin", data),
    ];
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, payload) in &names {
        let offset = out.len() as u32;
        out.extend_from_slice(&0x0403_4b50_u32.to_le_bytes());
        out.extend_from_slice(&[20, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        out.extend_from_slice(&0_u32.to_le_bytes());
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(payload);
        central.extend_from_slice(&0x0201_4b50_u32.to_le_bytes());
        central.extend_from_slice(&[20, 0, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        central.extend_from_slice(&0_u32.to_le_bytes());
        central.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        central.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        central.extend_from_slice(&(name.len() as u16).to_le_bytes());
        central.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
    }
    let directory_offset = out.len() as u64;
    let directory_size = central.len() as u64;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50_u32.to_le_bytes());
    out.extend_from_slice(&[0, 0, 0, 0]);
    out.extend_from_slice(&(names.len() as u16).to_le_bytes());
    out.extend_from_slice(&(names.len() as u16).to_le_bytes());
    out.extend_from_slice(&(directory_size as u32).to_le_bytes());
    out.extend_from_slice(&(directory_offset as u32).to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out
}

/// A stored (uncompressed) ZIP with one entry.
fn minimal_zip(data: &[u8]) -> Vec<u8> {
    let name = b"payload.bin";
    let mut out = Vec::new();
    let offset = 0_u32;
    out.extend_from_slice(&0x0403_4b50_u32.to_le_bytes());
    out.extend_from_slice(&[20, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    out.extend_from_slice(&0_u32.to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&(name.len() as u16).to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(name);
    out.extend_from_slice(data);
    let mut central = Vec::new();
    central.extend_from_slice(&0x0201_4b50_u32.to_le_bytes());
    central.extend_from_slice(&[20, 0, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    central.extend_from_slice(&0_u32.to_le_bytes());
    central.extend_from_slice(&(data.len() as u32).to_le_bytes());
    central.extend_from_slice(&(data.len() as u32).to_le_bytes());
    central.extend_from_slice(&(name.len() as u16).to_le_bytes());
    central.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    central.extend_from_slice(&offset.to_le_bytes());
    central.extend_from_slice(name);
    let directory_offset = out.len() as u64;
    let directory_size = central.len() as u64;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50_u32.to_le_bytes());
    out.extend_from_slice(&[0, 0, 0, 0]);
    out.extend_from_slice(&(1_u16).to_le_bytes());
    out.extend_from_slice(&(1_u16).to_le_bytes());
    out.extend_from_slice(&(directory_size as u32).to_le_bytes());
    out.extend_from_slice(&(directory_offset as u32).to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out
}

/// A little-endian TIFF with one strip at the end of the file.
fn minimal_tiff(strip: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"II");
    out.extend_from_slice(&42_u16.to_le_bytes());
    out.extend_from_slice(&8_u32.to_le_bytes());
    let entries: [(u16, u16, u32, u32); 4] = [
        (256, 3, 1, 4),
        (257, 3, 1, 4),
        (273, 4, 1, 8 + 2 + 4 * 12 + 4),
        (279, 4, 1, strip.len() as u32),
    ];
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    for (tag, kind, count, value) in entries {
        out.extend_from_slice(&tag.to_le_bytes());
        out.extend_from_slice(&kind.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&value.to_le_bytes());
    }
    out.extend_from_slice(&0_u32.to_le_bytes());
    out.extend_from_slice(strip);
    out
}

/// An HDF5 file whose superblock satisfies the structural probe.
fn minimal_hdf5(len: usize) -> Vec<u8> {
    let mut out = vec![0x89, b'H', b'D', b'F', b'\r', b'\n', 0x1a, b'\n'];
    out.resize(48, 0);
    out[8] = 0;
    out[12] = 8;
    out[13] = 8;
    out[14] = 8;
    out[24..32].copy_from_slice(&0_u64.to_le_bytes());
    out[40..48].copy_from_slice(&(len as u64).to_le_bytes());
    out.resize(len.max(48), 0);
    out
}

/// A complete precise-orbit XML file.
fn minimal_eof() -> Vec<u8> {
    b"<?xml version=\"1.0\"?>\n<Earth_Explorer_File>\n<Earth_Explorer_Header><Fixed_Header><File_Type>AUX_POORB</File_Type><Validity_Period><Validity_Start>UTC=2026-01-01T22:59:42</Validity_Start><Validity_Stop>UTC=2026-01-03T00:59:42</Validity_Stop></Validity_Period></Fixed_Header></Earth_Explorer_Header>\n<Data_Block/>\n</Earth_Explorer_File>\n".to_vec()
}

fn walk(root: &Path) -> Vec<(String, u64)> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                out.push((
                    path.strip_prefix(root)
                        .unwrap()
                        .to_string_lossy()
                        .into_owned(),
                    fs::metadata(&path).map(|m| m.len()).unwrap_or(0),
                ));
            }
        }
    }
    out.sort();
    out
}

// ---------------------------------------------------------------- Round-2 fixes

/// Blocker-2: an explicit, brand-new EMPTY target_dir must never match files
/// from sibling folders (there is no configured default root here, and the
/// historical completed destinations are skipped entirely).
#[test]
fn an_explicit_empty_target_dir_never_matches_other_folders() {
    let ws = TempWorkspace::new("explicit-target");
    let service = service_for(&ws);
    let target = ws.0.join("fresh-empty");
    let sibling = ws.0.join("sibling");
    fs::create_dir_all(&sibling).unwrap();
    fs::write(
        sibling.join("SCENE_A.zip"),
        minimal_zip(b"other-folder-bytes"),
    )
    .unwrap();

    let result = service
        .check_existing_downloaded_scenes_precheck(ExistingDownloadPrecheckRequest {
            scenes: vec![ExistingDownloadCheckItem {
                scene_id: "scene-a".to_owned(),
                file_name: "SCENE_A.zip".to_owned(),
                target_relpath: None,
                expected_bytes: None,
            }],
            target_dir: Some(target.to_string_lossy().into_owned()),
            search_batch_id: None,
            selected_ids: Vec::new(),
            all_matching: false,
            group_by_track_subdir: false,
            predicate: None,
        })
        .unwrap();
    assert_eq!(
        result.existing_count, 0,
        "a fresh empty target dir must skip"
    );
    assert!(result.complete_existing.is_empty());
    assert!(
        !target.exists(),
        "the precheck must never create the target dir"
    );
}

/// Blocker-3: ALOS-2 / NISAR / CDSE SAFE / Burst / Landsat freeze their
/// authoritative file name (and size) in asset_access / assets, not in a
/// payload file_name — the precheck must resolve it from there.
#[test]
fn batch_candidate_names_come_from_asset_access_and_assets() {
    let ws = TempWorkspace::new("asset-names");
    let target = ws.0.join("downloads");
    fs::create_dir_all(&target).unwrap();

    let alos = minimal_zip(b"alos");
    let nisar = minimal_hdf5(64);
    fs::write(target.join("ALOS2_001_001_D.zip"), &alos).unwrap();
    fs::write(target.join("NISAR_L1_SLC_BH_001.h5"), &nisar).unwrap();

    let asset_access = |file_name: &str, size: u64| {
        serde_json::json!({
            "reference": {
                "provider_id": "asf.catalog",
                "collection_id": "c",
                "provider_product_id": "p",
                "provider_product_key": "k",
                "asset_key": "a",
                "stable_asset_key": "s"
            },
            "descriptor": {
                "resolver_id": "asf",
                "scheme": "public_https",
                "resolver_parameters": {}
            },
            "role": "primary",
            "file_name": file_name,
            "expected_size_bytes": size
        })
    };
    let candidates = vec![
        serde_json::json!({
            "item_id": "alos-scene",
            "provider_id": "asf.catalog",
            "display_name": "ALOS2_001_001_D",
            "metadata": {},
            "payload": {},
            "asset_access": asset_access("ALOS2_001_001_D.zip", alos.len() as u64),
        }),
        serde_json::json!({
            "item_id": "nisar-scene",
            "provider_id": "asf.catalog",
            "display_name": "NISAR_L1_SLC_BH_001",
            "metadata": {},
            "payload": {},
            "asset_access": asset_access("NISAR_L1_SLC_BH_001.h5", nisar.len() as u64),
        }),
        // Burst: per-asset names inside metadata["assets"], advisory
        // burst size that must NOT become expected_bytes.
        serde_json::json!({
            "item_id": "burst-scene",
            "provider_id": "asf.catalog",
            "display_name": "S1A_Burst",
            "metadata": {
                "dataset": "SLC-BURST",
                "assets": [
                    {"file_name": "BURST_GRD.tif", "size_bytes": 999_999_999}
                ]
            },
            "payload": {"file_size_remote": 16},
        }),
    ];
    freeze_batch(&ws, "asset-batch", candidates);
    let service = service_for(&ws);

    let result = service
        .check_existing_downloaded_scenes_precheck(ExistingDownloadPrecheckRequest {
            scenes: Vec::new(),
            target_dir: Some(target.to_string_lossy().into_owned()),
            search_batch_id: Some("asset-batch".to_owned()),
            selected_ids: vec![
                "alos-scene".to_owned(),
                "nisar-scene".to_owned(),
                "burst-scene".to_owned(),
            ],
            all_matching: false,
            group_by_track_subdir: false,
            predicate: None,
        })
        .unwrap();
    assert_eq!(result.existing_count, 2, "asset_access names must resolve");
    let alos_state = result
        .complete_existing
        .iter()
        .find(|state| state.scene_id == "alos-scene")
        .expect("the ALOS-2 scene must be complete");
    assert_eq!(alos_state.file_name, "ALOS2_001_001_D.zip");
    assert_eq!(alos_state.expected_bytes, Some(alos.len() as u64));
    // The burst item has no landed file; its advisory size never matched.
    assert!(result
        .corrupted_or_incomplete
        .iter()
        .all(|problem| problem.scene_id != "burst-scene"));
}

/// Blocker-3: a synthetic / non-persisted batch id (`geodata-direct-*`)
/// must fall back to the caller's scenes instead of aborting the precheck.
#[test]
fn a_synthetic_batch_id_falls_back_to_scenes() {
    let ws = TempWorkspace::new("synthetic-batch");
    let service = service_for(&ws);
    let target = ws.0.join("downloads");
    fs::create_dir_all(&target).unwrap();
    fs::write(target.join("POEORB_AUX_EOF.xml"), minimal_eof()).unwrap();

    let result = service
        .check_existing_downloaded_scenes_precheck(ExistingDownloadPrecheckRequest {
            scenes: vec![ExistingDownloadCheckItem {
                scene_id: "orbit-scene".to_owned(),
                file_name: "POEORB_AUX_EOF.xml".to_owned(),
                target_relpath: None,
                expected_bytes: None,
            }],
            target_dir: Some(target.to_string_lossy().into_owned()),
            search_batch_id: Some("geodata-direct-orbit".to_owned()),
            selected_ids: vec!["orbit-scene".to_owned()],
            all_matching: false,
            group_by_track_subdir: false,
            predicate: None,
        })
        .unwrap();
    assert_eq!(result.existing_count, 1, "synthetic batch must fall back");
    assert_eq!(result.complete_existing[0].scene_id, "orbit-scene");

    // A genuinely unknown batch with no scenes still fails closed.
    let err = service
        .check_existing_downloaded_scenes_precheck(ExistingDownloadPrecheckRequest {
            scenes: Vec::new(),
            target_dir: Some(target.to_string_lossy().into_owned()),
            search_batch_id: Some("geodata-direct-unknown".to_owned()),
            selected_ids: Vec::new(),
            all_matching: false,
            group_by_track_subdir: false,
            predicate: None,
        })
        .expect_err("unknown batch without scenes must fail closed");
    assert!(err.code().contains("INVALID"));
}

/// Blocker-1: growing the exclusion set after the preview (the skip
/// policy) must not read as a changed selection, and exclusions are no
/// longer capped at 250 — 260 intact scenes can all be skipped.
#[test]
fn all_matching_skip_exclusions_never_change_the_digest() {
    let ws = TempWorkspace::new("all-match-skip");
    let count = 260;
    let mut candidates = Vec::new();
    for index in 0..count {
        let scene_id = format!("scene-{index:03}");
        candidates.push(serde_json::json!({
            "item_id": scene_id,
            "provider_id": "asf.catalog",
            "display_name": format!("{scene_id}.zip"),
            "metadata": {},
            "payload": {
                "download_url": format!("https://example.invalid/{scene_id}"),
                "file_name": format!("{scene_id}.zip"),
            }
        }));
    }
    freeze_batch(&ws, "batch-260", candidates);
    let service = service_for(&ws);
    let preview = service
        .preview_all_match_task(insar_application_service::BatchAllMatchPreviewRequest {
            batch_id: "batch-260".to_owned(),
            revision: 0,
            predicate_version: insar_application_service::ALL_MATCH_PREDICATE_VERSION_V1,
            predicate: Default::default(),
            exclusions: Vec::new(),
        })
        .unwrap();
    assert_eq!(preview.matched_count, count);

    // All 260 intact scenes are excluded at create time: no digest
    // mismatch, no 250 cap, and a clean no-op outcome instead of an error.
    let excluded: Vec<String> = (0..count)
        .map(|index| format!("scene-{index:03}"))
        .collect();
    let outcome = service
        .create_all_match_task(insar_application_service::BatchAllMatchCreateTaskRequest {
            batch_id: "batch-260".to_owned(),
            revision: 0,
            predicate_version: insar_application_service::ALL_MATCH_PREDICATE_VERSION_V1,
            predicate: Default::default(),
            exclusions: excluded,
            expected_membership_digest: preview.membership_digest.clone(),
            options: insar_application_service::UnifiedCreateTaskOptions {
                output_root: ws.0.join("downloads"),
                layout: insar_core::DownloadLayout::Direct,
                concurrency: 1,
                include_precise_orbit: None,
                reacquire_requested: false,
                reconstruct_safe: false,
                enforce_esd_min_bursts: false,
                group_by_track_subdir: false,
                extra_s1_esd_bursts: Vec::new(),
            },
        })
        .unwrap();
    assert_eq!(outcome.created_count, 0, "nothing to download");
    assert_eq!(outcome.pending_count, 0);
    // Every matched scene was excluded by the skip policy.
    assert_eq!(outcome.matched_count, 0);
    assert!(!outcome.task.created, "no task is created for a no-op");
    assert!(outcome.task.warning.is_some());
}

/// Major-1: `reacquire_requested` marks the created task's items
/// `ReacquireRequested`, so the scheduler re-downloads intact files.
#[test]
fn reacquire_requested_marks_items_for_redownload() {
    let ws = TempWorkspace::new("reacquire");
    let batch: insar_core::FrozenSearchBatch = serde_json::from_value(serde_json::json!({
        "schema_version": 1,
        "batch_id": "reacquire-batch",
        "provider_id": "asf.catalog",
        "created_at": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        "aoi_name": "AOI",
        "aoi_geojson": serde_json::json!({"type":"Polygon","coordinates":[[[0,0],[1,0],[1,1],[0,1],[0,0]]]}),
        "query": {"custom_only": true},
        "search_stats": null,
        "candidates": [{
            "item_id": "scene-a",
            "provider_id": "asf.catalog",
            "display_name": "SCENE_A.zip",
            "metadata": {},
            "payload": {"download_url": "https://example.invalid/a"}
        }]
    }))
    .unwrap();
    insar_store::TaskStore::open(ws.db_path())
        .unwrap()
        .save_search_batch(&insar_core::StoreSearchBatchRequest {
            workbench: insar_core::SearchWorkbenchState {
                batch_id: "reacquire-batch".to_owned(),
                checked_item_ids: vec![],
                page_index: 0,
                page_size: 24,
                revision: 0,
            },
            batch,
            activate_workbench: false,
        })
        .unwrap();

    let service = service_for(&ws);
    let task = service
        .create_task_with_preflight(
            "reacquire-batch".to_owned(),
            0,
            vec!["scene-a".to_owned()],
            insar_application_service::UnifiedCreateTaskOptions {
                output_root: ws.0.join("downloads"),
                layout: insar_core::DownloadLayout::Direct,
                concurrency: 1,
                include_precise_orbit: None,
                reacquire_requested: true,
                reconstruct_safe: false,
                enforce_esd_min_bursts: false,
                group_by_track_subdir: false,
                extra_s1_esd_bursts: Vec::new(),
            },
            &NoopPreflight,
        )
        .unwrap();
    assert!(task.created);
    let decision = insar_store::TaskStore::open(ws.db_path())
        .unwrap()
        .task_item_local_reuse(&task.task_id, "scene-a")
        .unwrap()
        .expect("the item must carry a reacquire disposition");
    assert_eq!(
        decision.disposition,
        insar_store::StoreLocalReuseDisposition::ReacquireRequested
    );

    // Without the flag the scheduler keeps its reuse-skip behaviour. Isolated
    // onto its own workspace/batch so the two calls can never collide on
    // the active-task lookup regardless of background scheduler timing.
    let plain_ws = TempWorkspace::new("reacquire-plain");
    let plain_batch: insar_core::FrozenSearchBatch = serde_json::from_value(serde_json::json!({
        "schema_version": 1,
        "batch_id": "reacquire-plain-batch",
        "provider_id": "asf.catalog",
        "created_at": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        "aoi_name": "AOI",
        "aoi_geojson": serde_json::json!({"type":"Polygon","coordinates":[[[0,0],[1,0],[1,1],[0,1],[0,0]]]}),
        "query": {"custom_only": true},
        "search_stats": null,
        "candidates": [{
            "item_id": "scene-a",
            "provider_id": "asf.catalog",
            "display_name": "SCENE_A.zip",
            "metadata": {},
            "payload": {"download_url": "https://example.invalid/a"}
        }]
    }))
    .unwrap();
    insar_store::TaskStore::open(plain_ws.db_path())
        .unwrap()
        .save_search_batch(&insar_core::StoreSearchBatchRequest {
            workbench: insar_core::SearchWorkbenchState {
                batch_id: "reacquire-plain-batch".to_owned(),
                checked_item_ids: vec![],
                page_index: 0,
                page_size: 24,
                revision: 0,
            },
            batch: plain_batch,
            activate_workbench: false,
        })
        .unwrap();
    let plain_service = service_for(&plain_ws);
    let plain = plain_service
        .create_task_with_preflight(
            "reacquire-plain-batch".to_owned(),
            0,
            vec!["scene-a".to_owned()],
            insar_application_service::UnifiedCreateTaskOptions {
                output_root: plain_ws.0.join("downloads"),
                layout: insar_core::DownloadLayout::Direct,
                concurrency: 1,
                include_precise_orbit: None,
                reacquire_requested: false,
                reconstruct_safe: false,
                enforce_esd_min_bursts: false,
                group_by_track_subdir: false,
                extra_s1_esd_bursts: Vec::new(),
            },
            &NoopPreflight,
        )
        .unwrap();
    assert!(plain.created, "the isolated plain call must create a task");
    let store = insar_store::TaskStore::open(plain_ws.db_path()).unwrap();
    assert!(store
        .task_item_local_reuse(&plain.task_id, "scene-a")
        .unwrap()
        .is_none());
}

/// Major-3: structured layouts (SarDatasetProcessing subdirectories) are
/// scanned for intact files and `.part` residuals.
#[test]
fn structured_layouts_are_scanned_for_files_and_parts() {
    let ws = TempWorkspace::new("structured-layout");
    let target = ws.0.join("downloads");
    let slc_dir = target.join("SENTINEL-1").join("SLC");
    fs::create_dir_all(&slc_dir).unwrap();
    fs::write(slc_dir.join("SCENE_A.zip"), minimal_zip(b"intact")).unwrap();
    fs::write(slc_dir.join("SCENE_B.zip.part"), b"half").unwrap();

    let candidates = vec![serde_json::json!({
        "item_id": "scene-a",
        "provider_id": "asf.catalog",
        "display_name": "SCENE_A.zip",
        "metadata": {
            "dataset": "SENTINEL-1",
            "processing_level": "SLC"
        },
        "payload": {"download_url": "https://example.invalid/a"}
    })];
    freeze_batch(&ws, "layout-batch", candidates);
    let service = service_for(&ws);

    let intact = service
        .check_existing_downloaded_scenes_precheck(ExistingDownloadPrecheckRequest {
            scenes: Vec::new(),
            target_dir: Some(target.to_string_lossy().into_owned()),
            search_batch_id: Some("layout-batch".to_owned()),
            selected_ids: vec!["scene-a".to_owned()],
            all_matching: false,
            group_by_track_subdir: false,
            predicate: None,
        })
        .unwrap();
    assert_eq!(intact.existing_count, 1, "structured layout must match");
    assert_eq!(
        intact.complete_existing[0].path,
        slc_dir.join("SCENE_A.zip")
    );

    let partial = service
        .check_existing_downloaded_scenes_precheck(ExistingDownloadPrecheckRequest {
            scenes: vec![ExistingDownloadCheckItem {
                scene_id: "scene-b".to_owned(),
                file_name: "SCENE_B.zip".to_owned(),
                target_relpath: Some("SENTINEL-1/SLC/SCENE_B.zip".to_owned()),
                expected_bytes: None,
            }],
            target_dir: Some(target.to_string_lossy().into_owned()),
            search_batch_id: None,
            selected_ids: Vec::new(),
            all_matching: false,
            group_by_track_subdir: false,
            predicate: None,
        })
        .unwrap();
    assert_eq!(partial.corrupted_or_incomplete.len(), 1);
    assert_eq!(
        partial.corrupted_or_incomplete[0].reason_code,
        ExistingDownloadProblemCode::IncompletePart
    );
    assert_eq!(
        partial.corrupted_or_incomplete[0].path,
        slc_dir.join("SCENE_B.zip.part")
    );
}

// ---------------------------------------------------------------- P1 multi-asset

/// P1: a multi-asset scene (HLS bands frozen in `assets`) is complete
/// ONLY when every asset exists intact; an intact band 1 with a missing
/// band 2 leaves the scene downloadable so the per-file reuse gate can
/// download exactly the missing band.
#[test]
fn a_multi_asset_scene_is_complete_only_when_every_asset_is_intact() {
    let ws = TempWorkspace::new("multi-asset");
    let target = ws.0.join("downloads");
    fs::create_dir_all(&target).unwrap();
    let band1 = target.join("BAND_1.tif");
    let band2 = target.join("BAND_2.tif");
    fs::write(band1, minimal_tiff(b"band-one")).unwrap();
    // band 2 missing on disk.

    let candidates = vec![serde_json::json!({
        "item_id": "hls-scene",
        "provider_id": "asf.catalog",
        "display_name": "HLS_scene",
        "metadata": {
            "assets": [
                {"file_name": "BAND_1.tif", "size_bytes": minimal_tiff(b"band-one").len() as u64},
                {"file_name": "BAND_2.tif", "size_bytes": minimal_tiff(b"band-two").len() as u64}
            ]
        },
        "payload": {"download_url": "https://example.invalid/hls"}
    })];
    freeze_batch(&ws, "hls-batch", candidates);
    let service = service_for(&ws);

    let result = service
        .check_existing_downloaded_scenes_precheck(ExistingDownloadPrecheckRequest {
            scenes: Vec::new(),
            target_dir: Some(target.to_string_lossy().into_owned()),
            search_batch_id: Some("hls-batch".to_owned()),
            selected_ids: vec!["hls-scene".to_owned()],
            all_matching: false,
            group_by_track_subdir: false,
            predicate: None,
        })
        .unwrap();
    assert_eq!(
        result.existing_count, 0,
        "a missing band must keep the scene downloadable, never complete"
    );
    assert!(result.complete_existing.is_empty());
    assert!(result.corrupted_or_incomplete.is_empty());
    assert_eq!(result.existing_scenes.len(), 0);

    // Band 2 lands intact: now the whole scene is complete.
    fs::write(band2, minimal_tiff(b"band-two")).unwrap();
    let complete = service
        .check_existing_downloaded_scenes_precheck(ExistingDownloadPrecheckRequest {
            scenes: Vec::new(),
            target_dir: Some(target.to_string_lossy().into_owned()),
            search_batch_id: Some("hls-batch".to_owned()),
            selected_ids: vec!["hls-scene".to_owned()],
            all_matching: false,
            group_by_track_subdir: false,
            predicate: None,
        })
        .unwrap();
    assert_eq!(complete.existing_count, 1);
    // One complete_existing entry per verified complete scene (the UI
    // counts scenes, never per-band files).
    assert_eq!(
        complete.complete_existing.len(),
        1,
        "one entry per complete scene"
    );
    assert_eq!(complete.complete_existing[0].scene_id, "hls-scene");
    assert!(complete.corrupted_or_incomplete.is_empty());
}

/// P1: an intact band 1 with a CORRUPT band 2 is reported as
/// corrupted_or_incomplete, never complete_existing.
#[test]
fn a_corrupt_asset_never_marks_the_scene_complete() {
    let ws = TempWorkspace::new("multi-asset-corrupt");
    let target = ws.0.join("downloads");
    fs::create_dir_all(&target).unwrap();
    fs::write(target.join("BAND_1.tif"), minimal_tiff(b"band-one")).unwrap();
    fs::write(target.join("BAND_2.tif"), b"II*\0").unwrap(); // truncated TIFF

    let candidates = vec![serde_json::json!({
        "item_id": "hls-scene",
        "provider_id": "asf.catalog",
        "display_name": "HLS_scene",
        "metadata": {
            "assets": [
                {"file_name": "BAND_1.tif", "size_bytes": minimal_tiff(b"band-one").len() as u64},
                {"file_name": "BAND_2.tif", "size_bytes": minimal_tiff(b"band-two").len() as u64}
            ]
        },
        "payload": {"download_url": "https://example.invalid/hls"}
    })];
    freeze_batch(&ws, "hls-corrupt-batch", candidates);
    let service = service_for(&ws);

    let result = service
        .check_existing_downloaded_scenes_precheck(ExistingDownloadPrecheckRequest {
            scenes: Vec::new(),
            target_dir: Some(target.to_string_lossy().into_owned()),
            search_batch_id: Some("hls-corrupt-batch".to_owned()),
            selected_ids: vec!["hls-scene".to_owned()],
            all_matching: false,
            group_by_track_subdir: false,
            predicate: None,
        })
        .unwrap();
    assert_eq!(result.existing_count, 0);
    assert!(result.complete_existing.is_empty());
    assert_eq!(result.corrupted_or_incomplete.len(), 1);
    assert_eq!(result.corrupted_or_incomplete[0].scene_id, "hls-scene");
    assert_eq!(
        result.corrupted_or_incomplete[0].reason_code,
        ExistingDownloadProblemCode::InvalidGeotiff
    );
    assert_eq!(result.corrupted_or_incomplete[0].file_name, "BAND_2.tif");
}

// ---------------------------------------------------------------- Carbon round-3

/// Blocker-1: a real ASF Sentinel-1 SLC item freezes the downloadable
/// `.zip` in payload["file_name"] and ONLY Preview/Browse/Thumbnail
/// `.jpg` browse assets in metadata["assets"] — the precheck must use
/// the payload name, never the browse image.
#[test]
fn an_asf_sentinel1_scene_uses_its_payload_zip_not_the_browse_jpg() {
    let ws = TempWorkspace::new("asf-s1-payload");
    let target = ws.0.join("downloads");
    fs::create_dir_all(&target).unwrap();

    let zip = safe_zip("S1A_IW_SLC__1SDV", b"safe-archive");
    fs::write(target.join("S1A_IW_SLC__1SDV.zip"), &zip).unwrap();

    let candidates = vec![serde_json::json!({
        "item_id": "S1A_IW_SLC__1SDV",
        "provider_id": "asf.catalog",
        "display_name": "S1A_IW_SLC__1SDV.zip",
        // map_sar_product freezes ONLY preview/browse/thumbnail assets
        // into metadata["assets"] for non-burst ASF products.
        "metadata": {
            "dataset": "SENTINEL-1",
            "product_id": "S1A_IW_SLC__1SDV",
            "file_name": "S1A_IW_SLC__1SDV.zip",
            "assets": [
                {"role": "preview", "file_name": "S1A_IW_SLC__1SDV.jpg", "media_type": "image/jpeg"},
                {"role": "thumbnail", "file_name": "S1A_IW_SLC__1SDV_thumb.jpg"}
            ]
        },
        "payload": {
            "download_url": "https://datapool.asf.alaska.edu/SA/S1A_IW_SLC__1SDV.zip",
            "file_name": "S1A_IW_SLC__1SDV.zip",
            "file_size_remote": zip.len() as u64
        }
    })];
    freeze_batch(&ws, "asf-s1-batch", candidates);
    let service = service_for(&ws);

    let result = service
        .check_existing_downloaded_scenes_precheck(ExistingDownloadPrecheckRequest {
            scenes: Vec::new(),
            target_dir: Some(target.to_string_lossy().into_owned()),
            search_batch_id: Some("asf-s1-batch".to_owned()),
            selected_ids: vec!["S1A_IW_SLC__1SDV".to_owned()],
            all_matching: false,
            group_by_track_subdir: false,
            predicate: None,
        })
        .unwrap();
    assert_eq!(
        result.existing_count, 1,
        "the payload .zip must be found, never the browse .jpg"
    );
    assert_eq!(
        result.complete_existing[0].file_name,
        "S1A_IW_SLC__1SDV.zip"
    );
    assert!(result.corrupted_or_incomplete.is_empty());
}

/// Blocker-1 / Major-1: a real HLS scene freezes every STAC asset
/// (thumbnail, solar/view angles, all bands) into metadata["assets"]
/// and delivers the bands under output_root/<display_name>/<file_name>:
/// only the supported bands are checked, under the display-name folder.
#[test]
fn a_real_hls_scene_checks_supported_bands_under_its_folder() {
    let ws = TempWorkspace::new("hls-real");
    let scene_dir =
        ws.0.join("downloads")
            .join("HLS.L30_20200607_20200614_01_020_001");
    fs::create_dir_all(&scene_dir).unwrap();
    fs::write(scene_dir.join("B02.tif"), minimal_tiff(b"blue")).unwrap();
    fs::write(scene_dir.join("B03.tif"), minimal_tiff(b"green")).unwrap();
    fs::write(scene_dir.join("B04.tif"), minimal_tiff(b"red")).unwrap();
    // The thumbnail and the solar/view angles are never downloaded.
    fs::write(scene_dir.join("thumbnail.jpg"), b"not-a-band").unwrap();

    let candidates = vec![serde_json::json!({
        "item_id": "hls-scene",
        "provider_id": "asf.catalog",
        "display_name": "HLS.L30_20200607_20200614_01_020_001",
        "metadata": {
            "logical_dataset": "optical.hls.l30.v2",
            "assets": [
                {"asset_key": "thumbnail", "role": "thumbnail", "file_name": "thumbnail.jpg"},
                {"asset_key": "SAA", "role": "primary", "file_name": "SAA.tif"},
                {"asset_key": "SZA", "role": "primary", "file_name": "SZA.tif"},
                {"asset_key": "B02", "role": "primary", "file_name": "B02.tif"},
                {"asset_key": "B03", "role": "primary", "file_name": "B03.tif"},
                {"asset_key": "B04", "role": "primary", "file_name": "B04.tif"}
            ]
        },
        "payload": {"download_url": "https://example.invalid/hls"}
    })];
    freeze_batch(&ws, "hls-real-batch", candidates);
    let service = service_for(&ws);

    let result = service
        .check_existing_downloaded_scenes_precheck(ExistingDownloadPrecheckRequest {
            scenes: Vec::new(),
            target_dir: Some(ws.0.join("downloads").to_string_lossy().into_owned()),
            search_batch_id: Some("hls-real-batch".to_owned()),
            selected_ids: vec!["hls-scene".to_owned()],
            all_matching: false,
            group_by_track_subdir: false,
            predicate: None,
        })
        .unwrap();
    eprintln!(
        "DEBUG hls files: {} {} {}",
        scene_dir.join("B02.tif").exists(),
        scene_dir.join("B03.tif").exists(),
        scene_dir.join("B04.tif").exists()
    );
    assert_eq!(
        result.existing_count, 1,
        "the three supported bands make the scene complete"
    );
    assert_eq!(result.complete_existing.len(), 1);
    assert!(result.corrupted_or_incomplete.is_empty());
    // B02/B03/B04 exist, SAA/SZA/thumbnail were never checked.
    assert_eq!(result.complete_existing[0].file_name, "B02.tif");
}

/// Major-1: a real SLC-BURST item freezes its GeoTIFF + XML assets with an
/// advisory burst size, delivered under output_root/<product_id>/: both
/// files are found there, and the advisory size never causes a false
/// SizeMismatch.
#[test]
fn a_real_burst_scene_is_found_under_its_product_folder() {
    let ws = TempWorkspace::new("burst-real");
    let product_id = "S1_136231_IW2_20200604T022251_VV_7C85-BURST";
    let burst_dir = ws.0.join("downloads").join(product_id);
    fs::create_dir_all(&burst_dir).unwrap();
    fs::write(burst_dir.join("0.tiff"), minimal_tiff(b"burst-raster")).unwrap();
    fs::write(burst_dir.join("0.xml"), b"<burst/>").unwrap();

    let candidates = vec![serde_json::json!({
        "item_id": "burst-scene",
        "provider_id": "asf.catalog",
        "display_name": "0.tiff",
        "metadata": {
            "dataset": "SLC-BURST",
            "product_id": product_id,
            "assets": [
                {"role": "primary", "file_name": "0.tiff", "size_bytes": 1000},
                {"role": "metadata", "file_name": "0.xml"}
            ]
        },
        "payload": {"download_url": "https://example.invalid/burst"}
    })];
    freeze_batch(&ws, "burst-real-batch", candidates);
    let service = service_for(&ws);

    let result = service
        .check_existing_downloaded_scenes_precheck(ExistingDownloadPrecheckRequest {
            scenes: Vec::new(),
            target_dir: Some(ws.0.join("downloads").to_string_lossy().into_owned()),
            search_batch_id: Some("burst-real-batch".to_owned()),
            selected_ids: vec!["burst-scene".to_owned()],
            all_matching: false,
            group_by_track_subdir: false,
            predicate: None,
        })
        .unwrap();
    assert_eq!(
        result.existing_count, 1,
        "both burst files under <product_id>/ must verify"
    );
    assert_eq!(result.complete_existing.len(), 1);
    assert_eq!(result.complete_existing[0].file_name, "0.tiff");
    assert!(
        result.corrupted_or_incomplete.is_empty(),
        "the advisory burst size must never cause a size mismatch"
    );
}
