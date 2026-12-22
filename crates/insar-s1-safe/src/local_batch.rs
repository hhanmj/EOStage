//! Local Sentinel-1 SLC-BURST directory scanner and batch ESA `.SAFE` reconstructor.
//!
//! Supports both EOStage's subfolder burst layout (`<burst_id>/7.tiff` + `7.xml`)
//! and flat sibling-stem layouts (`<burst_name>.tiff` + `<burst_name>.xml`) while
//! strictly ignoring symlinks, existing `*.SAFE` directories, and conflict/partial
//! backup files (`*.eostage-conflict-*`, `*.part`, `*.tmp`).
//!
//! Source Burst `.tiff`/`.xml` files are NEVER modified or deleted.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::assemble::{assemble_safe_product, AssembleOptions};
use crate::error::S1SafeError;
use crate::planner::{
    parse_asf_burst_xml_file, plan_burst_topology, BurstMetadata, PlannerOptions, TopologyPlan,
    XmlBurstSelector,
};
use crate::types::{Platform, Polarization, PolarizationClass, Subswath};

/// Maximum subdirectory recursion depth when scanning a local Burst directory.
/// Depth 0 = `input_dir`, depth 1..=3 = nested subdirectories (e.g. `<task>/<date>/<burst_id>/7.tiff`).
pub const LOCAL_BURST_SCAN_MAX_DEPTH: usize = 3;

static OVERWRITE_STAGING_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Request to scan a local Burst directory and produce a dry-run `.SAFE` reconstruction plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalBurstSafePlanRequest {
    pub input_dir: String,
    #[serde(default)]
    pub output_dir: Option<String>,
}

/// Request to execute batch `.SAFE` reconstruction from a local Burst directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalBurstSafeReconstructRequest {
    pub input_dir: String,
    #[serde(default)]
    pub output_dir: Option<String>,
    #[serde(default)]
    pub overwrite_existing: bool,
}

/// Reason why a discovered file or pair could not participate in a planned `.SAFE` group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalBurstOrphanKind {
    MissingXml,
    MissingTiff,
    DuplicateExtension,
    InvalidBurstXml,
}

/// Diagnostic record for an incomplete, orphan, or unparseable local Burst asset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalBurstOrphanEntry {
    pub path: String,
    pub kind: LocalBurstOrphanKind,
    pub reason: String,
}

/// Dry-run summary for one planned `.SAFE` output directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannedSafeGroupSummary {
    pub group_key: String,
    pub planned_safe_name: String,
    pub platform: String,
    pub mission_data_take_id: u32,
    pub absolute_orbit: u32,
    pub acquisition_date: String,
    pub start_time_utc: String,
    pub stop_time_utc: String,
    pub swaths: Vec<String>,
    pub polarizations: Vec<String>,
    pub burst_count: usize,
    pub esd_ok: bool,
    pub esd_warnings: Vec<String>,
    pub already_exists: bool,
    pub existing_safe_path: Option<String>,
}

/// Diagnostic record for a `(platform, mission_data_take_id)` group that failed topology planning.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailedSafeGroupEntry {
    pub group_key: String,
    pub platform: String,
    pub mission_data_take_id: u32,
    pub burst_count: usize,
    pub error: String,
}

/// Complete dry-run scan and `.SAFE` reconstruction plan report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalBurstSafePlanReport {
    pub input_dir: String,
    pub output_dir: String,
    pub discovered_pair_count: usize,
    pub valid_burst_count: usize,
    pub orphan_files: Vec<LocalBurstOrphanEntry>,
    pub planned_safe_count: usize,
    pub existing_safe_count: usize,
    pub groups: Vec<PlannedSafeGroupSummary>,
    pub planning_errors: Vec<FailedSafeGroupEntry>,
    pub source_files_preserved: bool,
}

/// Summary for one successfully reconstructed and verified `.SAFE` deliverable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReconstructedSafeDeliverable {
    pub group_key: String,
    pub safe_name: String,
    pub safe_dir: String,
    pub platform: String,
    pub mission_data_take_id: u32,
    pub acquisition_date: String,
    pub swaths: Vec<String>,
    pub polarizations: Vec<String>,
    pub burst_count: usize,
    pub stream_count: usize,
    pub manifest_md5_hex: String,
    pub esd_ok: bool,
    pub esd_warnings: Vec<String>,
    pub overwritten_existing: bool,
}

/// Record for a planned `.SAFE` group skipped because the target already exists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedSafeEntry {
    pub group_key: String,
    pub safe_name: String,
    pub existing_safe_dir: String,
    pub reason: String,
}

/// Complete execution report returned after batch local Burst -> `.SAFE` reconstruction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalBurstSafeReconstructReport {
    pub input_dir: String,
    pub output_dir: String,
    pub discovered_pair_count: usize,
    pub orphan_files: Vec<LocalBurstOrphanEntry>,
    pub created_safe_dirs: Vec<ReconstructedSafeDeliverable>,
    pub skipped_existing: Vec<SkippedSafeEntry>,
    pub failed_groups: Vec<FailedSafeGroupEntry>,
    pub elapsed_ms: u64,
    pub source_files_preserved: bool,
}

struct DiscoveredPair {
    tiff_path: PathBuf,
    xml_path: PathBuf,
    stem: String,
    parent_dir: PathBuf,
}

struct PlannedGroupInternal {
    summary: PlannedSafeGroupSummary,
    topology: TopologyPlan,
    existing_safe_path: Option<PathBuf>,
}

struct ScanAndPlanInternal {
    input_dir: PathBuf,
    output_dir: PathBuf,
    discovered_pair_count: usize,
    valid_burst_count: usize,
    orphan_files: Vec<LocalBurstOrphanEntry>,
    groups: Vec<PlannedGroupInternal>,
    planning_errors: Vec<FailedSafeGroupEntry>,
}

/// Scans a local Burst directory (read-only) and plans all `.SAFE` reconstructions.
pub fn plan_local_s1_burst_safe(
    request: &LocalBurstSafePlanRequest,
) -> Result<LocalBurstSafePlanReport, String> {
    let internal = scan_and_plan_internal(&request.input_dir, request.output_dir.as_deref())?;
    let existing_safe_count = internal
        .groups
        .iter()
        .filter(|g| g.summary.already_exists)
        .count();
    Ok(LocalBurstSafePlanReport {
        input_dir: internal.input_dir.to_string_lossy().into_owned(),
        output_dir: internal.output_dir.to_string_lossy().into_owned(),
        discovered_pair_count: internal.discovered_pair_count,
        valid_burst_count: internal.valid_burst_count,
        orphan_files: internal.orphan_files,
        planned_safe_count: internal.groups.len(),
        existing_safe_count,
        groups: internal.groups.into_iter().map(|g| g.summary).collect(),
        planning_errors: internal.planning_errors,
        source_files_preserved: true,
    })
}

/// Executes batch `.SAFE` reconstruction from a local Burst directory.
///
/// Never modifies or deletes source `.tiff`/`.xml` Burst files or `*.eostage-conflict-*` backups.
/// Existing `.SAFE` directories are skipped unless `overwrite_existing` is `true`.
pub fn reconstruct_local_s1_burst_safe(
    request: &LocalBurstSafeReconstructRequest,
) -> Result<LocalBurstSafeReconstructReport, String> {
    let started = Instant::now();
    let internal = scan_and_plan_internal(&request.input_dir, request.output_dir.as_deref())?;

    if !internal.output_dir.exists() {
        fs::create_dir_all(&internal.output_dir).map_err(|err| {
            format!(
                "failed to create output directory '{}': {err}",
                internal.output_dir.display()
            )
        })?;
    } else {
        validate_real_directory(&internal.output_dir, "output_dir")?;
    }

    let mut created_safe_dirs = Vec::new();
    let mut skipped_existing = Vec::new();
    let mut failed_groups = internal.planning_errors;
    let options = AssembleOptions::default();

    for group in internal.groups {
        let summary = group.summary;
        if let Some(existing_dir) = group.existing_safe_path {
            if !request.overwrite_existing {
                skipped_existing.push(SkippedSafeEntry {
                    group_key: summary.group_key,
                    safe_name: summary.planned_safe_name,
                    existing_safe_dir: existing_dir.to_string_lossy().into_owned(),
                    reason: "target .SAFE directory already exists and overwrite_existing is false"
                        .to_string(),
                });
                continue;
            }
            match assemble_with_safe_overwrite(
                &group.topology,
                &internal.output_dir,
                &existing_dir,
                &options,
            ) {
                Ok(report) => {
                    created_safe_dirs.push(ReconstructedSafeDeliverable {
                        group_key: summary.group_key,
                        safe_name: report.safe_dir_name,
                        safe_dir: report.safe_dir.to_string_lossy().into_owned(),
                        platform: summary.platform,
                        mission_data_take_id: summary.mission_data_take_id,
                        acquisition_date: summary.acquisition_date,
                        swaths: summary.swaths,
                        polarizations: summary.polarizations,
                        burst_count: summary.burst_count,
                        stream_count: report.streams.len(),
                        manifest_md5_hex: report.manifest_md5_hex,
                        esd_ok: summary.esd_ok,
                        esd_warnings: summary.esd_warnings,
                        overwritten_existing: true,
                    });
                }
                Err(err) => {
                    failed_groups.push(FailedSafeGroupEntry {
                        group_key: summary.group_key,
                        platform: summary.platform,
                        mission_data_take_id: summary.mission_data_take_id,
                        burst_count: summary.burst_count,
                        error: err,
                    });
                }
            }
            continue;
        }

        match assemble_safe_product(&group.topology, &internal.output_dir, &options) {
            Ok(report) => {
                created_safe_dirs.push(ReconstructedSafeDeliverable {
                    group_key: summary.group_key,
                    safe_name: report.safe_dir_name,
                    safe_dir: report.safe_dir.to_string_lossy().into_owned(),
                    platform: summary.platform,
                    mission_data_take_id: summary.mission_data_take_id,
                    acquisition_date: summary.acquisition_date,
                    swaths: summary.swaths,
                    polarizations: summary.polarizations,
                    burst_count: summary.burst_count,
                    stream_count: report.streams.len(),
                    manifest_md5_hex: report.manifest_md5_hex,
                    esd_ok: summary.esd_ok,
                    esd_warnings: summary.esd_warnings,
                    overwritten_existing: false,
                });
            }
            Err(S1SafeError::OutputAlreadyExists { path }) if !request.overwrite_existing => {
                skipped_existing.push(SkippedSafeEntry {
                    group_key: summary.group_key,
                    safe_name: Path::new(&path)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or(&summary.planned_safe_name)
                        .to_string(),
                    existing_safe_dir: path,
                    reason: "target .SAFE directory already exists and overwrite_existing is false"
                        .to_string(),
                });
            }
            Err(err) => {
                failed_groups.push(FailedSafeGroupEntry {
                    group_key: summary.group_key,
                    platform: summary.platform,
                    mission_data_take_id: summary.mission_data_take_id,
                    burst_count: summary.burst_count,
                    error: err.to_string(),
                });
            }
        }
    }

    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    Ok(LocalBurstSafeReconstructReport {
        input_dir: internal.input_dir.to_string_lossy().into_owned(),
        output_dir: internal.output_dir.to_string_lossy().into_owned(),
        discovered_pair_count: internal.discovered_pair_count,
        orphan_files: internal.orphan_files,
        created_safe_dirs,
        skipped_existing,
        failed_groups,
        elapsed_ms,
        source_files_preserved: true,
    })
}

fn validate_real_directory(path: &Path, label: &str) -> Result<(), String> {
    let meta = fs::symlink_metadata(path)
        .map_err(|err| format!("{label} '{}' is not accessible: {err}", path.display()))?;
    if meta.file_type().is_symlink() {
        return Err(format!(
            "{label} '{}' must be a real directory, not a symlink",
            path.display()
        ));
    }
    if !meta.is_dir() {
        return Err(format!("{label} '{}' is not a directory", path.display()));
    }
    Ok(())
}

fn validate_output_directory_candidate(path: &Path) -> Result<(), String> {
    if path.exists() {
        return validate_real_directory(path, "output_dir");
    }
    for ancestor in path.ancestors().skip(1) {
        if ancestor.as_os_str().is_empty() {
            break;
        }
        if let Ok(meta) = fs::symlink_metadata(ancestor) {
            if meta.file_type().is_symlink() {
                return Err(format!(
                    "output_dir '{}' traverses a symlink ancestor '{}'",
                    path.display(),
                    ancestor.display()
                ));
            }
            if !meta.is_dir() {
                return Err(format!(
                    "output_dir '{}' has non-directory ancestor '{}'",
                    path.display(),
                    ancestor.display()
                ));
            }
            break;
        }
    }
    Ok(())
}

fn should_skip_directory_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.is_empty()
        || lower.starts_with('.')
        || lower.ends_with(".safe")
        || lower.starts_with("tmp-safe-")
        || lower.contains(".eostage-conflict-")
}

fn should_skip_file_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.is_empty()
        || lower.starts_with('.')
        || lower.contains(".eostage-conflict-")
        || lower.ends_with(".part")
        || lower.ends_with(".tmp")
        || lower.ends_with(".bak")
}

fn scan_and_plan_internal(
    raw_input_dir: &str,
    raw_output_dir: Option<&str>,
) -> Result<ScanAndPlanInternal, String> {
    let input_trimmed = raw_input_dir.trim();
    if input_trimmed.is_empty() {
        return Err("input_dir must not be empty".to_string());
    }
    let input_dir = PathBuf::from(input_trimmed);
    validate_real_directory(&input_dir, "input_dir")?;

    let output_dir = match raw_output_dir.map(str::trim).filter(|s| !s.is_empty()) {
        Some(dir) => {
            let candidate = PathBuf::from(dir);
            validate_output_directory_candidate(&candidate)?;
            candidate
        }
        None => input_dir.clone(),
    };

    let (pairs, mut orphan_files) = discover_local_burst_pairs(&input_dir)?;
    let discovered_pair_count = pairs.len();

    let mut by_datatake: BTreeMap<(Platform, u32), Vec<BurstMetadata>> = BTreeMap::new();
    let mut valid_burst_count = 0usize;

    for pair in pairs {
        let selector = infer_xml_selector(&pair.parent_dir, &pair.stem);
        match parse_asf_burst_xml_file(&pair.xml_path, &pair.tiff_path, &selector) {
            Ok(meta) => {
                valid_burst_count += 1;
                by_datatake
                    .entry((meta.platform, meta.mission_data_take_id))
                    .or_default()
                    .push(meta);
            }
            Err(err) => {
                orphan_files.push(LocalBurstOrphanEntry {
                    path: pair.xml_path.to_string_lossy().into_owned(),
                    kind: LocalBurstOrphanKind::InvalidBurstXml,
                    reason: err.to_string(),
                });
            }
        }
    }

    let existing_safe_dirs = list_existing_safe_dirs(&output_dir);
    let planner_options = PlannerOptions::default();
    let mut groups = Vec::new();
    let mut planning_errors = Vec::new();

    for ((platform, mission_data_take_id), members) in by_datatake {
        let group_key = format!("{platform}_{mission_data_take_id:06X}");
        let member_count = members.len();
        match plan_burst_topology(members, &planner_options) {
            Ok(topology) => {
                match summarize_planned_group(
                    &group_key,
                    platform,
                    mission_data_take_id,
                    &topology,
                    &existing_safe_dirs,
                ) {
                    Ok((summary, existing_safe_path)) => {
                        groups.push(PlannedGroupInternal {
                            summary,
                            topology,
                            existing_safe_path,
                        });
                    }
                    Err(err) => {
                        planning_errors.push(FailedSafeGroupEntry {
                            group_key,
                            platform: platform.as_str().to_string(),
                            mission_data_take_id,
                            burst_count: member_count,
                            error: err,
                        });
                    }
                }
            }
            Err(err) => {
                planning_errors.push(FailedSafeGroupEntry {
                    group_key,
                    platform: platform.as_str().to_string(),
                    mission_data_take_id,
                    burst_count: member_count,
                    error: err.to_string(),
                });
            }
        }
    }

    groups.sort_by(|a, b| {
        a.summary
            .acquisition_date
            .cmp(&b.summary.acquisition_date)
            .then_with(|| a.summary.start_time_utc.cmp(&b.summary.start_time_utc))
            .then_with(|| a.summary.group_key.cmp(&b.summary.group_key))
    });

    Ok(ScanAndPlanInternal {
        input_dir,
        output_dir,
        discovered_pair_count,
        valid_burst_count,
        orphan_files,
        groups,
        planning_errors,
    })
}

fn discover_local_burst_pairs(
    input_dir: &Path,
) -> Result<(Vec<DiscoveredPair>, Vec<LocalBurstOrphanEntry>), String> {
    #[derive(Default)]
    struct StemBucket {
        stem: String,
        tiff: Option<PathBuf>,
        xml: Option<PathBuf>,
        extra_tiffs: Vec<PathBuf>,
        extra_xmls: Vec<PathBuf>,
    }

    let mut buckets: BTreeMap<(PathBuf, String), StemBucket> = BTreeMap::new();
    let mut stack: Vec<(PathBuf, usize)> = vec![(input_dir.to_path_buf(), 0)];

    while let Some((current_dir, depth)) = stack.pop() {
        let entries = match fs::read_dir(&current_dir) {
            Ok(read) => read,
            Err(_) => continue,
        };
        let mut children: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        children.sort();

        for path in children {
            let meta = match fs::symlink_metadata(&path) {
                Ok(m) => m,
                Err(_) => continue,
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };

            if meta.is_dir() {
                if depth < LOCAL_BURST_SCAN_MAX_DEPTH && !should_skip_directory_name(file_name) {
                    stack.push((path, depth + 1));
                }
                continue;
            }

            if !meta.is_file() || should_skip_file_name(file_name) {
                continue;
            }

            let Some(ext) = path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_ascii_lowercase())
            else {
                continue;
            };
            if !matches!(ext.as_str(), "tiff" | "tif" | "xml") {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let key = (current_dir.clone(), stem.to_ascii_lowercase());
            let bucket = buckets.entry(key).or_insert_with(|| StemBucket {
                stem: stem.to_string(),
                ..StemBucket::default()
            });

            match ext.as_str() {
                "tiff" | "tif" => {
                    if bucket.tiff.is_none() {
                        bucket.tiff = Some(path);
                    } else {
                        bucket.extra_tiffs.push(path);
                    }
                }
                "xml" => {
                    if bucket.xml.is_none() {
                        bucket.xml = Some(path);
                    } else {
                        bucket.extra_xmls.push(path);
                    }
                }
                _ => {}
            }
        }
    }

    let mut pairs = Vec::new();
    let mut orphans = Vec::new();

    for ((parent_dir, _), bucket) in buckets {
        for dup in bucket.extra_tiffs {
            orphans.push(LocalBurstOrphanEntry {
                path: dup.to_string_lossy().into_owned(),
                kind: LocalBurstOrphanKind::DuplicateExtension,
                reason: format!("duplicate TIFF file for stem '{}'", bucket.stem),
            });
        }
        for dup in bucket.extra_xmls {
            orphans.push(LocalBurstOrphanEntry {
                path: dup.to_string_lossy().into_owned(),
                kind: LocalBurstOrphanKind::DuplicateExtension,
                reason: format!("duplicate XML file for stem '{}'", bucket.stem),
            });
        }

        match (bucket.tiff, bucket.xml) {
            (Some(tiff_path), Some(xml_path)) => {
                pairs.push(DiscoveredPair {
                    tiff_path,
                    xml_path,
                    stem: bucket.stem,
                    parent_dir,
                });
            }
            (Some(tiff_path), None) => {
                orphans.push(LocalBurstOrphanEntry {
                    path: tiff_path.to_string_lossy().into_owned(),
                    kind: LocalBurstOrphanKind::MissingXml,
                    reason: format!("missing paired .xml metadata for '{}'", bucket.stem),
                });
            }
            (None, Some(xml_path)) => {
                orphans.push(LocalBurstOrphanEntry {
                    path: xml_path.to_string_lossy().into_owned(),
                    kind: LocalBurstOrphanKind::MissingTiff,
                    reason: format!(
                        "missing paired .tiff/.tif measurement for '{}'",
                        bucket.stem
                    ),
                });
            }
            (None, None) => {}
        }
    }

    Ok((pairs, orphans))
}

fn infer_xml_selector(parent_dir: &Path, stem: &str) -> XmlBurstSelector {
    if let Ok(sel) = XmlBurstSelector::from_burst_id(stem) {
        return sel;
    }
    if let Some(dir_name) = parent_dir.file_name().and_then(|n| n.to_str()) {
        if let Ok(sel) = XmlBurstSelector::from_burst_id(dir_name) {
            return sel;
        }
    }
    XmlBurstSelector::default()
}

fn list_existing_safe_dirs(output_dir: &Path) -> Vec<(String, PathBuf)> {
    let Ok(read) = fs::read_dir(output_dir) else {
        return Vec::new();
    };
    let mut dirs = Vec::new();
    for entry in read.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            continue;
        }
        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            if name.to_ascii_uppercase().ends_with(".SAFE") {
                dirs.push((name.to_string(), path));
            }
        }
    }
    dirs.sort_by(|a, b| a.0.cmp(&b.0));
    dirs
}

fn summarize_planned_group(
    group_key: &str,
    platform: Platform,
    mission_data_take_id: u32,
    topology: &TopologyPlan,
    existing_safe_dirs: &[(String, PathBuf)],
) -> Result<(PlannedSafeGroupSummary, Option<PathBuf>), String> {
    let mut swaths: BTreeSet<Subswath> = BTreeSet::new();
    let mut polarizations: BTreeSet<Polarization> = BTreeSet::new();
    let mut esd_warnings = Vec::new();
    let mut burst_count = 0usize;
    let mut min_orbit = u32::MAX;
    let mut min_az = None;
    let mut max_az = None;

    for g in &topology.groups {
        swaths.insert(g.group_key.subswath);
        polarizations.insert(g.group_key.polarization);
        if let Some(warn) = &g.esd_warning {
            esd_warnings.push(warn.message.clone());
        }
        burst_count += g.bursts.len();
        for pb in &g.bursts {
            min_orbit = min_orbit.min(pb.metadata.absolute_orbit);
            min_az = Some(match min_az {
                Some(prev) => std::cmp::min(prev, pb.metadata.azimuth_time),
                None => pb.metadata.azimuth_time,
            });
            max_az = Some(match max_az {
                Some(prev) => std::cmp::max(prev, pb.metadata.azimuth_time),
                None => pb.metadata.azimuth_time,
            });
        }
    }

    let start_ts = min_az.ok_or_else(|| "planned group contains no bursts".to_string())?;
    let stop_ts = max_az.ok_or_else(|| "planned group contains no bursts".to_string())?;
    let pol_class = PolarizationClass::from_polarizations(polarizations.iter())
        .map_err(|err| err.to_string())?;

    let prefix = format!("{}_IW_SLC__{}_", platform.as_str(), pol_class.as_str());
    let orbit_mdtid_token = format!("_{min_orbit:06}_{mission_data_take_id:06X}_");
    let existing_match = existing_safe_dirs.iter().find(|(name, _)| {
        let upper = name.to_ascii_uppercase();
        upper.starts_with(&prefix) && upper.contains(&orbit_mdtid_token)
    });

    let planned_safe_name = if let Some((existing_name, _)) = existing_match {
        existing_name.clone()
    } else {
        format!(
            "{}_IW_SLC__{}_{}_{}_{:06}_{:06X}_XXXX.SAFE",
            platform.as_str(),
            pol_class.as_str(),
            start_ts.format_compact_utc(),
            stop_ts.format_compact_utc(),
            min_orbit,
            mission_data_take_id
        )
    };

    let start_iso = start_ts.format_iso_micros();
    let acquisition_date = start_iso.get(..10).unwrap_or(&start_iso).to_string();
    let existing_path = existing_match.map(|(_, p)| p.clone());

    let summary = PlannedSafeGroupSummary {
        group_key: group_key.to_string(),
        planned_safe_name,
        platform: platform.as_str().to_string(),
        mission_data_take_id,
        absolute_orbit: min_orbit,
        acquisition_date,
        start_time_utc: start_iso,
        stop_time_utc: stop_ts.format_iso_micros(),
        swaths: swaths.into_iter().map(|s| s.as_str().to_string()).collect(),
        polarizations: polarizations
            .into_iter()
            .map(|p| p.as_str().to_string())
            .collect(),
        burst_count,
        esd_ok: esd_warnings.is_empty(),
        esd_warnings,
        already_exists: existing_path.is_some(),
        existing_safe_path: existing_path
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned()),
    };

    Ok((summary, existing_path))
}

/// Assembles a verified `.SAFE` inside a sibling staging parent and atomically replaces `existing_dir`
/// only after verification passes. If replacement fails, restores the previous `.SAFE` directory.
fn assemble_with_safe_overwrite(
    plan: &TopologyPlan,
    output_dir: &Path,
    existing_dir: &Path,
    options: &AssembleOptions,
) -> Result<crate::assemble::AssembleReport, String> {
    validate_real_directory(existing_dir, "existing .SAFE directory")?;
    let existing_name = existing_dir
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| "invalid existing .SAFE directory name".to_string())?;
    if !existing_name.to_ascii_uppercase().ends_with(".SAFE") {
        return Err(format!(
            "refusing to overwrite non-.SAFE directory '{}'",
            existing_dir.display()
        ));
    }

    let seq = OVERWRITE_STAGING_COUNTER.fetch_add(1, Ordering::Relaxed);
    let staging_parent =
        output_dir.join(format!(".tmp-safe-overwrite-{}-{seq}", std::process::id()));
    fs::create_dir(&staging_parent).map_err(|err| {
        format!(
            "failed to create overwrite staging directory '{}': {err}",
            staging_parent.display()
        )
    })?;

    let staged_report = match assemble_safe_product(plan, &staging_parent, options) {
        Ok(report) => report,
        Err(err) => {
            let _ = fs::remove_dir_all(&staging_parent);
            return Err(err.to_string());
        }
    };

    let final_safe_dir = output_dir.join(&staged_report.safe_dir_name);
    let backup_dir = staging_parent.join(".previous-safe-backup");

    if let Err(err) = fs::rename(existing_dir, &backup_dir) {
        let _ = fs::remove_dir_all(&staging_parent);
        return Err(format!(
            "failed to stage existing .SAFE backup '{}': {err}",
            existing_dir.display()
        ));
    }

    if let Err(err) = fs::rename(&staged_report.safe_dir, &final_safe_dir) {
        let _ = fs::rename(&backup_dir, existing_dir);
        let _ = fs::remove_dir_all(&staging_parent);
        return Err(format!(
            "failed to publish overwritten .SAFE '{}': {err}",
            final_safe_dir.display()
        ));
    }

    let _ = fs::remove_dir_all(&staging_parent);
    let mut final_report = staged_report;
    final_report.safe_dir = final_safe_dir;
    Ok(final_report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tiff_io::{
        default_wgs84_geo_double_params, default_wgs84_geo_key_directory, MeasurementTiffSpec,
        MeasurementTiffWriter, DEFAULT_GEO_ASCII_PARAMS,
    };

    static LOCAL_BATCH_TEST_SEQ: AtomicU64 = AtomicU64::new(1);

    fn temp_test_dir(tag: &str) -> PathBuf {
        let seq = LOCAL_BATCH_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "eostage-s1-local-batch-{tag}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    fn write_synthetic_cint16_tiff(path: &Path, width: u32, height: u32, fill: (i16, i16)) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create tiff parent");
        }
        let spec = MeasurementTiffSpec {
            width,
            height,
            rows_per_strip: height,
            image_description: Some("Sentinel-1A IW SLC L1".to_string()),
            software: "EOStage test".to_string(),
            date_time: Some("2024:01:10 11:15:20".to_string()),
            model_tiepoints: Some(vec![0.0, 0.0, 0.0, 100.0, 30.0, 0.0]),
            geo_key_directory: Some(default_wgs84_geo_key_directory()),
            geo_double_params: Some(default_wgs84_geo_double_params()),
            geo_ascii_params: Some(DEFAULT_GEO_ASCII_PARAMS.to_string()),
        };
        let mut writer = MeasurementTiffWriter::create(path, &spec).expect("create tiff");
        let mut row = Vec::with_capacity((width as usize) * 4);
        for _ in 0..width {
            row.extend_from_slice(&fill.0.to_le_bytes());
            row.extend_from_slice(&fill.1.to_le_bytes());
        }
        for _ in 0..height {
            writer.write_row(&row).expect("write tiff row");
        }
        writer.finish().expect("finish tiff");
    }

    #[allow(clippy::too_many_arguments)]
    fn write_synthetic_burst_xml(
        path: &Path,
        platform: &str,
        swath: &str,
        pol: &str,
        orbit: u32,
        mdtid: u32,
        rel_burst_id: u32,
        az_time: &str,
        anx_time: f64,
        width: u32,
        height: u32,
    ) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create xml parent");
        }
        let valid_first = vec!["0"; height as usize].join(" ");
        let valid_last = vec![(width - 1).to_string(); height as usize].join(" ");
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<burst>
  <manifest>
    <metadataSection>
      <metadataObject ID="processing">
        <metadataWrap><xmlData>
          <safe:processing>
            <safe:facility>
              <safe:software name="Sentinel-1 IPF" version="003.71"/>
            </safe:facility>
          </safe:processing>
        </xmlData></metadataWrap>
      </metadataObject>
    </metadataSection>
  </manifest>
  <product>
    <adsHeader>
      <missionId>{platform}</missionId>
      <productType>SLC</productType>
      <polarisation>{pol}</polarisation>
      <mode>IW</mode>
      <swath>{swath}</swath>
      <startTime>{az_time}</startTime>
      <stopTime>{az_time}</stopTime>
      <absoluteOrbitNumber>{orbit}</absoluteOrbitNumber>
      <missionDataTakeId>{mdtid}</missionDataTakeId>
      <imageNumber>001</imageNumber>
    </adsHeader>
    <generalAnnotation>
      <productInformation>
        <pass>Ascending</pass>
        <rangeSamplingRate>6.434523812571429e+07</rangeSamplingRate>
        <platformHeading>-1.250000000000000e+01</platformHeading>
      </productInformation>
      <orbitList count="1">
        <orbit><time>{az_time}</time></orbit>
      </orbitList>
      <attitudeList count="1">
        <attitude><time>{az_time}</time></attitude>
      </attitudeList>
    </generalAnnotation>
    <imageAnnotation>
      <imageInformation>
        <productFirstLineUtcTime>{az_time}</productFirstLineUtcTime>
        <productLastLineUtcTime>{az_time}</productLastLineUtcTime>
        <ascendingNodeTime>2024-01-10T11:00:00.000000</ascendingNodeTime>
        <slantRangeTime>5.500000000000000e-03</slantRangeTime>
        <azimuthTimeInterval>2.055556299999998e-03</azimuthTimeInterval>
        <numberOfSamples>{width}</numberOfSamples>
        <numberOfLines>{height}</numberOfLines>
        <sliceProductFlag>false</sliceProductFlag>
      </imageInformation>
    </imageAnnotation>
    <swathTiming>
      <linesPerBurst>{height}</linesPerBurst>
      <samplesPerBurst>{width}</samplesPerBurst>
      <burstList count="1">
        <burst>
          <azimuthTime>{az_time}</azimuthTime>
          <azimuthAnxTime>{anx_time:.6}</azimuthAnxTime>
          <byteOffset>0</byteOffset>
          <burstId absolute="100{rel_burst_id}">{rel_burst_id}</burstId>
          <firstValidSample count="{height}">{valid_first}</firstValidSample>
          <lastValidSample count="{height}">{valid_last}</lastValidSample>
        </burst>
      </burstList>
    </swathTiming>
    <geolocationGrid>
      <geolocationGridPointList count="4">
        <geolocationGridPoint>
          <azimuthTime>{az_time}</azimuthTime>
          <slantRangeTime>5.500000000000000e-03</slantRangeTime>
          <line>0</line><pixel>0</pixel>
          <latitude>30.0</latitude><longitude>100.0</longitude><height>100.0</height>
        </geolocationGridPoint>
        <geolocationGridPoint>
          <azimuthTime>{az_time}</azimuthTime>
          <slantRangeTime>5.500100000000000e-03</slantRangeTime>
          <line>0</line><pixel>{last_px}</pixel>
          <latitude>30.0</latitude><longitude>100.5</longitude><height>100.0</height>
        </geolocationGridPoint>
        <geolocationGridPoint>
          <azimuthTime>{az_time}</azimuthTime>
          <slantRangeTime>5.500000000000000e-03</slantRangeTime>
          <line>{height}</line><pixel>0</pixel>
          <latitude>30.2</latitude><longitude>100.0</longitude><height>100.0</height>
        </geolocationGridPoint>
        <geolocationGridPoint>
          <azimuthTime>{az_time}</azimuthTime>
          <slantRangeTime>5.500100000000000e-03</slantRangeTime>
          <line>{height}</line><pixel>{last_px}</pixel>
          <latitude>30.2</latitude><longitude>100.5</longitude><height>100.0</height>
        </geolocationGridPoint>
      </geolocationGridPointList>
    </geolocationGrid>
  </product>
  <calibration>
    <adsHeader>
      <missionId>{platform}</missionId>
      <productType>SLC</productType>
      <polarisation>{pol}</polarisation>
      <mode>IW</mode>
      <swath>{swath}</swath>
      <startTime>{az_time}</startTime>
      <stopTime>{az_time}</stopTime>
      <absoluteOrbitNumber>{orbit}</absoluteOrbitNumber>
      <missionDataTakeId>{mdtid}</missionDataTakeId>
      <imageNumber>001</imageNumber>
    </adsHeader>
    <calibrationVectorList count="2">
      <calibrationVector>
        <azimuthTime>{az_time}</azimuthTime>
        <line>0</line>
        <pixel count="2">0 {last_px}</pixel>
        <sigmaNought count="2">1.0 1.0</sigmaNought>
        <betaNought count="2">1.0 1.0</betaNought>
        <gamma count="2">1.0 1.0</gamma>
        <dn count="2">1.0 1.0</dn>
      </calibrationVector>
      <calibrationVector>
        <azimuthTime>{az_time}</azimuthTime>
        <line>{height}</line>
        <pixel count="2">0 {last_px}</pixel>
        <sigmaNought count="2">1.0 1.0</sigmaNought>
        <betaNought count="2">1.0 1.0</betaNought>
        <gamma count="2">1.0 1.0</gamma>
        <dn count="2">1.0 1.0</dn>
      </calibrationVector>
    </calibrationVectorList>
  </calibration>
  <noise>
    <adsHeader>
      <missionId>{platform}</missionId>
      <productType>SLC</productType>
      <polarisation>{pol}</polarisation>
      <mode>IW</mode>
      <swath>{swath}</swath>
      <startTime>{az_time}</startTime>
      <stopTime>{az_time}</stopTime>
      <absoluteOrbitNumber>{orbit}</absoluteOrbitNumber>
      <missionDataTakeId>{mdtid}</missionDataTakeId>
      <imageNumber>001</imageNumber>
    </adsHeader>
    <noiseRangeVectorList count="2">
      <noiseRangeVector>
        <azimuthTime>{az_time}</azimuthTime>
        <line>0</line>
        <pixel count="2">0 {last_px}</pixel>
        <noiseRangeLut count="2">1.0 1.0</noiseRangeLut>
      </noiseRangeVector>
      <noiseRangeVector>
        <azimuthTime>{az_time}</azimuthTime>
        <line>{height}</line>
        <pixel count="2">0 {last_px}</pixel>
        <noiseRangeLut count="2">1.0 1.0</noiseRangeLut>
      </noiseRangeVector>
    </noiseRangeVectorList>
  </noise>
</burst>
"#,
            last_px = width - 1
        );
        fs::write(path, xml).expect("write synthetic burst xml");
    }

    #[test]
    fn nested_eostage_layout_plans_and_reconstructs_without_touching_sources_or_conflicts() {
        let root = temp_test_dir("nested");
        let b1 = root.join("S1_053831_IW2_20240110T111520_VV_4066-BURST");
        let b2 = root.join("S1_053832_IW2_20240110T111522_VV_4067-BURST");

        write_synthetic_cint16_tiff(&b1.join("7.tiff"), 8, 4, (10, -5));
        write_synthetic_burst_xml(
            &b1.join("7.xml"),
            "S1A",
            "IW2",
            "VV",
            52001,
            0x04A1B2,
            53831,
            "2024-01-10T11:15:20.000000",
            920.0,
            8,
            4,
        );
        write_synthetic_cint16_tiff(&b2.join("8.tiff"), 8, 4, (12, -3));
        write_synthetic_burst_xml(
            &b2.join("8.xml"),
            "S1A",
            "IW2",
            "VV",
            52001,
            0x04A1B2,
            53832,
            "2024-01-10T11:15:22.758000",
            922.758,
            8,
            4,
        );

        // Conflict backup + partial file + pre-existing unrelated SAFE dir must all be ignored and untouched!
        let conflict_file = b1.join("7.tiff.eostage-conflict-20240110");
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
        assert_eq!(plan.planned_safe_count, 1);
        assert_eq!(plan.existing_safe_count, 0);
        assert!(plan.groups[0].esd_ok);
        assert_eq!(plan.groups[0].swaths, vec!["IW2"]);
        assert_eq!(plan.groups[0].polarizations, vec!["VV"]);
        assert_eq!(plan.groups[0].burst_count, 2);
        assert!(plan.source_files_preserved);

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
        assert!(Path::new(&exec1.created_safe_dirs[0].safe_dir).is_dir());

        // Source files and conflict backups must remain completely intact!
        assert!(b1.join("7.tiff").is_file());
        assert!(b1.join("7.xml").is_file());
        assert_eq!(fs::read(&conflict_file).unwrap(), b"keep-conflict-backup");
        assert!(part_file.is_file());

        // Re-running with overwrite_existing=false must skip existing .SAFE safely.
        let plan2 = plan_local_s1_burst_safe(&LocalBurstSafePlanRequest {
            input_dir: root.to_string_lossy().into_owned(),
            output_dir: None,
        })
        .expect("second plan should succeed");
        assert_eq!(plan2.existing_safe_count, 1);
        assert!(plan2.groups[0].already_exists);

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
        let root = temp_test_dir("flat-orphans");
        let out = root.join("safe_out");

        let stem1 = "S1_053831_IW1_20240110T111520_VV_4066-BURST";
        let stem2 = "S1_053832_IW1_20240110T111522_VV_4067-BURST";
        write_synthetic_cint16_tiff(&root.join(format!("{stem1}.tif")), 8, 4, (5, 2));
        write_synthetic_burst_xml(
            &root.join(format!("{stem1}.xml")),
            "S1A",
            "IW1",
            "VV",
            52002,
            0x04A1B3,
            53831,
            "2024-01-10T11:15:20.000000",
            920.0,
            8,
            4,
        );
        write_synthetic_cint16_tiff(&root.join(format!("{stem2}.tiff")), 8, 4, (6, 3));
        write_synthetic_burst_xml(
            &root.join(format!("{stem2}.xml")),
            "S1A",
            "IW1",
            "VV",
            52002,
            0x04A1B3,
            53832,
            "2024-01-10T11:15:22.758000",
            922.758,
            8,
            4,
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
}
