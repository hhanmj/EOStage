//! Post-download Sentinel-1 `SLC-BURST` → ESA `.SAFE` synthesis coordinator.
//!
//! When a Sentinel-1 `SLC-BURST` task opts in (`s1_reconstruct_safe = true`)
//! and every selected burst `.tiff + .xml` pair reaches completion (downloaded
//! or locally reused), this module extracts immutable synthesis inputs under a
//! brief `TaskStore` lock, runs XML parsing, topology planning, atomic `.SAFE`
//! assembly, and independent verification completely outside the Store lock
//! (with shutdown/cancellation checks before starting and between each
//! `(platform, mission_data_take_id)` group), and re-acquires `TaskStore`
//! briefly at the end to persist canonical deliverable & stitch-outcome truth
//! (falling back cleanly to raw bursts on any error).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use insar_core::{DownloadOutcome, SnapshotItem, TaskLifecycleStatus};
use insar_s1_safe::{
    assemble_safe_product, parse_asf_burst_xml_file, plan_burst_topology, validate_asset_pairs,
    verify_safe_directory, AssembleOptions, BurstMetadata, PlannerOptions, Platform, Polarization,
    S1SafeError, Subswath, XmlBurstSelector,
};
use insar_store::{StoreTaskS1SafeDeliverable, StoreTaskS1SafeDeliverablesRequest, TaskStore};
use serde_json::{Map, Value};

const ASF_SLC_BURST_PREFIX: &str = "ASF::SLC-BURST::";

/// Outcome of running post-download Sentinel-1 Burst → `.SAFE` synthesis.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct S1BurstSafeSynthesisOutcome {
    pub deliverables: Vec<StoreTaskS1SafeDeliverable>,
    pub fallback_groups: Vec<(String, String)>,
}

/// Immutable per-burst input extracted under a brief `TaskStore` lock before
/// dropping the lock and running heavy XML/TIFF `.SAFE` synthesis off-lock.
#[derive(Debug, Clone)]
pub struct BurstAssetPairInput {
    pub source_item_id: Option<String>,
    pub metadata: Map<String, Value>,
    pub tiff_path: PathBuf,
    pub xml_path: PathBuf,
}

/// Immutable synthesis inputs extracted under a brief `TaskStore` lock.
#[derive(Debug, Clone)]
pub struct PreparedS1BurstSafeSynthesis {
    pub task_id: String,
    pub output_root: PathBuf,
    pub enforce_esd_min_bursts: bool,
    pub pairs: Vec<BurstAssetPairInput>,
    pub preflight_fallback_code: Option<&'static str>,
}

#[derive(Debug, Clone)]
struct PendingSynthesisEvent {
    status: &'static str,
    group_key: String,
    static_code: Option<&'static str>,
}

/// Completed off-lock synthesis result ready to be committed under a brief
/// `TaskStore` lock.
#[derive(Debug, Clone)]
pub struct CompletedS1BurstSafeSynthesis {
    pub task_id: String,
    pub occurred_at: String,
    events: Vec<PendingSynthesisEvent>,
    pub outcome: S1BurstSafeSynthesisOutcome,
}

/// Strips any leading `"ASF::SLC-BURST::"` prefix case-insensitively.
pub fn strip_asf_burst_prefix(raw: &str) -> &str {
    let trimmed = raw.trim();
    let prefix_len = ASF_SLC_BURST_PREFIX.len();
    if trimmed
        .get(..prefix_len)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(ASF_SLC_BURST_PREFIX))
    {
        trimmed[prefix_len..].trim()
    } else {
        trimmed
    }
}

/// Stage A (runs under a brief `TaskStore` lock): checks whether `task_id` is a
/// completed Sentinel-1 `SLC-BURST` task requesting `.SAFE` reconstruction that
/// has not yet recorded a terminal synthesis event, and extracts immutable
/// synthesis inputs so the caller can immediately drop `store.lock()`.
pub fn prepare_s1_burst_safe_synthesis(
    store: &TaskStore,
    task_id: &str,
) -> Result<Option<PreparedS1BurstSafeSynthesis>, String> {
    if store
        .is_task_tombstoned(task_id)
        .map_err(|err| format!("check tombstone for '{task_id}': {err}"))?
    {
        return Ok(None);
    }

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

    let (pairs, preflight_fallback_code) = match collect_burst_pairs(
        &task.runtime.selected_item_ids,
        &candidate_by_id,
        &result_by_item,
        &task.snapshot.output_root,
    ) {
        Ok(pairs) if !pairs.is_empty() => (pairs, None),
        Ok(_) => (Vec::new(), Some("S1_BURST_SAFE_MISSING_PAIR")),
        Err(code) => (Vec::new(), Some(code)),
    };

    Ok(Some(PreparedS1BurstSafeSynthesis {
        task_id: task_id.to_owned(),
        output_root: task.snapshot.output_root,
        enforce_esd_min_bursts,
        pairs,
        preflight_fallback_code,
    }))
}

/// Stage B (runs completely OUTSIDE `store.lock()`): parses burst XMLs, plans
/// topology, assembles atomic `.SAFE` directories per
/// `(platform, mission_data_take_id)` group, and verifies each output.
///
/// Calls `should_abort()` BEFORE starting, before each XML parse, and between
/// every `(platform, mission_data_take_id)` group; returns `None` immediately
/// when aborted (shutdown or task cancellation/tombstone) without committing.
pub fn execute_s1_burst_safe_synthesis<F>(
    prepared: &PreparedS1BurstSafeSynthesis,
    should_abort: F,
) -> Option<CompletedS1BurstSafeSynthesis>
where
    F: Fn() -> bool,
{
    if should_abort() {
        return None;
    }

    let occurred_at = utc_now_rfc3339();
    if let Some(code) = prepared.preflight_fallback_code {
        return Some(CompletedS1BurstSafeSynthesis {
            task_id: prepared.task_id.clone(),
            occurred_at,
            events: vec![PendingSynthesisEvent {
                status: "fallback_separate",
                group_key: "all".to_owned(),
                static_code: Some(code),
            }],
            outcome: S1BurstSafeSynthesisOutcome {
                deliverables: Vec::new(),
                fallback_groups: vec![("all".to_owned(), code.to_owned())],
            },
        });
    }

    let mut grouped: BTreeMap<(Option<String>, Platform, u32), Vec<BurstMetadata>> =
        BTreeMap::new();
    for pair in &prepared.pairs {
        if should_abort() {
            return None;
        }
        let track_subdir = match pair
            .metadata
            .get(insar_core::S1_TRACK_SUBDIR_KEY)
            .and_then(Value::as_str)
        {
            Some(sub) => {
                if !insar_core::is_valid_s1_track_subdir(sub) {
                    return Some(CompletedS1BurstSafeSynthesis {
                        task_id: prepared.task_id.clone(),
                        occurred_at,
                        events: vec![PendingSynthesisEvent {
                            status: "fallback_separate",
                            group_key: "all".to_owned(),
                            static_code: Some("S1_BURST_SAFE_IO"),
                        }],
                        outcome: S1BurstSafeSynthesisOutcome {
                            deliverables: Vec::new(),
                            fallback_groups: vec![(
                                "all".to_owned(),
                                "S1_BURST_SAFE_IO".to_owned(),
                            )],
                        },
                    });
                }
                Some(sub.to_owned())
            }
            None => None,
        };
        let selector = build_burst_selector(
            pair.source_item_id.as_deref(),
            &pair.metadata,
            &pair.tiff_path,
        );
        match parse_asf_burst_xml_file(&pair.xml_path, &pair.tiff_path, &selector) {
            Ok(meta) => {
                grouped
                    .entry((track_subdir, meta.platform, meta.mission_data_take_id))
                    .or_default()
                    .push(meta);
            }
            Err(err) => {
                let code = map_s1_safe_error_code(&err);
                return Some(CompletedS1BurstSafeSynthesis {
                    task_id: prepared.task_id.clone(),
                    occurred_at,
                    events: vec![PendingSynthesisEvent {
                        status: "fallback_separate",
                        group_key: "all".to_owned(),
                        static_code: Some(code),
                    }],
                    outcome: S1BurstSafeSynthesisOutcome {
                        deliverables: Vec::new(),
                        fallback_groups: vec![("all".to_owned(), code.to_owned())],
                    },
                });
            }
        }
    }

    let planner_options = PlannerOptions {
        enforce_esd_min_bursts: prepared.enforce_esd_min_bursts,
        ..PlannerOptions::default()
    };
    let assemble_options = AssembleOptions::default();

    let mut deliverables = Vec::new();
    let mut fallback_groups = Vec::new();
    let mut events = Vec::new();

    for ((track_subdir, platform, mission_data_take_id), bursts) in grouped {
        if should_abort() {
            return None;
        }
        let group_key = match track_subdir.as_deref() {
            Some(sub) => format!("{sub}:{}:{mission_data_take_id:06}", platform.as_str()),
            None => format!("{}:{mission_data_take_id:06}", platform.as_str()),
        };
        let target_output_root = match track_subdir.as_deref() {
            Some(sub) => prepared.output_root.join(sub),
            None => prepared.output_root.clone(),
        };
        let assembly_result = plan_burst_topology(bursts, &planner_options).and_then(|plan| {
            if track_subdir.is_some() {
                std::fs::create_dir_all(&target_output_root).map_err(|source| S1SafeError::Io {
                    context: format!(
                        "create S1 track subdirectory {}",
                        target_output_root.display()
                    ),
                    source,
                })?;
            }
            let safe_dir =
                match assemble_safe_product(&plan, &target_output_root, &assemble_options) {
                    Ok(report) => {
                        verify_safe_directory(&report.safe_dir)?;
                        report.safe_dir
                    }
                    Err(S1SafeError::OutputAlreadyExists { path }) => {
                        // Recovery after a shutdown/crash that occurred after an
                        // atomic `.SAFE` publish but before Store commit: verify
                        // the existing directory on disk fail-closed before
                        // accepting it as the canonical deliverable.
                        let existing_dir = PathBuf::from(&path);
                        let is_real_dir = std::fs::symlink_metadata(&existing_dir)
                            .map(|meta| meta.file_type().is_dir())
                            .unwrap_or(false);
                        if !is_real_dir {
                            return Err(S1SafeError::VerificationFailed {
                                reason: format!(
                                "pre-existing SAFE output path is not a regular directory: {path}"
                            ),
                            });
                        }
                        verify_safe_directory(&existing_dir)?;
                        existing_dir
                    }
                    Err(err) => return Err(err),
                };
            Ok((plan, safe_dir))
        });

        match assembly_result {
            Ok((plan, safe_dir)) => {
                let mut subswaths = BTreeSet::new();
                let mut polarizations = BTreeSet::new();
                let mut burst_count = 0u64;
                for group in &plan.groups {
                    subswaths.insert(group.group_key.subswath.as_str().to_owned());
                    polarizations.insert(group.group_key.polarization.as_str().to_owned());
                    burst_count = burst_count.saturating_add(group.bursts.len() as u64);
                }
                deliverables.push(StoreTaskS1SafeDeliverable {
                    path: safe_dir.to_string_lossy().into_owned(),
                    group_key: group_key.clone(),
                    burst_count: burst_count.max(1),
                    subswaths: subswaths.into_iter().collect(),
                    polarizations: polarizations.into_iter().collect(),
                });
                events.push(PendingSynthesisEvent {
                    status: "s1_burst_safe_completed",
                    group_key,
                    static_code: None,
                });
            }
            Err(err) => {
                let code = map_s1_safe_error_code(&err);
                events.push(PendingSynthesisEvent {
                    status: "fallback_separate",
                    group_key: group_key.clone(),
                    static_code: Some(code),
                });
                fallback_groups.push((group_key, code.to_owned()));
            }
        }
    }

    Some(CompletedS1BurstSafeSynthesis {
        task_id: prepared.task_id.clone(),
        occurred_at,
        events,
        outcome: S1BurstSafeSynthesisOutcome {
            deliverables,
            fallback_groups,
        },
    })
}

/// Stage C (runs under a brief `TaskStore` lock): re-verifies the task is still
/// `Completed`, not cancelled/tombstoned, and still lacks a terminal synthesis
/// event, then commits synthesis events, `.SAFE` deliverables, and refreshed
/// `card_summary`.
pub fn commit_s1_burst_safe_synthesis(
    store: &mut TaskStore,
    completed: CompletedS1BurstSafeSynthesis,
) -> Result<Option<S1BurstSafeSynthesisOutcome>, String> {
    let task_id = completed.task_id.as_str();
    if store
        .is_task_tombstoned(task_id)
        .map_err(|err| format!("check tombstone for '{task_id}': {err}"))?
    {
        return Ok(None);
    }

    let Some(runtime) = store
        .load_scheduler_control_runtime(task_id)
        .map_err(|err| format!("load runtime for '{task_id}': {err}"))?
    else {
        return Ok(None);
    };
    if runtime.status != TaskLifecycleStatus::Completed {
        return Ok(None);
    }

    if store
        .has_s1_burst_safe_synthesis_event(task_id)
        .map_err(|err| format!("check S1 SAFE synthesis event for '{task_id}': {err}"))?
    {
        return Ok(None);
    }

    if !completed.outcome.deliverables.is_empty() {
        let request = StoreTaskS1SafeDeliverablesRequest {
            task_id: task_id.to_owned(),
            deliverables: completed.outcome.deliverables.clone(),
            occurred_at: completed.occurred_at.clone(),
        };
        store
            .record_task_s1_safe_deliverables(&request)
            .map_err(|err| format!("record S1 SAFE deliverables for '{task_id}': {err}"))?;
    }

    for event in &completed.events {
        store
            .record_multiframe_synthesis_event(
                task_id,
                "s1_burst_safe",
                event.status,
                Some(&event.group_key),
                event.static_code,
                &completed.occurred_at,
            )
            .map_err(|err| format!("record S1 SAFE synthesis event for '{task_id}': {err}"))?;
    }

    Ok(Some(completed.outcome))
}

/// Runs prepared `.SAFE` synthesis completely outside `store.lock()`, checking
/// `stopping` and task cancellation/tombstone before starting and between each
/// `(platform, mission_data_take_id)` group, and briefly re-acquires
/// `store.lock()` only at the end to commit results.
pub fn run_prepared_synthesis_off_lock(
    store: &Arc<Mutex<TaskStore>>,
    prepared: PreparedS1BurstSafeSynthesis,
    stopping: &AtomicBool,
    in_flight: &Mutex<HashSet<String>>,
) -> Result<Option<S1BurstSafeSynthesisOutcome>, String> {
    struct InFlightGuard<'a> {
        task_id: String,
        in_flight: &'a Mutex<HashSet<String>>,
    }
    impl Drop for InFlightGuard<'_> {
        fn drop(&mut self) {
            if let Ok(mut guard) = self.in_flight.lock() {
                guard.remove(&self.task_id);
            }
        }
    }

    let _guard = InFlightGuard {
        task_id: prepared.task_id.clone(),
        in_flight,
    };

    let task_id_for_check = prepared.task_id.clone();
    let should_abort = || {
        if stopping.load(Ordering::SeqCst) {
            return true;
        }
        let Ok(store_guard) = store.lock() else {
            return true;
        };
        if store_guard
            .is_task_tombstoned(&task_id_for_check)
            .unwrap_or(true)
        {
            return true;
        }
        match store_guard.load_scheduler_control_runtime(&task_id_for_check) {
            Ok(Some(rt)) => rt.status != TaskLifecycleStatus::Completed,
            _ => true,
        }
    };

    let Some(completed) = execute_s1_burst_safe_synthesis(&prepared, should_abort) else {
        return Ok(None);
    };

    if stopping.load(Ordering::SeqCst) {
        return Ok(None);
    }

    let mut store_guard = store
        .lock()
        .map_err(|_| "store mutex poisoned during S1 SAFE commit".to_owned())?;
    commit_s1_burst_safe_synthesis(&mut store_guard, completed)
}

/// Synchronous convenience entry point for direct unit/integration tests that
/// already hold `&mut TaskStore`.
pub fn maybe_synthesize_completed_burst_task(
    store: &mut TaskStore,
    task_id: &str,
) -> Result<Option<S1BurstSafeSynthesisOutcome>, String> {
    let Some(prepared) = prepare_s1_burst_safe_synthesis(store, task_id)? else {
        return Ok(None);
    };
    let Some(completed) = execute_s1_burst_safe_synthesis(&prepared, || false) else {
        return Ok(None);
    };
    commit_s1_burst_safe_synthesis(store, completed)
}

fn collect_burst_pairs(
    selected_item_ids: &[String],
    candidate_by_id: &HashMap<&str, &SnapshotItem>,
    result_by_item: &HashMap<&str, &insar_core::DownloadItemResult>,
    output_root: &Path,
) -> Result<Vec<BurstAssetPairInput>, &'static str> {
    struct SourcePairBuilder {
        tiff: Option<PathBuf>,
        xml: Option<PathBuf>,
        tiff_meta: Option<Map<String, Value>>,
        xml_meta: Option<Map<String, Value>>,
    }

    let mut by_source: BTreeMap<String, SourcePairBuilder> = BTreeMap::new();
    let mut ungrouped_paths: Vec<PathBuf> = Vec::new();
    let mut ungrouped_meta_by_path: HashMap<PathBuf, Map<String, Value>> = HashMap::new();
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
            let entry =
                by_source
                    .entry(source_id.to_owned())
                    .or_insert_with(|| SourcePairBuilder {
                        tiff: None,
                        xml: None,
                        tiff_meta: None,
                        xml_meta: None,
                    });
            if ext == "xml" {
                entry.xml = Some(path);
                entry.xml_meta = Some(candidate.metadata.clone());
            } else {
                entry.tiff = Some(path);
                entry.tiff_meta = Some(candidate.metadata.clone());
            }
        } else {
            ungrouped_meta_by_path.insert(path.clone(), candidate.metadata.clone());
            ungrouped_paths.push(path);
        }
    }

    let mut pairs = Vec::new();
    if saw_source_grouping {
        for (source_id, builder) in by_source {
            match (builder.tiff, builder.xml) {
                (Some(tiff), Some(xml)) => {
                    let mut metadata = builder.xml_meta.unwrap_or_default();
                    if let Some(tiff_meta) = builder.tiff_meta {
                        for (k, v) in tiff_meta {
                            metadata.insert(k, v);
                        }
                    }
                    pairs.push(BurstAssetPairInput {
                        source_item_id: Some(source_id),
                        metadata,
                        tiff_path: tiff,
                        xml_path: xml,
                    });
                }
                _ => return Err("S1_BURST_SAFE_MISSING_PAIR"),
            }
        }
    }

    if !ungrouped_paths.is_empty() {
        let validated =
            validate_asset_pairs(&ungrouped_paths).map_err(|_| "S1_BURST_SAFE_MISSING_PAIR")?;
        for pair in validated {
            let mut metadata = ungrouped_meta_by_path
                .get(&pair.xml_path)
                .cloned()
                .unwrap_or_default();
            if let Some(tiff_meta) = ungrouped_meta_by_path.get(&pair.tiff_path) {
                for (k, v) in tiff_meta {
                    metadata.insert(k.clone(), v.clone());
                }
            }
            pairs.push(BurstAssetPairInput {
                source_item_id: None,
                metadata,
                tiff_path: pair.tiff_path,
                xml_path: pair.xml_path,
            });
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

fn merge_selector(target: &mut XmlBurstSelector, incoming: XmlBurstSelector) {
    if target.subswath.is_none() {
        target.subswath = incoming.subswath;
    }
    if target.polarization.is_none() {
        target.polarization = incoming.polarization;
    }
    if target.relative_burst_id.is_none() {
        target.relative_burst_id = incoming.relative_burst_id;
    }
    if target.full_burst_id.is_none() {
        target.full_burst_id = incoming.full_burst_id;
    }
    if target.burst_index.is_none() {
        target.burst_index = incoming.burst_index;
    }
    if target.azimuth_time.is_none() {
        target.azimuth_time = incoming.azimuth_time;
    }
}

fn merge_selector_from_id(target: &mut XmlBurstSelector, raw: &str) {
    let stripped = strip_asf_burst_prefix(raw);
    if stripped.is_empty() {
        return;
    }
    if let Ok(parsed) = XmlBurstSelector::from_burst_id(stripped) {
        merge_selector(target, parsed);
    }
}

fn apply_metadata_selector_fields(target: &mut XmlBurstSelector, obj: &Map<String, Value>) {
    for key in ["full_burst_id", "product_id", "scene_id"] {
        if let Some(raw) = obj.get(key).and_then(Value::as_str) {
            merge_selector_from_id(target, raw);
        }
    }
    if target.burst_index.is_none() {
        if let Some(idx) = obj.get("burst_index").and_then(Value::as_u64) {
            if let Ok(idx_usize) = usize::try_from(idx) {
                target.burst_index = Some(idx_usize);
            }
        }
    }
    if target.relative_burst_id.is_none() {
        if let Some(rel) = obj.get("relative_burst_id").and_then(Value::as_u64) {
            if let Ok(rel_u32) = u32::try_from(rel) {
                target.relative_burst_id = Some(rel_u32);
            }
        }
    }
    if target.subswath.is_none() {
        if let Some(sw) = obj
            .get("subswath")
            .and_then(Value::as_str)
            .and_then(|s| Subswath::parse(s).ok())
        {
            target.subswath = Some(sw);
        }
    }
    if target.polarization.is_none() {
        if let Some(pol) = obj
            .get("polarization")
            .and_then(Value::as_str)
            .and_then(|s| Polarization::parse(s).ok())
        {
            target.polarization = Some(pol);
        }
    }
}

/// Builds an unambiguous `XmlBurstSelector` for both synthetic and real
/// production ASF burst layouts (`ASF::SLC-BURST::<native_id>`,
/// `<output_root>/<native_id>/<N>.tiff`, and structured candidate metadata).
pub fn build_burst_selector(
    source_id: Option<&str>,
    metadata: &Map<String, Value>,
    tiff_path: &Path,
) -> XmlBurstSelector {
    let mut sel = XmlBurstSelector::default();

    // (a) Stripped `source_item_id` (e.g., `ASF::SLC-BURST::S1A_135523_IW1_...`).
    if let Some(raw) = source_id {
        merge_selector_from_id(&mut sel, raw);
    }

    // (b) Candidate metadata (`product_id`, `scene_id`, `full_burst_id`,
    //     `burst.*`, `polarization`, `subswath`, `relative_burst_id`, `burst_index`).
    if let Some(burst_obj) = metadata.get("burst").and_then(Value::as_object) {
        apply_metadata_selector_fields(&mut sel, burst_obj);
    }
    apply_metadata_selector_fields(&mut sel, metadata);

    // (c) Parent directory name (`<output_root>/<native_burst_id>/0.tiff`).
    if let Some(parent_name) = tiff_path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str())
    {
        merge_selector_from_id(&mut sel, parent_name);
    }

    // (d) File stem: numeric (`0.tiff` -> `burst_index: Some(0)`) or burst ID.
    if let Some(stem) = tiff_path.file_stem().and_then(|s| s.to_str()) {
        let trimmed = stem.trim();
        if !trimmed.is_empty() && trimmed.bytes().all(|b| b.is_ascii_digit()) {
            if let Ok(idx) = trimmed.parse::<usize>() {
                if sel.burst_index.is_none() {
                    sel.burst_index = Some(idx);
                }
            }
        } else {
            merge_selector_from_id(&mut sel, trimmed);
        }
    }

    sel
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
    let year = y + if m <= 2 { 1 } else { 0 };

    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}Z")
}
