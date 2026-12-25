//! Integration tests for the standalone local Burst -> `.SAFE` scanner and
//! reconstructor. Every test builds synthetic Burst pairs inside a private temp
//! directory and never touches real user data.

mod support;

use std::fs;
use std::path::{Path, PathBuf};

use insar_s1_safe::{
    plan_local_s1_burst_safe, reconstruct_local_s1_burst_safe, LocalBurstOrphanKind,
    LocalBurstSafePlanRequest, LocalBurstSafeReconstructRequest, Platform, Polarization, Subswath,
    LOCAL_BURST_MAX_ORPHAN_ENTRIES, LOCAL_BURST_MAX_SCAN_ENTRIES,
};
use support::{
    build_synthetic_asf_xml, make_temp_dir, write_synthetic_cint16_tiff, NoiseSchemaKind,
};

const RANGE_SAMPLING_RATE: f64 = 64_345_238.125_714_29_f64;
const LINES_PER_BURST: u32 = 8;
const SAMPLES_PER_BURST: u32 = 4;
const ABSOLUTE_ORBIT: u32 = 52_001;
const MISSION_DATA_TAKE_ID: u32 = 0x04A1B2;

/// Writes one single-burst ASF-wrapped `.xml` + its CInt16 `.tiff` next to it.
#[allow(clippy::too_many_arguments)]
fn write_burst_pair(
    xml_path: &Path,
    tiff_path: &Path,
    subswath: Subswath,
    polarization: Polarization,
    relative_burst_id: u32,
    azimuth_time_iso: &str,
    azimuth_anx_time: f64,
    seed: i16,
) {
    if let Some(parent) = xml_path.parent() {
        fs::create_dir_all(parent).expect("create burst dir");
    }
    if let Some(parent) = tiff_path.parent() {
        fs::create_dir_all(parent).expect("create burst dir");
    }
    let xml = build_synthetic_asf_xml(
        true,
        Platform::S1A,
        "003.71",
        &[(subswath, polarization)],
        ABSOLUTE_ORBIT,
        MISSION_DATA_TAKE_ID,
        LINES_PER_BURST,
        SAMPLES_PER_BURST,
        0.005,
        RANGE_SAMPLING_RATE,
        -12.5,
        &[(relative_burst_id, azimuth_time_iso, azimuth_anx_time)],
        NoiseSchemaKind::Ipf290PlusRangeAzimuth,
        false,
        false,
        "LOCAL_BURST_FIXTURE",
    );
    fs::write(xml_path, xml).expect("write burst xml");
    write_synthetic_cint16_tiff(tiff_path, SAMPLES_PER_BURST, LINES_PER_BURST, seed);
}

/// Splits a planned `.SAFE` name into its deterministic identity tokens
/// (`<platform>_IW_SLC__<pol>`, `<orbit>`, `<datatake>`) so tests can build
/// sibling product names that share the coarse identity but not the target name.
fn split_planned_safe_name(planned: &str) -> (String, String, String) {
    // <platform>_IW_SLC__<pol>_<start>_<stop>_<orbit>_<mdtid>_XXXX.SAFE
    let parts: Vec<&str> = planned.rsplitn(5, '_').collect();
    assert_eq!(
        parts.len(),
        5,
        "unexpected planned .SAFE naming shape: {planned}"
    );
    let (prefix, _start) = parts[4]
        .rsplit_once('_')
        .expect("planned .SAFE name carries a compact start token");
    (
        prefix.to_string(),
        parts[2].to_string(),
        parts[1].to_string(),
    )
}

#[test]
fn nested_eostage_layout_plans_and_reconstructs_without_touching_sources_or_conflicts() {
    let root = make_temp_dir("local-batch-nested");
    let b1 = root.join("S1_000101_IW2_20250501T000500_VV_AAAA-BURST");
    let b2 = root.join("S1_000102_IW2_20250501T000502_VV_AAAA-BURST");

    write_burst_pair(
        &b1.join("7.xml"),
        &b1.join("7.tiff"),
        Subswath::IW2,
        Polarization::VV,
        101,
        "2025-05-01T00:05:00.000000",
        300.0,
        100,
    );
    write_burst_pair(
        &b2.join("8.xml"),
        &b2.join("8.tiff"),
        Subswath::IW2,
        Polarization::VV,
        102,
        "2025-05-01T00:05:02.758000",
        302.758,
        200,
    );

    // Conflict backup + partial file + pre-existing unrelated .SAFE directory must
    // all be ignored and left completely intact.
    let conflict_file = b1.join("7.tiff.eostage-conflict-20250501");
    fs::write(&conflict_file, b"keep-conflict-backup").expect("write conflict");
    let part_file = b1.join("7.xml.part");
    fs::write(&part_file, b"partial").expect("write part");
    let existing_other_safe =
        root.join("S1A_IW_SLC__1SDV_20230101T000000_20230101T000010_040000_030000_ABCD.SAFE");
    fs::create_dir_all(existing_other_safe.join("measurement")).expect("create other safe");
    fs::write(
        existing_other_safe.join("measurement/inside.tiff"),
        b"ignore",
    )
    .unwrap();
    fs::write(
        existing_other_safe.join("measurement/inside.xml"),
        b"<bad/>",
    )
    .unwrap();

    let plan = plan_local_s1_burst_safe(&LocalBurstSafePlanRequest {
        input_dir: root.to_string_lossy().into_owned(),
        output_dir: None,
    })
    .expect("plan should succeed");

    assert_eq!(plan.discovered_pair_count, 2);
    assert_eq!(plan.valid_burst_count, 2);
    assert!(plan.orphan_files.is_empty());
    assert_eq!(plan.orphan_files_truncated, 0);
    assert_eq!(plan.planned_safe_count, 1);
    assert_eq!(plan.existing_safe_count, 0);
    assert!(plan.groups[0].esd_ok);
    assert_eq!(plan.groups[0].swaths, vec!["IW2"]);
    assert_eq!(plan.groups[0].polarizations, vec!["VV"]);
    assert_eq!(plan.groups[0].burst_count, 2);
    assert!(plan.source_files_preserved);
    assert!(plan.planning_errors.is_empty());

    // Reconstruct once
    let exec1 = reconstruct_local_s1_burst_safe(&LocalBurstSafeReconstructRequest {
        input_dir: root.to_string_lossy().into_owned(),
        output_dir: None,
        overwrite_existing: false,
    })
    .expect("reconstruct should succeed");

    assert_eq!(exec1.created_safe_dirs.len(), 1);
    assert!(exec1.skipped_existing.is_empty());
    assert!(exec1.failed_groups.is_empty());
    assert!(!exec1.created_safe_dirs[0].overwritten_existing);
    assert!(Path::new(&exec1.created_safe_dirs[0].safe_dir).is_dir());
    assert!(Path::new(&exec1.created_safe_dirs[0].safe_dir)
        .join("manifest.safe")
        .is_file());

    // Source files, conflict backups and the unrelated .SAFE must remain intact.
    assert!(b1.join("7.tiff").is_file());
    assert!(b1.join("7.xml").is_file());
    assert_eq!(fs::read(&conflict_file).unwrap(), b"keep-conflict-backup");
    assert!(part_file.is_file());
    assert!(existing_other_safe
        .join("measurement/inside.tiff")
        .is_file());

    // The planned name predicts the exact published deterministic name.
    let published_name = &exec1.created_safe_dirs[0].safe_name;
    assert_eq!(
        plan.groups[0].planned_safe_name,
        format!("{}XXXX.SAFE", &published_name[..published_name.len() - 9])
    );

    // Re-running with overwrite_existing=false must skip the existing .SAFE safely.
    let plan2 = plan_local_s1_burst_safe(&LocalBurstSafePlanRequest {
        input_dir: root.to_string_lossy().into_owned(),
        output_dir: None,
    })
    .expect("second plan should succeed");
    assert_eq!(plan2.existing_safe_count, 1);
    assert!(plan2.groups[0].already_exists);
    assert_eq!(
        plan2.groups[0].existing_safe_path.as_deref(),
        Some(exec1.created_safe_dirs[0].safe_dir.as_str())
    );

    let exec2 = reconstruct_local_s1_burst_safe(&LocalBurstSafeReconstructRequest {
        input_dir: root.to_string_lossy().into_owned(),
        output_dir: None,
        overwrite_existing: false,
    })
    .expect("second reconstruct should skip existing");
    assert!(exec2.created_safe_dirs.is_empty());
    assert_eq!(exec2.skipped_existing.len(), 1);
    assert!(exec2.failed_groups.is_empty());

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn flat_layout_reports_orphans_without_failing_valid_groups() {
    let root = make_temp_dir("local-batch-flat-orphans");
    let out = root.join("safe_out");

    let stem1 = "S1_000101_IW1_20250501T000500_VV_BBBB";
    let stem2 = "S1_000102_IW1_20250501T000502_VV_BBBB";
    write_burst_pair(
        &root.join(format!("{stem1}.xml")),
        &root.join(format!("{stem1}.tif")),
        Subswath::IW1,
        Polarization::VV,
        101,
        "2025-05-01T00:05:00.000000",
        300.0,
        105,
    );
    write_burst_pair(
        &root.join(format!("{stem2}.xml")),
        &root.join(format!("{stem2}.tiff")),
        Subswath::IW1,
        Polarization::VV,
        102,
        "2025-05-01T00:05:02.758000",
        302.758,
        106,
    );

    // Orphan TIFF without XML & orphan XML without TIFF
    fs::write(root.join("orphan_only.tiff"), b"orphan").unwrap();
    fs::write(root.join("orphan_meta.xml"), b"<burst/>").unwrap();

    let plan = plan_local_s1_burst_safe(&LocalBurstSafePlanRequest {
        input_dir: root.to_string_lossy().into_owned(),
        output_dir: Some(out.to_string_lossy().into_owned()),
    })
    .expect("plan should succeed despite orphans");

    assert_eq!(plan.discovered_pair_count, 2);
    assert_eq!(plan.planned_safe_count, 1);
    assert_eq!(plan.orphan_files.len(), 2);
    assert_eq!(plan.orphan_files_truncated, 0);
    assert!(plan
        .orphan_files
        .iter()
        .any(|o| o.kind == LocalBurstOrphanKind::MissingXml));
    assert!(plan
        .orphan_files
        .iter()
        .any(|o| o.kind == LocalBurstOrphanKind::MissingTiff));

    let exec = reconstruct_local_s1_burst_safe(&LocalBurstSafeReconstructRequest {
        input_dir: root.to_string_lossy().into_owned(),
        output_dir: Some(out.to_string_lossy().into_owned()),
        overwrite_existing: false,
    })
    .expect("reconstruct should succeed into custom output_dir");

    assert_eq!(exec.created_safe_dirs.len(), 1);
    assert!(exec.created_safe_dirs[0]
        .safe_dir
        .starts_with(&out.to_string_lossy().to_string()));
    assert_eq!(exec.orphan_files.len(), 2);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn full_scene_safe_is_never_deleted_when_overwrite_writes_a_subset_safe() {
    let root = make_temp_dir("local-batch-fullscene-safe");
    let bursts = root.join("bursts");
    let out = root.join("out");
    fs::create_dir_all(&out).expect("create out dir");

    write_burst_pair(
        &bursts.join("S1_000101_IW2_20250501T000500_VV_CCCC-BURST/7.xml"),
        &bursts.join("S1_000101_IW2_20250501T000500_VV_CCCC-BURST/7.tiff"),
        Subswath::IW2,
        Polarization::VV,
        101,
        "2025-05-01T00:05:00.000000",
        300.0,
        111,
    );
    write_burst_pair(
        &bursts.join("S1_000102_IW2_20250501T000502_VV_CCCC-BURST/8.xml"),
        &bursts.join("S1_000102_IW2_20250501T000502_VV_CCCC-BURST/8.tiff"),
        Subswath::IW2,
        Polarization::VV,
        102,
        "2025-05-01T00:05:02.758000",
        302.758,
        112,
    );

    let plan = plan_local_s1_burst_safe(&LocalBurstSafePlanRequest {
        input_dir: bursts.to_string_lossy().into_owned(),
        output_dir: Some(out.to_string_lossy().into_owned()),
    })
    .expect("plan should succeed");
    assert_eq!(plan.planned_safe_count, 1);
    assert_eq!(plan.existing_safe_count, 0);

    // A full-scene product that shares this subset's platform/polarisation class and
    // `<orbit>_<datatake>` token (so the old coarse substring matcher selected it),
    // but has a different acquisition window.
    let (identity_prefix, orbit, datatake) =
        split_planned_safe_name(&plan.groups[0].planned_safe_name);
    let full_scene_name =
        format!("{identity_prefix}_20250501T000000_20250501T001030_{orbit}_{datatake}_ABCD.SAFE");
    let full_scene_dir = out.join(&full_scene_name);
    fs::create_dir_all(full_scene_dir.join("measurement")).expect("create full-scene dir");
    let marker = full_scene_dir.join("measurement/marker.tiff");
    fs::write(&marker, b"full-scene-payload").expect("write full-scene marker");

    // The full-scene .SAFE is NOT an exact deterministic target collision.
    let plan2 = plan_local_s1_burst_safe(&LocalBurstSafePlanRequest {
        input_dir: bursts.to_string_lossy().into_owned(),
        output_dir: Some(out.to_string_lossy().into_owned()),
    })
    .expect("second plan should succeed");
    assert_eq!(plan2.existing_safe_count, 0);
    assert!(!plan2.groups[0].already_exists);
    assert_eq!(plan2.groups[0].existing_safe_path, None);

    let exec = reconstruct_local_s1_burst_safe(&LocalBurstSafeReconstructRequest {
        input_dir: bursts.to_string_lossy().into_owned(),
        output_dir: Some(out.to_string_lossy().into_owned()),
        overwrite_existing: true,
    })
    .expect("overwrite reconstruct should succeed");

    assert_eq!(exec.created_safe_dirs.len(), 1);
    assert!(exec.failed_groups.is_empty());
    assert_ne!(exec.created_safe_dirs[0].safe_name, full_scene_name);

    // The full-scene product must survive byte-for-byte.
    assert!(full_scene_dir.is_dir(), "full-scene .SAFE was deleted");
    assert_eq!(
        fs::read(&marker).expect("full-scene marker must survive"),
        b"full-scene-payload"
    );
    assert!(Path::new(&exec.created_safe_dirs[0].safe_dir)
        .join("manifest.safe")
        .is_file());
    // No staging leftovers in the output directory.
    let leftovers: Vec<PathBuf> = fs::read_dir(&out)
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(".tmp-safe-"))
        })
        .collect();
    assert!(leftovers.is_empty(), "staging leftovers: {leftovers:?}");

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn overwrite_replaces_only_the_exact_target_safe_name() {
    let root = make_temp_dir("local-batch-exact-overwrite");
    let bursts = root.join("bursts");
    let out = root.join("out");
    fs::create_dir_all(&out).expect("create out dir");

    write_burst_pair(
        &bursts.join("S1_000101_IW2_20250501T000500_VV_DDDD-BURST/7.xml"),
        &bursts.join("S1_000101_IW2_20250501T000500_VV_DDDD-BURST/7.tiff"),
        Subswath::IW2,
        Polarization::VV,
        101,
        "2025-05-01T00:05:00.000000",
        300.0,
        121,
    );
    write_burst_pair(
        &bursts.join("S1_000102_IW2_20250501T000502_VV_DDDD-BURST/8.xml"),
        &bursts.join("S1_000102_IW2_20250501T000502_VV_DDDD-BURST/8.tiff"),
        Subswath::IW2,
        Polarization::VV,
        102,
        "2025-05-01T00:05:02.758000",
        302.758,
        122,
    );

    // Publish once, then re-run with overwrite_existing=true: the exact target
    // `.SAFE` is replaced and nothing else in output_dir moves.
    let first = reconstruct_local_s1_burst_safe(&LocalBurstSafeReconstructRequest {
        input_dir: bursts.to_string_lossy().into_owned(),
        output_dir: Some(out.to_string_lossy().into_owned()),
        overwrite_existing: false,
    })
    .expect("first reconstruct should succeed");
    assert_eq!(first.created_safe_dirs.len(), 1);
    let target_name = first.created_safe_dirs[0].safe_name.clone();
    let target_dir = out.join(&target_name);
    let stale_marker = target_dir.join("obsolete-marker.txt");
    fs::write(&stale_marker, b"stale").expect("write stale marker");

    // A same-identity sibling with a different manifest CRC must NOT be deleted.
    let sibling_name = format!("{}FFFF.SAFE", &target_name[..target_name.len() - 9]);
    let sibling_dir = out.join(&sibling_name);
    fs::create_dir_all(sibling_dir.join("measurement")).expect("create sibling");
    let sibling_marker = sibling_dir.join("measurement/sibling.tiff");
    fs::write(&sibling_marker, b"sibling-payload").expect("write sibling marker");

    let second = reconstruct_local_s1_burst_safe(&LocalBurstSafeReconstructRequest {
        input_dir: bursts.to_string_lossy().into_owned(),
        output_dir: Some(out.to_string_lossy().into_owned()),
        overwrite_existing: true,
    })
    .expect("overwrite reconstruct should succeed");
    assert_eq!(second.created_safe_dirs.len(), 1);
    assert_eq!(second.created_safe_dirs[0].safe_name, target_name);
    assert!(second.created_safe_dirs[0].overwritten_existing);
    assert!(
        !stale_marker.exists(),
        "exact target .SAFE was not replaced"
    );
    assert_eq!(
        fs::read(&sibling_marker).expect("same-identity sibling must survive"),
        b"sibling-payload"
    );
    assert!(target_dir.join("manifest.safe").is_file());

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn scan_entry_limit_fails_closed_and_orphan_diagnostics_are_bounded() {
    let root = make_temp_dir("local-batch-bounds");

    // 1) Orphan diagnostics are capped and the dropped count is reported.
    let orphan_dir = root.join("many-orphans");
    fs::create_dir_all(&orphan_dir).expect("create orphan dir");
    let orphan_total = LOCAL_BURST_MAX_ORPHAN_ENTRIES + 25;
    for index in 0..orphan_total {
        fs::write(orphan_dir.join(format!("loose_{index:04}.tiff")), b"orphan")
            .expect("write orphan tiff");
    }
    let plan = plan_local_s1_burst_safe(&LocalBurstSafePlanRequest {
        input_dir: orphan_dir.to_string_lossy().into_owned(),
        output_dir: None,
    })
    .expect("plan should succeed with bounded orphan diagnostics");
    assert_eq!(plan.orphan_files.len(), LOCAL_BURST_MAX_ORPHAN_ENTRIES);
    assert_eq!(plan.orphan_files_truncated, 25);
    assert_eq!(
        plan.orphan_files.len() + plan.orphan_files_truncated,
        orphan_total
    );

    // 2) A scan that would walk past the entry cap fails closed instead of
    //    silently returning a partial plan.
    let huge_dir = root.join("too-many-entries");
    fs::create_dir_all(&huge_dir).expect("create huge dir");
    for index in 0..=LOCAL_BURST_MAX_SCAN_ENTRIES {
        fs::write(huge_dir.join(format!("entry_{index:05}.txt")), b"noise")
            .expect("write noise file");
    }
    let err = plan_local_s1_burst_safe(&LocalBurstSafePlanRequest {
        input_dir: huge_dir.to_string_lossy().into_owned(),
        output_dir: None,
    })
    .expect_err("scan beyond the entry cap must fail closed");
    assert!(
        err.contains("entry safety limit"),
        "unexpected scan-limit error: {err}"
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn different_crc_sibling_safe_never_blocks_assembly_and_is_never_replaced() {
    let root = make_temp_dir("local-batch-crc-granularity");
    let bursts = root.join("bursts");
    let out = root.join("out");
    fs::create_dir_all(&out).expect("create out dir");

    write_burst_pair(
        &bursts.join("S1_000101_IW2_20250501T000500_VV_EEEE-BURST/7.xml"),
        &bursts.join("S1_000101_IW2_20250501T000500_VV_EEEE-BURST/7.tiff"),
        Subswath::IW2,
        Polarization::VV,
        101,
        "2025-05-01T00:05:00.000000",
        300.0,
        131,
    );
    write_burst_pair(
        &bursts.join("S1_000102_IW2_20250501T000502_VV_EEEE-BURST/8.xml"),
        &bursts.join("S1_000102_IW2_20250501T000502_VV_EEEE-BURST/8.tiff"),
        Subswath::IW2,
        Polarization::VV,
        102,
        "2025-05-01T00:05:02.758000",
        302.758,
        132,
    );

    // A same-prefix sibling `.SAFE` whose manifest CRC-16 differs from the one
    // this burst set will produce. It must never make `overwrite_existing = false`
    // skip the real target, and it must never be replaced by `overwrite_existing = true`.
    let initial_plan = plan_local_s1_burst_safe(&LocalBurstSafePlanRequest {
        input_dir: bursts.to_string_lossy().into_owned(),
        output_dir: Some(out.to_string_lossy().into_owned()),
    })
    .expect("plan should succeed");
    let placeholder = &initial_plan.groups[0].planned_safe_name;
    let sibling_name = format!("{}FFFF.SAFE", &placeholder[..placeholder.len() - 9]);
    let sibling_dir = out.join(&sibling_name);
    fs::create_dir_all(sibling_dir.join("measurement")).expect("create sibling");
    let sibling_marker = sibling_dir.join("measurement/sibling.tiff");
    fs::write(&sibling_marker, b"sibling-payload").expect("write sibling marker");

    // The pre-scan candidate is an advisory hint only.
    let plan_with_sibling = plan_local_s1_burst_safe(&LocalBurstSafePlanRequest {
        input_dir: bursts.to_string_lossy().into_owned(),
        output_dir: Some(out.to_string_lossy().into_owned()),
    })
    .expect("second plan should succeed");
    assert_eq!(plan_with_sibling.existing_safe_count, 1);
    assert!(plan_with_sibling.groups[0].already_exists);
    assert_eq!(
        plan_with_sibling.groups[0].existing_safe_path.as_deref(),
        Some(sibling_dir.to_string_lossy().as_ref())
    );

    // overwrite_existing = false: the exact target name is free, so the real
    // .SAFE is assembled instead of skipping on the prefix wildcard.
    let first = reconstruct_local_s1_burst_safe(&LocalBurstSafeReconstructRequest {
        input_dir: bursts.to_string_lossy().into_owned(),
        output_dir: Some(out.to_string_lossy().into_owned()),
        overwrite_existing: false,
    })
    .expect("non-overwrite reconstruct should succeed");
    assert_eq!(first.created_safe_dirs.len(), 1);
    assert!(first.skipped_existing.is_empty());
    assert!(first.failed_groups.is_empty());
    let target_name = first.created_safe_dirs[0].safe_name.clone();
    assert_ne!(target_name, sibling_name);
    let target_dir = out.join(&target_name);
    assert!(target_dir.join("manifest.safe").is_file());
    assert_eq!(
        fs::read(&sibling_marker).expect("different-CRC sibling must survive"),
        b"sibling-payload"
    );

    // A second overwrite_existing = false run now hits the EXACT target name and
    // is recorded as skipped there (not against the sibling).
    let second = reconstruct_local_s1_burst_safe(&LocalBurstSafeReconstructRequest {
        input_dir: bursts.to_string_lossy().into_owned(),
        output_dir: Some(out.to_string_lossy().into_owned()),
        overwrite_existing: false,
    })
    .expect("second non-overwrite reconstruct should skip");
    assert!(second.created_safe_dirs.is_empty());
    assert!(second.failed_groups.is_empty());
    assert_eq!(second.skipped_existing.len(), 1);
    assert_eq!(second.skipped_existing[0].safe_name, target_name);
    assert_eq!(
        second.skipped_existing[0].existing_safe_dir,
        target_dir.to_string_lossy()
    );

    // overwrite_existing = true replaces only the exact CRC target.
    let stale_marker = target_dir.join("obsolete-marker.txt");
    fs::write(&stale_marker, b"stale").expect("write stale marker");
    let third = reconstruct_local_s1_burst_safe(&LocalBurstSafeReconstructRequest {
        input_dir: bursts.to_string_lossy().into_owned(),
        output_dir: Some(out.to_string_lossy().into_owned()),
        overwrite_existing: true,
    })
    .expect("overwrite reconstruct should succeed");
    assert_eq!(third.created_safe_dirs.len(), 1);
    assert_eq!(third.created_safe_dirs[0].safe_name, target_name);
    assert!(third.created_safe_dirs[0].overwritten_existing);
    assert!(third.skipped_existing.is_empty());
    assert!(third.failed_groups.is_empty());
    assert!(!stale_marker.exists(), "exact CRC target must be replaced");
    assert_eq!(
        fs::read(&sibling_marker).expect("different-CRC sibling must still survive"),
        b"sibling-payload"
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn multi_group_parallel_reconstruction_is_deterministic() {
    let root = make_temp_dir("local-burst-parallel-16");
    let bursts = root.join("bursts");
    let out_a = root.join("out_a");
    let out_b = root.join("out_b");

    // Create 16 distinct (S1A, mission_data_take_id) groups in reverse order so
    // deterministic sorting by group_key is actively exercised.
    for g in (0..16_u32).rev() {
        let mdtid = 0x050000 + g;
        let orbit = 53_000 + g;
        let day = 1 + g;
        let group_dir = bursts.join(format!("group_{g:02}"));
        for b in 0..2_u32 {
            let rel_id = 100 + b;
            let iso = format!("2025-03-{day:02}T06:00:0{}.000000Z", b * 2);
            let xml = build_synthetic_asf_xml(
                true,
                Platform::S1A,
                "003.71",
                &[(Subswath::IW1, Polarization::VV)],
                orbit,
                mdtid,
                LINES_PER_BURST,
                SAMPLES_PER_BURST,
                0.005,
                RANGE_SAMPLING_RATE,
                -12.5,
                &[(rel_id, &iso, 100.0 + (b as f64) * 2.0)],
                NoiseSchemaKind::Ipf290PlusRangeAzimuth,
                false,
                false,
                "PARALLEL_FIXTURE",
            );
            let stem = format!("g{g:02}_b{b}");
            fs::create_dir_all(&group_dir).expect("create group dir");
            fs::write(group_dir.join(format!("{stem}.xml")), xml).expect("write xml");
            write_synthetic_cint16_tiff(
                &group_dir.join(format!("{stem}.tiff")),
                SAMPLES_PER_BURST,
                LINES_PER_BURST,
                (g * 10 + b) as i16,
            );
        }
    }

    let rep_a = reconstruct_local_s1_burst_safe(&LocalBurstSafeReconstructRequest {
        input_dir: bursts.to_string_lossy().into_owned(),
        output_dir: Some(out_a.to_string_lossy().into_owned()),
        overwrite_existing: false,
    })
    .expect("parallel reconstruct run A");
    let rep_b = reconstruct_local_s1_burst_safe(&LocalBurstSafeReconstructRequest {
        input_dir: bursts.to_string_lossy().into_owned(),
        output_dir: Some(out_b.to_string_lossy().into_owned()),
        overwrite_existing: false,
    })
    .expect("parallel reconstruct run B");

    assert_eq!(rep_a.created_safe_dirs.len(), 16);
    assert_eq!(rep_b.created_safe_dirs.len(), 16);
    assert!(rep_a.failed_groups.is_empty());
    assert!(rep_b.failed_groups.is_empty());
    assert!(rep_a.skipped_existing.is_empty());
    assert!(rep_b.skipped_existing.is_empty());

    let keys_a: Vec<&str> = rep_a
        .created_safe_dirs
        .iter()
        .map(|d| d.group_key.as_str())
        .collect();
    let mut keys_sorted = keys_a.clone();
    keys_sorted.sort();
    assert_eq!(keys_a, keys_sorted, "report must be sorted by group_key");

    let sig_a: Vec<(&str, &str, &str)> = rep_a
        .created_safe_dirs
        .iter()
        .map(|d| {
            (
                d.group_key.as_str(),
                d.safe_name.as_str(),
                d.manifest_md5_hex.as_str(),
            )
        })
        .collect();
    let sig_b: Vec<(&str, &str, &str)> = rep_b
        .created_safe_dirs
        .iter()
        .map(|d| {
            (
                d.group_key.as_str(),
                d.safe_name.as_str(),
                d.manifest_md5_hex.as_str(),
            )
        })
        .collect();
    assert_eq!(sig_a, sig_b, "parallel runs must be 100% deterministic");
    eprintln!(
        "W1-D S1 SAFE parallel benchmark (16 groups): run_a={}ms, run_b={}ms",
        rep_a.elapsed_ms, rep_b.elapsed_ms
    );

    let _ = fs::remove_dir_all(&root);
}
