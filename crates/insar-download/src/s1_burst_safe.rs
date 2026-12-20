//! Post-download Sentinel-1 `SLC-BURST` → ESA `.SAFE` synthesis coordinator.
//!
//! When a Sentinel-1 `SLC-BURST` task opts in (`s1_reconstruct_safe = true`)
//! and every selected burst `.tiff + .xml` pair reaches completion (downloaded
//! or locally reused), this module groups completed pairs by
//! `(platform, mission_data_take_id)`, plans and assembles one atomic `.SAFE`
//! directory per acquisition into the task's `output_root`, independently
//! verifies the result, and persists canonical deliverable & stitch-outcome
//! truth in `TaskStore` (falling back cleanly to raw bursts on any error).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use insar_core::{DownloadOutcome, SnapshotItem, TaskLifecycleStatus};
use insar_s1_safe::{
    assemble_safe_product, parse_asf_burst_xml_file, plan_burst_topology, validate_asset_pairs,
    verify_safe_directory, AssembleOptions, BurstMetadata, PlannerOptions, Platform, S1SafeError,
    XmlBurstSelector,
};
use insar_store::{StoreTaskS1SafeDeliverable, StoreTaskS1SafeDeliverablesRequest, TaskStore};
use serde_json::Value;

/// Outcome of running post-download Sentinel-1 Burst → `.SAFE` synthesis.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct S1BurstSafeSynthesisOutcome {
    pub deliverables: Vec<StoreTaskS1SafeDeliverable>,
    pub fallback_groups: Vec<(String, String)>,
}

/// Checks whether a completed task requested Sentinel-1 `.SAFE` reconstruction
/// and, if not yet synthesized, performs atomic `.SAFE` assembly per
/// `(platform, mission_data_take_id)` group.
pub fn maybe_synthesize_completed_burst_task(
    store: &mut TaskStore,
    task_id: &str,
) -> Result<Option<S1BurstSafeSynthesisOutcome>, String> {
    let Some(task) = store
        .load_task(task_id)
        .map_err(|err| format!("load task '{task_id}': {err}"))?
    else {
        return Ok(None);
    };

    if task.runtime.status != TaskLifecycleStatus::Completed {
        return Ok(None);
    }

    let requested = task
        .snapshot
        .query
        .get("s1_reconstruct_safe")
        .and_then(Value::as_bool)
        == Some(true)
        || task.snapshot.candidates.iter().any(|item| {
            item.metadata
                .get("s1_reconstruct_safe")
                .and_then(Value::as_bool)
                == Some(true)
        });
    if !requested {
        return Ok(None);
    }

    if store
        .has_s1_burst_safe_synthesis_event(task_id)
        .map_err(|err| format!("check S1 SAFE synthesis event for '{task_id}': {err}"))?
    {
        return Ok(None);
    }

    let enforce_esd_min_bursts = task
        .snapshot
        .query
        .get("s1_enforce_esd_min_bursts")
        .and_then(Value::as_bool)
        .unwrap_or_else(|| {
            task.snapshot.candidates.iter().any(|item| {
                item.metadata
                    .get("s1_enforce_esd_min_bursts")
                    .and_then(Value::as_bool)
                    == Some(true)
            })
        });

    let occurred_at = utc_now_rfc3339();
    let download_snapshot = store
        .load_download_snapshot(task_id)
        .map_err(|err| format!("load download snapshot for '{task_id}': {err}"))?;

    let result_by_item: HashMap<&str, &insar_core::DownloadItemResult> = download_snapshot
        .results
        .iter()
        .filter(|res| {
            matches!(
                res.outcome,
                DownloadOutcome::Completed | DownloadOutcome::Skipped
            )
        })
        .map(|res| (res.item_id.as_str(), res))
        .collect();

    let candidate_by_id: HashMap<&str, &SnapshotItem> = task
        .snapshot
        .candidates
        .iter()
        .map(|item| (item.item_id.as_str(), item))
        .collect();

    let pairs = match collect_burst_pairs(
        &task.runtime.selected_item_ids,
        &candidate_by_id,
        &result_by_item,
        &task.snapshot.output_root,
    ) {
        Ok(pairs) if !pairs.is_empty() => pairs,
        Ok(_) => {
            let _ = store.record_multiframe_synthesis_event(
                task_id,
                "s1_burst_safe",
                "fallback_separate",
                Some("all"),
                Some("S1_BURST_SAFE_MISSING_PAIR"),
                &occurred_at,
            );
            return Ok(Some(S1BurstSafeSynthesisOutcome {
                deliverables: Vec::new(),
                fallback_groups: vec![("all".to_owned(), "S1_BURST_SAFE_MISSING_PAIR".to_owned())],
            }));
        }
        Err(code) => {
            let _ = store.record_multiframe_synthesis_event(
                task_id,
                "s1_burst_safe",
                "fallback_separate",
                Some("all"),
                Some(code),
                &occurred_at,
            );
            return Ok(Some(S1BurstSafeSynthesisOutcome {
                deliverables: Vec::new(),
                fallback_groups: vec![("all".to_owned(), code.to_owned())],
            }));
        }
    };

    let mut grouped: BTreeMap<(Platform, u32), Vec<BurstMetadata>> = BTreeMap::new();
    for (source_id_opt, tiff_path, xml_path) in pairs {
        let selector = build_burst_selector(source_id_opt.as_deref(), &tiff_path);
        match parse_asf_burst_xml_file(&xml_path, &tiff_path, &selector) {
            Ok(meta) => {
                grouped
                    .entry((meta.platform, meta.mission_data_take_id))
                    .or_default()
                    .push(meta);
            }
            Err(err) => {
                let code = map_s1_safe_error_code(&err);
                let _ = store.record_multiframe_synthesis_event(
                    task_id,
                    "s1_burst_safe",
                    "fallback_separate",
                    Some("all"),
                    Some(code),
                    &occurred_at,
                );
                return Ok(Some(S1BurstSafeSynthesisOutcome {
                    deliverables: Vec::new(),
                    fallback_groups: vec![("all".to_owned(), code.to_owned())],
                }));
            }
        }
    }

    let planner_options = PlannerOptions {
        enforce_esd_min_bursts,
        ..PlannerOptions::default()
    };
    let assemble_options = AssembleOptions::default();

    let mut deliverables = Vec::new();
    let mut fallback_groups = Vec::new();

    for ((platform, mission_data_take_id), bursts) in grouped {
        let group_key = format!("{}:{mission_data_take_id:06}", platform.as_str());
        let assembly_result = plan_burst_topology(bursts, &planner_options).and_then(|plan| {
            let report =
                assemble_safe_product(&plan, &task.snapshot.output_root, &assemble_options)?;
            verify_safe_directory(&report.safe_dir)?;
            Ok((plan, report))
        });

        match assembly_result {
            Ok((plan, report)) => {
                let mut subswaths = BTreeSet::new();
                let mut polarizations = BTreeSet::new();
                let mut burst_count = 0u64;
                for group in &plan.groups {
                    subswaths.insert(group.group_key.subswath.as_str().to_owned());
                    polarizations.insert(group.group_key.polarization.as_str().to_owned());
                    burst_count = burst_count.saturating_add(group.bursts.len() as u64);
                }
                deliverables.push(StoreTaskS1SafeDeliverable {
                    path: report.safe_dir.to_string_lossy().into_owned(),
                    group_key: group_key.clone(),
                    burst_count: burst_count.max(1),
                    subswaths: subswaths.into_iter().collect(),
                    polarizations: polarizations.into_iter().collect(),
                });
                let _ = store.record_multiframe_synthesis_event(
                    task_id,
                    "s1_burst_safe",
                    "s1_burst_safe_completed",
                    Some(&group_key),
                    None,
                    &occurred_at,
                );
            }
            Err(err) => {
                let code = map_s1_safe_error_code(&err);
                let _ = store.record_multiframe_synthesis_event(
                    task_id,
                    "s1_burst_safe",
                    "fallback_separate",
                    Some(&group_key),
                    Some(code),
                    &occurred_at,
                );
                fallback_groups.push((group_key, code.to_owned()));
            }
        }
    }

    if !deliverables.is_empty() {
        let request = StoreTaskS1SafeDeliverablesRequest {
            task_id: task_id.to_owned(),
            deliverables: deliverables.clone(),
            occurred_at,
        };
        let _ = store.record_task_s1_safe_deliverables(&request);
    }

    Ok(Some(S1BurstSafeSynthesisOutcome {
        deliverables,
        fallback_groups,
    }))
}

type BurstAssetPair = (Option<String>, PathBuf, PathBuf);

fn collect_burst_pairs(
    selected_item_ids: &[String],
    candidate_by_id: &HashMap<&str, &SnapshotItem>,
    result_by_item: &HashMap<&str, &insar_core::DownloadItemResult>,
    output_root: &Path,
) -> Result<Vec<BurstAssetPair>, &'static str> {
    let mut by_source: BTreeMap<String, (Option<PathBuf>, Option<PathBuf>)> = BTreeMap::new();
    let mut ungrouped_paths: Vec<PathBuf> = Vec::new();
    let mut saw_source_grouping = false;

    for item_id in selected_item_ids {
        let Some(candidate) = candidate_by_id.get(item_id.as_str()).copied() else {
            continue;
        };
        let path = resolve_completed_item_path(
            candidate,
            result_by_item.get(item_id.as_str()).copied(),
            output_root,
        );
        let Some(path) = path else {
            return Err("S1_BURST_SAFE_MISSING_PAIR");
        };
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();
        if !matches!(ext.as_str(), "tif" | "tiff" | "xml") {
            continue;
        }
        if let Some(source_id) = candidate
            .metadata
            .get("source_item_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            saw_source_grouping = true;
            let entry = by_source
                .entry(source_id.to_owned())
                .or_insert((None, None));
            if ext == "xml" {
                entry.1 = Some(path);
            } else {
                entry.0 = Some(path);
            }
        } else {
            ungrouped_paths.push(path);
        }
    }

    let mut pairs = Vec::new();
    if saw_source_grouping {
        for (source_id, (tiff_opt, xml_opt)) in by_source {
            match (tiff_opt, xml_opt) {
                (Some(tiff), Some(xml)) => pairs.push((Some(source_id), tiff, xml)),
                _ => return Err("S1_BURST_SAFE_MISSING_PAIR"),
            }
        }
    }

    if !ungrouped_paths.is_empty() {
        let validated =
            validate_asset_pairs(&ungrouped_paths).map_err(|_| "S1_BURST_SAFE_MISSING_PAIR")?;
        for pair in validated {
            pairs.push((None, pair.tiff_path, pair.xml_path));
        }
    }

    Ok(pairs)
}

fn resolve_completed_item_path(
    candidate: &SnapshotItem,
    result: Option<&insar_core::DownloadItemResult>,
    output_root: &Path,
) -> Option<PathBuf> {
    if let Some(res) = result {
        if !res.destination.as_os_str().is_empty() && res.destination.exists() {
            return Some(res.destination.clone());
        }
    }
    for key in ["destination_path", "output_filename", "filename"] {
        if let Some(raw) = candidate
            .metadata
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let p = PathBuf::from(raw);
            let full = if p.is_absolute() {
                p
            } else {
                output_root.join(p)
            };
            if full.exists() {
                return Some(full);
            }
        }
    }
    None
}

fn build_burst_selector(source_id: Option<&str>, tiff_path: &Path) -> XmlBurstSelector {
    if let Some(raw) = source_id {
        if let Ok(sel) = XmlBurstSelector::from_burst_id(raw) {
            return sel;
        }
    }
    if let Some(stem) = tiff_path.file_stem().and_then(|s| s.to_str()) {
        if let Ok(sel) = XmlBurstSelector::from_burst_id(stem) {
            return sel;
        }
    }
    XmlBurstSelector::default()
}

fn map_s1_safe_error_code(err: &S1SafeError) -> &'static str {
    match err {
        S1SafeError::InvalidAssetPair { .. } | S1SafeError::EmptyInput => {
            "S1_BURST_SAFE_MISSING_PAIR"
        }
        S1SafeError::BurstGapDetected { .. }
        | S1SafeError::NonMonotonicAzimuthTime { .. }
        | S1SafeError::DuplicateBurstConflict { .. } => "S1_BURST_SAFE_GAP",
        S1SafeError::OutputAlreadyExists { .. } => "S1_BURST_SAFE_OUTPUT_EXISTS",
        S1SafeError::Xml { .. }
        | S1SafeError::MissingRequiredMetadata { .. }
        | S1SafeError::AmbiguousXmlSelection { .. } => "S1_BURST_SAFE_XML_INVALID",
        S1SafeError::TiffFormat { .. }
        | S1SafeError::UnsupportedTiffCompression { .. }
        | S1SafeError::UnsupportedTiffPredictor { .. }
        | S1SafeError::UnsupportedComplexFormat { .. }
        | S1SafeError::TiffBufferLimitExceeded { .. }
        | S1SafeError::TiffTruncated { .. }
        | S1SafeError::BigTiffRequired { .. }
        | S1SafeError::TiffDimensionMismatch { .. } => "S1_BURST_SAFE_TIFF_INVALID",
        S1SafeError::VerificationFailed { .. } => "S1_BURST_SAFE_VERIFY_FAILED",
        S1SafeError::EsdInsufficientBursts { .. } => "S1_BURST_SAFE_ESD_SINGLE_BURST",
        S1SafeError::Io { .. } => "S1_BURST_SAFE_IO",
        _ => "S1_BURST_SAFE_ASSEMBLY_FAILED",
    }
}

fn utc_now_rfc3339() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    format_unix_seconds_utc(secs)
}

fn format_unix_seconds_utc(total_secs: u64) -> String {
    let days = (total_secs / 86_400) as i64;
    let secs_of_day = total_secs % 86_400;
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;
    let second = secs_of_day % 60;

    // Howard Hinnant's civil-from-days algorithm (UTC, proleptic Gregorian).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}Z")
}
