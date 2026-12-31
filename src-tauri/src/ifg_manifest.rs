//! Source-agnostic, persisted Interferogram Product Manifest (`IFGProductManifest`)
//! ledger for HyP3 downloads, imported local directories, and public InSAR products.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use chrono::NaiveDate;
use insar_core::storage_guard::DiskLowPolicy;
use insar_download::disk_guard::{default_free_space_probe, disk_low_reason};
use insar_provider::hyp3::{sanitize_hyp3_segment, Hyp3Deployment, Hyp3JobType};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::ShellError;
use crate::hyp3::{
    build_gamma_bperp_from_hyp3_metadata, build_mintpy_prep_script_text,
    build_workspace_plot_script_text, dir_contains_tif_files,
    extract_hyp3_metadata_from_dir_or_zip, is_zip_entry_symlink, load_prefs_unlocked,
    load_store_unlocked, now_rfc3339, open_dir_with_os, parse_hyp3_metadata_txt,
    read_bounded_zip_entry, safe_enclosed_zip_relpath, sanitize_reference_lalo, sha256_hex8,
    shell_err, strip_single_root_component, validate_output_dir, write_atomic_json,
    write_text_file_checked, Hyp3MintpyTropoMethod, Hyp3MintpyUnwrapErrorMethod, Hyp3OpenDirResult,
    ParsedHyp3TxtMetadata, HYP3_JOBS_FILENAME,
};
use crate::insar_mintpy::{probe_workspace, InsarProbeRequest};

const IFG_MANIFEST_FILENAME: &str = "ifg_product_manifest.v1.json";
const IFG_MANIFEST_SCHEMA_VERSION: u32 = 1;
const MAX_LOCAL_SCAN_DEPTH: usize = 3;
const MAX_LOCAL_SCAN_ENTRIES: usize = 4_000;
const MAX_MATERIALIZED_WORKSPACES: usize = 64;
const MAX_ZIP_ENTRIES_PER_ARCHIVE: usize = 256;
const MAX_TOTAL_WORKSPACE_ENTRIES: usize = 10_000;
const MAX_SINGLE_UNPACKED_FILE_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_TOTAL_UNPACKED_BYTES: u64 = 8 * 1024 * 1024 * 1024;
const MAX_INSPECT_TXT_BYTES: u64 = 256 * 1024;

#[derive(Clone)]
pub struct IfgManifestRuntimeState {
    io_lock: Arc<Mutex<()>>,
}

impl Default for IfgManifestRuntimeState {
    fn default() -> Self {
        Self::new()
    }
}

impl IfgManifestRuntimeState {
    pub fn new() -> Self {
        Self {
            io_lock: Arc::new(Mutex::new(())),
        }
    }

    pub fn reconcile_from_hyp3_store(&self, data_dir: &Path) -> Result<usize, ShellError> {
        let tracked_snapshot = {
            let hyp3_path = data_dir.join(HYP3_JOBS_FILENAME);
            if !hyp3_path.is_file() {
                return Ok(0);
            }
            load_store_unlocked(data_dir)?.jobs
        };

        let (existing_product_ids, dismissed_keys) = {
            let _guard = self
                .io_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let store = load_manifest_store_unlocked(data_dir)?;
            let ids: HashMap<String, Option<String>> = store
                .products
                .iter()
                .map(|p| (p.product_id.clone(), p.checksum_sha256.clone()))
                .collect();
            (ids, store.dismissed_hyp3_keys)
        };

        struct PendingBackfill {
            stack: IfgStackRecord,
            entry: IfgProductEntry,
        }

        let mut pending: Vec<PendingBackfill> = Vec::new();
        let now = now_rfc3339();

        for tracked in tracked_snapshot {
            if !is_insar_job_type(&tracked.job.job_type) {
                continue;
            }
            let batch_name = tracked
                .local_project_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    tracked
                        .job
                        .name
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                })
                .map(str::to_owned)
                .unwrap_or_else(|| tracked.job.job_id.chars().take(8).collect::<String>());
            let batch_slug =
                sanitize_hyp3_segment(&batch_name).unwrap_or_else(|_| sha256_hex12(&batch_name));
            let stack_id = format!("hyp3:{}:{batch_slug}", tracked.deployment.as_str());

            for (filename, rec) in &tracked.local_downloads {
                let dkey = hyp3_dismiss_key(tracked.deployment, &tracked.job.job_id, filename);
                if dismissed_keys.contains(&dkey) {
                    continue;
                }
                let product_id = hyp3_product_id(tracked.deployment, &tracked.job.job_id, filename);
                let zip_path = PathBuf::from(&rec.saved_path);
                if let Some(existing_sha) = existing_product_ids.get(&product_id) {
                    if existing_sha.is_some() || !zip_path.is_file() {
                        continue;
                    }
                }
                let inspected = build_hyp3_product_entry(
                    &product_id,
                    &stack_id,
                    tracked.deployment,
                    &tracked.job.job_id,
                    &tracked.job.job_type,
                    &batch_name,
                    filename,
                    &zip_path,
                    rec.bytes_written,
                    &rec.downloaded_at,
                );
                let root_dir = zip_path
                    .parent()
                    .and_then(|p| p.parent())
                    .or_else(|| zip_path.parent())
                    .map(|p| p.to_string_lossy().into_owned());
                pending.push(PendingBackfill {
                    stack: IfgStackRecord {
                        stack_id: stack_id.clone(),
                        name: batch_name.clone(),
                        source_kind: IfgSourceKind::Hyp3,
                        product_family: Some(IfgProductFamily::InterferogramStack),
                        source_deployment: Some(tracked.deployment.as_str().to_owned()),
                        root_dir,
                        workspace_dir: None,
                        geometry_status: IfgGeometryStatus::Unchecked,
                        geometry_detail: None,
                        crs_epsg: None,
                        common_bounds: None,
                        needs_clip_align: None,
                        created_at: rec.downloaded_at.clone(),
                        updated_at: now.clone(),
                    },
                    entry: inspected,
                });
            }
        }

        if pending.is_empty() {
            return Ok(0);
        }

        let added_count = pending.len();
        let _guard = self
            .io_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut store = load_manifest_store_unlocked(data_dir)?;
        for item in pending {
            if store
                .dismissed_hyp3_keys
                .contains(&hyp3_dismiss_key_from_entry(&item.entry))
            {
                continue;
            }
            upsert_stack_record(&mut store.stacks, item.stack);
            upsert_product_entry_preserving_unpacked(&mut store.products, item.entry);
        }
        write_atomic_json(&data_dir.join(IFG_MANIFEST_FILENAME), &store)?;
        Ok(added_count)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn register_hyp3_download_best_effort(
        &self,
        data_dir: &Path,
        deployment: Hyp3Deployment,
        job_id: &str,
        job_type: &Hyp3JobType,
        batch_name: Option<&str>,
        filename: &str,
        dest_path: &Path,
        bytes_written: u64,
    ) {
        if !is_insar_job_type(job_type) {
            return;
        }
        let resolved_batch = batch_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| job_id.chars().take(8).collect::<String>());
        let batch_slug = sanitize_hyp3_segment(&resolved_batch)
            .unwrap_or_else(|_| sha256_hex12(&resolved_batch));
        let stack_id = format!("hyp3:{}:{batch_slug}", deployment.as_str());
        let product_id = hyp3_product_id(deployment, job_id, filename);
        let dkey = hyp3_dismiss_key(deployment, job_id, filename);
        let now = now_rfc3339();

        let entry = build_hyp3_product_entry(
            &product_id,
            &stack_id,
            deployment,
            job_id,
            job_type,
            &resolved_batch,
            filename,
            dest_path,
            bytes_written,
            &now,
        );
        let root_dir = dest_path
            .parent()
            .and_then(|p| p.parent())
            .or_else(|| dest_path.parent())
            .map(|p| p.to_string_lossy().into_owned());
        let stack = IfgStackRecord {
            stack_id,
            name: resolved_batch,
            source_kind: IfgSourceKind::Hyp3,
            product_family: Some(IfgProductFamily::InterferogramStack),
            source_deployment: Some(deployment.as_str().to_owned()),
            root_dir,
            workspace_dir: None,
            geometry_status: IfgGeometryStatus::Unchecked,
            geometry_detail: None,
            crs_epsg: None,
            common_bounds: None,
            needs_clip_align: None,
            created_at: now.clone(),
            updated_at: now,
        };

        let _guard = self
            .io_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Ok(mut store) = load_manifest_store_unlocked(data_dir) {
            store.dismissed_hyp3_keys.remove(&dkey);
            upsert_stack_record(&mut store.stacks, stack);
            upsert_product_entry_preserving_unpacked(&mut store.products, entry);
            let _ = write_atomic_json(&data_dir.join(IFG_MANIFEST_FILENAME), &store);
        }
    }

    /// Registers a validated remote HPC pullback stack into the local IFG manifest.
    #[allow(clippy::too_many_arguments)]
    pub fn register_remote_pullback_stack(
        &self,
        data_dir: &Path,
        stack_id: &str,
        display_name: &str,
        engine_label: &str,
        remote_job_id: &str,
        stack_dir: &Path,
        handoff_dir: &Path,
        primary_product_path: Option<&Path>,
        total_bytes: u64,
        mintpy_ready: bool,
    ) -> Result<String, ShellError> {
        let now = now_rfc3339();
        let norm = |p: &Path| {
            let raw = p.to_string_lossy();
            crate::workspace_commands::strip_windows_verbatim_disk_prefix(&raw)
                .unwrap_or_else(|_| raw.into_owned())
        };
        let stack_dir_str = norm(stack_dir);
        let handoff_dir_str = norm(handoff_dir);
        let stack = IfgStackRecord {
            stack_id: stack_id.to_owned(),
            name: display_name.to_owned(),
            source_kind: IfgSourceKind::RemoteHpc,
            product_family: Some(IfgProductFamily::InterferogramStack),
            source_deployment: Some(engine_label.to_owned()),
            root_dir: Some(stack_dir_str.clone()),
            workspace_dir: Some(handoff_dir_str),
            geometry_status: IfgGeometryStatus::Ready,
            geometry_detail: Some(format!("Remote HPC pullback ({engine_label})")),
            crs_epsg: None,
            common_bounds: None,
            needs_clip_align: Some(false),
            created_at: now.clone(),
            updated_at: now.clone(),
        };
        let product = IfgProductEntry {
            product_id: format!("remote_hpc:{}:{}", engine_label, sha256_hex12(stack_id)),
            stack_id: stack_id.to_owned(),
            source_kind: IfgSourceKind::RemoteHpc,
            display_name: display_name.to_owned(),
            original_zip_path: None,
            unpacked_dir: Some(stack_dir_str),
            product_file_path: primary_product_path.map(norm),
            product_level_tag: Some("REMOTE_HPC".to_owned()),
            checksum_sha256: None,
            size_bytes: total_bytes,
            date1: None,
            date2: None,
            temporal_baseline_days: None,
            job_type: Some(engine_label.to_owned()),
            source_job_id: Some(remote_job_id.to_owned()),
            source_deployment: Some(engine_label.to_owned()),
            source_batch_name: Some(display_name.to_owned()),
            bperp_m: None,
            layers: IfgLayerPresence {
                mintpy_ready,
                ..IfgLayerPresence::default()
            },
            disk_status: IfgDiskStatus::Ready,
            original_zip_exists: false,
            unpacked_dir_exists: stack_dir.exists(),
            status_detail: Some(format!("Validated remote pullback ({engine_label})")),
            registered_at: now.clone(),
            last_verified_at: Some(now),
        };
        let _guard = self
            .io_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut store = load_manifest_store_unlocked(data_dir)?;
        upsert_stack_record(&mut store.stacks, stack);
        upsert_product_entry_preserving_unpacked(&mut store.products, product);
        write_atomic_json(&data_dir.join(IFG_MANIFEST_FILENAME), &store)?;
        Ok(stack_id.to_owned())
    }

    pub fn list_manifests(&self, data_dir: &Path) -> Result<IfgManifestListResponse, ShellError> {
        let reconciled = self.reconcile_from_hyp3_store(data_dir).unwrap_or(0);
        self.list_manifests_inner(data_dir, reconciled)
    }

    /// Strict zero-write authorization check against recorded materialized workspaces.
    pub(crate) fn is_authorized_materialized_workspace(
        &self,
        data_dir: &Path,
        candidate_canon: &Path,
    ) -> bool {
        let store = {
            let _guard = self
                .io_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            load_manifest_store_unlocked(data_dir)
        };
        let Ok(store) = store else {
            return false;
        };
        store
            .materialized_workspaces
            .iter()
            .any(|recorded| fs::canonicalize(recorded).is_ok_and(|c| c == candidate_canon))
    }

    /// Strict zero-write variant used by read-only inspection/agent tools: never
    /// triggers legacy HyP3 backfill writes to disk.
    pub fn list_manifests_readonly(
        &self,
        data_dir: &Path,
    ) -> Result<IfgManifestListResponse, ShellError> {
        self.list_manifests_inner(data_dir, 0)
    }

    fn list_manifests_inner(
        &self,
        data_dir: &Path,
        reconciled: usize,
    ) -> Result<IfgManifestListResponse, ShellError> {
        let mut store = {
            let _guard = self
                .io_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            load_manifest_store_unlocked(data_dir)?
        };

        refresh_fast_disk_status(&mut store.products);

        let mut summaries: Vec<IfgStackSummary> = store
            .stacks
            .iter()
            .map(|s| summarize_stack(s, &store.products))
            .collect();
        summaries.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.name.cmp(&b.name))
        });

        Ok(IfgManifestListResponse {
            stacks: summaries,
            manifest_path: data_dir
                .join(IFG_MANIFEST_FILENAME)
                .to_string_lossy()
                .into_owned(),
            reconciled_hyp3_count: reconciled,
        })
    }

    pub fn import_local_dir(
        &self,
        data_dir: &Path,
        req: &IfgImportLocalDirRequest,
    ) -> Result<IfgStackSummary, ShellError> {
        let raw_dir = req.dir_path.trim();
        if raw_dir.is_empty() || raw_dir.chars().any(char::is_control) {
            return Err(shell_err("IFG_INVALID_INPUT", "本地导入目录路径无效"));
        }
        let dir_path = PathBuf::from(raw_dir);
        let sym = fs::symlink_metadata(&dir_path)
            .map_err(|_| shell_err("IFG_DIR_NOT_FOUND", "指定的本地目录不存在"))?;
        if sym.file_type().is_symlink() || !sym.is_dir() {
            return Err(shell_err("IFG_UNSAFE_PATH", "拒绝导入符号链接或非目录路径"));
        }
        let canon_root = fs::canonicalize(&dir_path)
            .map_err(|e| shell_err("IFG_DIR_NOT_FOUND", &format!("规范化目录路径失败: {e}")))?;

        let custom_name = req
            .stack_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| {
                canon_root
                    .file_name()
                    .and_then(|s| s.to_str())
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("local_stack")
                    .to_owned()
            });

        let root_str = canon_root.to_string_lossy().into_owned();
        let stack_id = format!("local:{}", sha256_hex12(&root_str));
        let discovered = scan_local_directory_products(&canon_root, &stack_id)?;
        if discovered.is_empty() {
            return Err(shell_err(
                "IFG_IMPORT_NO_PRODUCTS",
                "所选目录中未发现可识别的干涉或形变产品（支持 HyP3 ZIP/GeoTIFF、NISAR_*_PR_GUNW_*.h5、COMET-LiCSAR *.geo.unw.tif、ARIA S1-GUNW-*.nc、OPERA_L3_DISP-S1_*.h5 与 EGMS_L2a/L2b/L3_*）",
            ));
        }

        let (stack_source_kind, stack_product_family) = infer_stack_kind_and_family(&discovered);
        let now = now_rfc3339();
        let mut stack_record = IfgStackRecord {
            stack_id: stack_id.clone(),
            name: custom_name,
            source_kind: stack_source_kind,
            product_family: Some(stack_product_family),
            source_deployment: None,
            root_dir: Some(root_str.clone()),
            workspace_dir: None,
            geometry_status: IfgGeometryStatus::Unchecked,
            geometry_detail: None,
            crs_epsg: None,
            common_bounds: None,
            needs_clip_align: None,
            created_at: now.clone(),
            updated_at: now.clone(),
        };

        // Best-effort MintPy probe if conda env is available and extracted dirs exist directly
        if stack_product_family == IfgProductFamily::InterferogramStack
            && !matches!(
                stack_source_kind,
                IfgSourceKind::Licsar | IfgSourceKind::AriaGunw | IfgSourceKind::NisarGunw
            )
        {
            if let Some(conda_env) = req
                .conda_env_path
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if let Some(probe_dir) = infer_direct_probe_dir(&canon_root, &discovered) {
                    apply_best_effort_probe(
                        &mut stack_record,
                        data_dir,
                        &probe_dir,
                        Some(conda_env),
                    );
                }
            }
        }

        {
            let _guard = self
                .io_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut store = load_manifest_store_unlocked(data_dir)?;
            if let Some(existing_stack) = store.stacks.iter().find(|s| s.stack_id == stack_id) {
                if stack_record.workspace_dir.is_none() {
                    stack_record.workspace_dir = existing_stack.workspace_dir.clone();
                }
                stack_record.created_at = existing_stack.created_at.clone();
            }
            upsert_stack_record(&mut store.stacks, stack_record.clone());
            // Replace previous entries belonging strictly to this local stack_id before inserting refreshed scan
            store.products.retain(|p| p.stack_id != stack_id);
            store.products.extend(discovered);
            write_atomic_json(&data_dir.join(IFG_MANIFEST_FILENAME), &store)?;
            let summary = summarize_stack(&stack_record, &store.products);
            Ok(summary)
        }
    }

    pub fn verify_stack(
        &self,
        data_dir: &Path,
        req: &IfgVerifyStackRequest,
    ) -> Result<IfgStackSummary, ShellError> {
        let stack_id = req.stack_id.trim();
        if stack_id.is_empty() {
            return Err(shell_err("IFG_INVALID_INPUT", "stack_id 不能为空"));
        }
        let check_checksums = req.check_checksums.unwrap_or(true);

        let (mut stack_rec, mut stack_products) = {
            let _guard = self
                .io_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let store = load_manifest_store_unlocked(data_dir)?;
            let stack = store
                .stacks
                .into_iter()
                .find(|s| s.stack_id == stack_id)
                .ok_or_else(|| {
                    shell_err("IFG_MANIFEST_NOT_FOUND", "未找到对应的干涉产品清单条目")
                })?;
            let prods: Vec<IfgProductEntry> = store
                .products
                .into_iter()
                .filter(|p| p.stack_id == stack_id)
                .collect();
            (stack, prods)
        };

        // Perform all disk inspection, SHA-256 verification, and probe outside locks
        let now = now_rfc3339();
        for entry in &mut stack_products {
            verify_product_entry_on_disk(entry, check_checksums, &now);
        }

        if let Some(probe_dir) = select_probe_dir_for_stack(&stack_rec, &stack_products) {
            apply_best_effort_probe(
                &mut stack_rec,
                data_dir,
                &probe_dir,
                req.conda_env_path.as_deref(),
            );
        }
        stack_rec.updated_at = now;

        let summary = {
            let _guard = self
                .io_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut store = load_manifest_store_unlocked(data_dir)?;
            upsert_stack_record(&mut store.stacks, stack_rec.clone());
            for updated in &stack_products {
                if let Some(slot) = store
                    .products
                    .iter_mut()
                    .find(|p| p.product_id == updated.product_id)
                {
                    *slot = updated.clone();
                } else {
                    store.products.push(updated.clone());
                }
            }
            write_atomic_json(&data_dir.join(IFG_MANIFEST_FILENAME), &store)?;
            summarize_stack(&stack_rec, &store.products)
        };

        Ok(summary)
    }

    pub fn remove_stack(&self, data_dir: &Path, stack_id: &str) -> Result<bool, ShellError> {
        let trimmed = stack_id.trim();
        if trimmed.is_empty() {
            return Err(shell_err("IFG_INVALID_INPUT", "stack_id 不能为空"));
        }

        let _guard = self
            .io_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut store = load_manifest_store_unlocked(data_dir)?;
        let before = store.stacks.len();
        store.stacks.retain(|s| s.stack_id != trimmed);
        if store.stacks.len() == before {
            return Ok(false);
        }
        for prod in &store.products {
            if prod.stack_id == trimmed && prod.source_kind == IfgSourceKind::Hyp3 {
                store
                    .dismissed_hyp3_keys
                    .insert(hyp3_dismiss_key_from_entry(prod));
            }
        }
        store.products.retain(|p| p.stack_id != trimmed);
        // NOTE: Only removes manifest metadata; original ZIPs & local directories are NEVER deleted.
        write_atomic_json(&data_dir.join(IFG_MANIFEST_FILENAME), &store)?;
        Ok(true)
    }

    pub fn prepare_workspace(
        &self,
        data_dir: &Path,
        req: &IfgPrepareWorkspaceRequest,
    ) -> Result<IfgPrepareWorkspaceResult, ShellError> {
        let stack_id = req.stack_id.trim();
        if stack_id.is_empty() {
            return Err(shell_err("IFG_INVALID_INPUT", "stack_id 不能为空"));
        }

        let (mut stack_rec, mut stack_products, default_out_dir) = {
            let _guard = self
                .io_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let prefs = load_prefs_unlocked(data_dir).unwrap_or_default();
            let store = load_manifest_store_unlocked(data_dir)?;
            let stack = store
                .stacks
                .into_iter()
                .find(|s| s.stack_id == stack_id)
                .ok_or_else(|| {
                    shell_err("IFG_MANIFEST_NOT_FOUND", "未找到对应的干涉产品清单条目")
                })?;
            let prods: Vec<IfgProductEntry> = store
                .products
                .into_iter()
                .filter(|p| p.stack_id == stack_id)
                .collect();
            (stack, prods, prefs.default_output_dir)
        };

        let eff_family = stack_rec
            .product_family
            .unwrap_or_else(|| default_product_family_for_source(stack_rec.source_kind));
        if eff_family == IfgProductFamily::DisplacementProduct {
            return Err(shell_err(
                "IFG_ALREADY_INVERTED_PRODUCT",
                "所选条目属于已反演的公开地表形变产品（OPERA DISP-S1 / EGMS），已包含最终位移场与时间序列，无需再构建 MintPy SBAS 干涉反演工作区。",
            ));
        }
        if matches!(
            stack_rec.source_kind,
            IfgSourceKind::Licsar | IfgSourceKind::AriaGunw
        ) {
            return Err(shell_err(
                "IFG_UNSUPPORTED_MINTPY_DIRECT_FORMAT",
                "COMET-LiCSAR 与 ARIA S1 GUNW 属于外部标准干涉图格式：LiCSAR 建议使用 LiCSBAS 或 MintPy `processor = licsar`，ARIA GUNW 建议使用 MintPy `processor = aria`。",
            ));
        }
        if stack_rec.source_kind == IfgSourceKind::NisarGunw {
            refresh_fast_disk_status(&mut stack_products);
            let ready_count = stack_products
                .iter()
                .filter(|p| p.disk_status == IfgDiskStatus::Ready)
                .count();
            if ready_count == 0 {
                return Err(shell_err(
                    "IFG_MANIFEST_NO_READY_PRODUCTS",
                    "当前 NISAR L2 GUNW 清单中没有可用的本地 HDF5 产物，请检查文件路径后重试。",
                ));
            }
            let effective_input_dir = stack_rec
                .root_dir
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .or_else(|| {
                    stack_products
                        .iter()
                        .find_map(|p| p.product_file_path.as_deref())
                        .and_then(|p| Path::new(p).parent())
                        .map(|d| d.to_string_lossy().into_owned())
                })
                .ok_or_else(|| {
                    shell_err(
                        "IFG_DIR_NOT_FOUND",
                        "无法确定 NISAR L2 GUNW 干涉栈的本地输入目录。",
                    )
                })?;

            let batch_slug = sanitize_hyp3_segment(&stack_rec.name)
                .unwrap_or_else(|_| sha256_hex12(&stack_rec.name));
            let target_ws_raw = if let Some(raw) = req
                .workspace_dir
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                raw.to_owned()
            } else if let Some(existing_ws) = stack_rec
                .workspace_dir
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                existing_ws.to_owned()
            } else if let Some(root_dir) = stack_rec
                .root_dir
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                PathBuf::from(root_dir)
                    .join(format!("mintpy_{batch_slug}"))
                    .to_string_lossy()
                    .into_owned()
            } else if let Some(base) = default_out_dir {
                PathBuf::from(base)
                    .join(format!("mintpy_{batch_slug}"))
                    .to_string_lossy()
                    .into_owned()
            } else {
                return Err(shell_err(
                    "HYP3_OUTPUT_DIR_REQUIRED",
                    "请先选择或配置本地 MintPy 工作区目录",
                ));
            };

            let workspace_path = validate_output_dir(&target_ws_raw, cfg!(test))?;
            fs::create_dir_all(&workspace_path).map_err(|e| {
                shell_err(
                    "HYP3_WORKSPACE_CREATE_FAILED",
                    &format!("创建 MintPy 工作区目录失败: {e}"),
                )
            })?;
            let canon_ws = fs::canonicalize(&workspace_path).map_err(|e| {
                shell_err(
                    "HYP3_WORKSPACE_CREATE_FAILED",
                    &format!("规范化工作区路径失败: {e}"),
                )
            })?;
            let canon_ws_str = canon_ws.to_string_lossy().into_owned();
            let now = now_rfc3339();
            {
                let _guard = self
                    .io_lock
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let mut store = load_manifest_store_unlocked(data_dir)?;
                stack_rec.workspace_dir = Some(canon_ws_str.clone());
                stack_rec.updated_at = now;
                upsert_stack_record(&mut store.stacks, stack_rec);
                store.materialized_workspaces.retain(|w| w != &canon_ws_str);
                store
                    .materialized_workspaces
                    .insert(0, canon_ws_str.clone());
                store
                    .materialized_workspaces
                    .truncate(MAX_MATERIALIZED_WORKSPACES);
                write_atomic_json(&data_dir.join(IFG_MANIFEST_FILENAME), &store)?;
            }

            return Ok(IfgPrepareWorkspaceResult {
                stack_id: stack_id.to_owned(),
                effective_input_dir,
                workspace_dir: canon_ws_str,
                unpacked_pair_count: ready_count,
                total_pair_count: stack_products.len(),
                valid_bperp_count: 0,
                cfg_path: String::new(),
                prep_script_path: String::new(),
                bperp_file_path: String::new(),
                plot_script_path: String::new(),
                run_script_sh_path: String::new(),
                run_script_ps1_path: String::new(),
                generated_files: Vec::new(),
                warnings: vec![
                    "NISAR L2 GUNW 直通模式：跳过 HyP3 ZIP 解包，运行反演时将自动执行 HDF5 适配与电离层改正。".to_owned(),
                ],
            });
        }

        if stack_rec.source_kind == IfgSourceKind::RemoteHpc {
            let stack_dir_str = stack_rec
                .root_dir
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| shell_err("IFG_DIR_NOT_FOUND", "远端 HPC 回传栈缺少本地落盘目录。"))?
                .to_owned();
            let handoff_dir_str = req
                .workspace_dir
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .or_else(|| {
                    stack_rec
                        .workspace_dir
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| stack_dir_str.clone());
            let stack_path = PathBuf::from(&stack_dir_str);
            let handoff_path = PathBuf::from(&handoff_dir_str);
            let cfg_candidate = handoff_path.join("recommended_mintpy.cfg");
            let derived_dir = stack_path.join("derived");
            let has_direct_velocity = derived_dir.join("velocity.h5").is_file()
                || derived_dir.join("geo_velocity.h5").is_file()
                || stack_products.iter().any(|p| {
                    p.product_file_path.as_deref().is_some_and(|fp| {
                        let low = fp.to_ascii_lowercase();
                        (low.ends_with("velocity.h5") || low.ends_with("geo_velocity.h5"))
                            && Path::new(fp).is_file()
                    })
                });
            let has_cfg = cfg_candidate.is_file();
            if !has_direct_velocity && !has_cfg {
                return Err(shell_err(
                    "IFG_REMOTE_HPC_HANDOFF_ONLY",
                    "当前远端 HPC 回传仅包含 QC 摘要与快视图像（例如 ISCE3 COMPASS mintpy_load_processor=none），未包含可直接反演的 MintPy 配置或成品 velocity.h5。",
                ));
            }
            let canon_ws = fs::canonicalize(&handoff_path).unwrap_or(handoff_path);
            let canon_ws_raw = canon_ws.to_string_lossy();
            let canon_ws_str =
                crate::workspace_commands::strip_windows_verbatim_disk_prefix(&canon_ws_raw)
                    .unwrap_or_else(|_| canon_ws_raw.into_owned());
            let now = now_rfc3339();
            {
                let _guard = self
                    .io_lock
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let mut store = load_manifest_store_unlocked(data_dir)?;
                stack_rec.workspace_dir = Some(canon_ws_str.clone());
                stack_rec.updated_at = now;
                upsert_stack_record(&mut store.stacks, stack_rec);
                store.materialized_workspaces.retain(|w| w != &canon_ws_str);
                store
                    .materialized_workspaces
                    .insert(0, canon_ws_str.clone());
                store
                    .materialized_workspaces
                    .truncate(MAX_MATERIALIZED_WORKSPACES);
                write_atomic_json(&data_dir.join(IFG_MANIFEST_FILENAME), &store)?;
            }
            let cfg_str = if has_cfg {
                let raw = cfg_candidate.to_string_lossy();
                crate::workspace_commands::strip_windows_verbatim_disk_prefix(&raw)
                    .unwrap_or_else(|_| raw.into_owned())
            } else {
                String::new()
            };
            let warning = if has_direct_velocity {
                "远端 SSH/SLURM HPC 直通模式：检测到成品 velocity.h5 / geo_velocity.h5，跳过本地 GeoTIFF 解包，可直接用于时序查看与地图叠加。".to_owned()
            } else {
                "远端 SSH/SLURM HPC 交接模式：已就绪 recommended_mintpy.cfg，跳过本地 GeoTIFF 解包。".to_owned()
            };
            return Ok(IfgPrepareWorkspaceResult {
                stack_id: stack_id.to_owned(),
                effective_input_dir: stack_dir_str,
                workspace_dir: canon_ws_str,
                unpacked_pair_count: stack_products.len().max(1),
                total_pair_count: stack_products.len().max(1),
                valid_bperp_count: 0,
                cfg_path: cfg_str,
                prep_script_path: String::new(),
                bperp_file_path: String::new(),
                plot_script_path: String::new(),
                run_script_sh_path: String::new(),
                run_script_ps1_path: String::new(),
                generated_files: Vec::new(),
                warnings: vec![warning],
            });
        }

        refresh_fast_disk_status(&mut stack_products);

        let ready_indices: Vec<usize> = stack_products
            .iter()
            .enumerate()
            .filter(|(_, p)| p.layers.mintpy_ready && p.disk_status == IfgDiskStatus::Ready)
            .map(|(idx, _)| idx)
            .collect();

        if ready_indices.is_empty() {
            return Err(shell_err(
                "IFG_MANIFEST_NO_READY_PRODUCTS",
                "当前干涉产品清单中没有可送入 MintPy 的完整有效产物，请检查路径与必填图层",
            ));
        }

        let batch_slug = sanitize_hyp3_segment(&stack_rec.name)
            .unwrap_or_else(|_| sha256_hex12(&stack_rec.name));

        let target_ws_raw = if let Some(raw) = req
            .workspace_dir
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            raw.to_owned()
        } else if let Some(existing_ws) = stack_rec
            .workspace_dir
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            existing_ws.to_owned()
        } else if let Some(root_dir) = stack_rec
            .root_dir
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            PathBuf::from(root_dir)
                .join(format!("mintpy_{batch_slug}"))
                .to_string_lossy()
                .into_owned()
        } else if let Some(base) = default_out_dir {
            PathBuf::from(base)
                .join(format!("mintpy_{batch_slug}"))
                .to_string_lossy()
                .into_owned()
        } else {
            return Err(shell_err(
                "HYP3_OUTPUT_DIR_REQUIRED",
                "请先选择或配置本地 MintPy 工作区目录",
            ));
        };

        let workspace_path = validate_output_dir(&target_ws_raw, cfg!(test))?;
        let interferograms_dir = workspace_path.join("interferograms");
        fs::create_dir_all(&interferograms_dir).map_err(|e| {
            shell_err(
                "HYP3_WORKSPACE_CREATE_FAILED",
                &format!("创建 MintPy 工作区目录失败: {e}"),
            )
        })?;
        let canon_ws = fs::canonicalize(&workspace_path).map_err(|e| {
            shell_err(
                "HYP3_WORKSPACE_CREATE_FAILED",
                &format!("规范化工作区路径失败: {e}"),
            )
        })?;
        let canon_interferograms = fs::canonicalize(&interferograms_dir).map_err(|e| {
            shell_err(
                "HYP3_WORKSPACE_CREATE_FAILED",
                &format!("规范化干涉对目录失败: {e}"),
            )
        })?;

        let probe = default_free_space_probe();
        if let Some(reason) = disk_low_reason(
            probe.as_ref(),
            &DiskLowPolicy::default(),
            &canon_ws,
            Some(256 * 1024 * 1024),
        ) {
            return Err(shell_err(
                "DISK_SPACE_LOW",
                &format!("目标磁盘可用空间不足（{reason:?}），请清理空间后再生成 MintPy 工作区"),
            ));
        }

        // Determine if ALL ready products are already-extracted 1-level child dirs sharing one parent
        // and no ZIP unpacking is needed. Otherwise unpack/stage cleanly into `interferograms/`.
        let all_extracted_only = ready_indices.len() == stack_products.len()
            && ready_indices.iter().all(|&i| {
                let p = &stack_products[i];
                !p.original_zip_exists && p.unpacked_dir_exists
            });
        let common_parent_direct = if all_extracted_only {
            detect_shared_parent_of_pair_dirs(
                &ready_indices
                    .iter()
                    .filter_map(|&i| stack_products[i].unpacked_dir.as_deref())
                    .map(PathBuf::from)
                    .collect::<Vec<_>>(),
                stack_rec.root_dir.as_deref().map(Path::new),
            )
        } else {
            None
        };

        let mut total_unpacked_bytes = 0u64;
        let mut total_entries = 0usize;
        let mut unpacked_pair_count = 0usize;
        let mut parsed_pairs: Vec<ParsedHyp3TxtMetadata> = Vec::new();
        let mut warnings: Vec<String> = Vec::new();
        let mut has_conncomp_all = !ready_indices.is_empty();
        let mut has_lv_phi_any = false;
        let mut has_water_mask_any = false;

        let mut direct_input_root_opt: Option<PathBuf> = None;
        let effective_input_dir = if let Some(parent_dir) = common_parent_direct {
            direct_input_root_opt = Some(parent_dir.clone());
            for &idx in &ready_indices {
                let entry = &stack_products[idx];
                has_conncomp_all &= entry.layers.conncomp;
                if entry.layers.lv_phi {
                    has_lv_phi_any = true;
                }
                if entry.layers.water_mask {
                    has_water_mask_any = true;
                }
                if let Some(dir_str) = entry.unpacked_dir.as_deref() {
                    if let Some(meta) = extract_txt_metadata_from_dir(Path::new(dir_str)) {
                        parsed_pairs.push(meta);
                    }
                }
                unpacked_pair_count += 1;
            }
            parent_dir.to_string_lossy().into_owned()
        } else {
            let mut used_stems: HashSet<String> = HashSet::new();
            for &idx in &ready_indices {
                let entry = &mut stack_products[idx];
                has_conncomp_all &= entry.layers.conncomp;
                if entry.layers.lv_phi {
                    has_lv_phi_any = true;
                }
                if entry.layers.water_mask {
                    has_water_mask_any = true;
                }

                let stem_seed = entry
                    .display_name
                    .strip_suffix(".zip")
                    .or_else(|| entry.display_name.strip_suffix(".ZIP"))
                    .unwrap_or(&entry.display_name);
                let base_stem = sanitize_hyp3_segment(stem_seed)
                    .unwrap_or_else(|_| sha256_hex12(&entry.product_id));
                let safe_stem = if used_stems.insert(base_stem.clone()) {
                    base_stem
                } else {
                    let dedup = format!("{base_stem}_{}", sha256_hex8(&entry.product_id));
                    used_stems.insert(dedup.clone());
                    dedup
                };
                let pair_dir = canon_interferograms.join(&safe_stem);
                fs::create_dir_all(&pair_dir).map_err(|e| {
                    shell_err(
                        "HYP3_WORKSPACE_UNPACK_FAILED",
                        &format!("创建干涉对子目录失败: {e}"),
                    )
                })?;
                let canon_pair_dir = fs::canonicalize(&pair_dir).map_err(|e| {
                    shell_err(
                        "HYP3_WORKSPACE_UNPACK_FAILED",
                        &format!("规范化子目录失败: {e}"),
                    )
                })?;
                if !canon_pair_dir.starts_with(&canon_interferograms) {
                    return Err(shell_err("HYP3_UNSAFE_PATH", "干涉对子目录超出工作区边界"));
                }

                if entry.original_zip_exists {
                    if let Some(zip_str) = entry.original_zip_path.as_deref() {
                        let zip_path = Path::new(zip_str);
                        let sym_meta = fs::symlink_metadata(zip_path).map_err(|e| {
                            shell_err("HYP3_ZIP_OPEN", &format!("检查本地 ZIP 状态失败: {e}"))
                        })?;
                        if sym_meta.file_type().is_symlink() || !sym_meta.is_file() {
                            return Err(shell_err(
                                "HYP3_SYMLINK_BLOCKED",
                                "拒绝读取符号链接形式的本地 ZIP 归档",
                            ));
                        }
                        let file = File::open(zip_path).map_err(|e| {
                            shell_err("HYP3_ZIP_OPEN", &format!("打开压缩包失败: {e}"))
                        })?;
                        let mut archive = zip::ZipArchive::new(file).map_err(|e| {
                            shell_err("HYP3_ZIP_CORRUPT", &format!("压缩包格式无效: {e}"))
                        })?;
                        if archive.len() > MAX_ZIP_ENTRIES_PER_ARCHIVE {
                            return Err(shell_err(
                                "HYP3_ZIP_TOO_MANY_ENTRIES",
                                "单个压缩包内文件数量超出安全上限",
                            ));
                        }
                        if !dir_contains_tif_files(&canon_pair_dir) {
                            unpack_zip_into_pair_dir(
                                &mut archive,
                                &canon_pair_dir,
                                &mut total_entries,
                                &mut total_unpacked_bytes,
                            )?;
                        }
                        if let Some(meta) =
                            extract_hyp3_metadata_from_dir_or_zip(&canon_pair_dir, &mut archive)
                        {
                            parsed_pairs.push(meta);
                        }
                        entry.unpacked_dir = Some(canon_pair_dir.to_string_lossy().into_owned());
                        entry.unpacked_dir_exists = true;
                        unpacked_pair_count += 1;
                    }
                } else if entry.unpacked_dir_exists {
                    if let Some(src_dir_str) = entry.unpacked_dir.as_deref() {
                        let src_dir = Path::new(src_dir_str);
                        if !dir_contains_tif_files(&canon_pair_dir) {
                            stage_extracted_dir_into_pair_dir(src_dir, &canon_pair_dir)?;
                        }
                        if let Some(meta) = extract_txt_metadata_from_dir(&canon_pair_dir) {
                            parsed_pairs.push(meta);
                        }
                        unpacked_pair_count += 1;
                    }
                }
            }
            canon_ws.to_string_lossy().into_owned()
        };

        let bperp_text = build_gamma_bperp_from_hyp3_metadata(&parsed_pairs);
        let valid_bperp_count = bperp_text.lines().filter(|l| !l.trim().is_empty()).count();
        if valid_bperp_count == 0 {
            warnings
                .push("部分产物缺少元数据中的 Baseline 字段，bperp_file.txt 暂为空。".to_owned());
        }

        let coh_thresh = req
            .coherence_threshold
            .filter(|v| v.is_finite() && *v > 0.0 && *v <= 1.0)
            .unwrap_or(0.40);
        let safe_ref_lalo = req
            .reference_lalo
            .as_deref()
            .and_then(sanitize_reference_lalo);

        let tropo_method = req.tropo_method.unwrap_or(if req.use_gacos {
            Hyp3MintpyTropoMethod::Gacos
        } else {
            Hyp3MintpyTropoMethod::Pyaps
        });
        let requested_unwrap = req.unwrap_error_method.unwrap_or_default();
        let unwrap_method = if matches!(
            requested_unwrap,
            Hyp3MintpyUnwrapErrorMethod::Bridging
                | Hyp3MintpyUnwrapErrorMethod::BridgingPhaseClosure
        ) && !has_conncomp_all
        {
            warnings.push(
                "请求的 bridging 解缠误差校正缺少完整 connected-components 栅格，已自动降级为 no。"
                    .to_owned(),
            );
            Hyp3MintpyUnwrapErrorMethod::No
        } else {
            requested_unwrap
        };
        let cfg_text = build_manifest_mintpy_cfg_text(
            &batch_slug,
            tropo_method,
            unwrap_method,
            coh_thresh,
            safe_ref_lalo.as_deref(),
            has_conncomp_all,
            has_lv_phi_any,
            has_water_mask_any,
        );
        let prep_text = build_mintpy_prep_script_text();
        let plot_text = build_workspace_plot_script_text(&batch_slug);
        let prep_input_sh_arg = if let Some(ref direct_dir) = direct_input_root_opt {
            if *direct_dir != canon_ws {
                let escaped = direct_dir.to_string_lossy().replace('\'', "'\"'\"'");
                format!(" --input-dir '{escaped}'")
            } else {
                String::new()
            }
        } else {
            String::new()
        };
        let prep_input_ps1_arg = if let Some(ref direct_dir) = direct_input_root_opt {
            if *direct_dir != canon_ws {
                let escaped = direct_dir.to_string_lossy().replace('\'', "''");
                format!(" --input-dir '{escaped}'")
            } else {
                String::new()
            }
        } else {
            String::new()
        };
        let prep_tropo_arg = format!(" --tropo-method {}", tropo_method.as_str());
        let prep_target_srs_arg = if tropo_method == Hyp3MintpyTropoMethod::Gacos {
            " --target-srs EPSG:4326"
        } else {
            ""
        };
        let run_sh_text = format!(
            "#!/usr/bin/env bash\nset -euo pipefail\ncd \"$(dirname \"$0\")\"\npython3 prepare_hyp3_for_mintpy.py{prep_input_sh_arg}{prep_tropo_arg}{prep_target_srs_arg}\nsmallbaselineApp.py smallbaselineApp.cfg\npython3 plot_baseline_network.py --input ./bperp_file.txt --color-by coherence --coh-file ./coherenceSpatialAvg.txt -o ./out_baseline_network\n"
        );
        let run_ps1_text = format!(
            "$ErrorActionPreference = 'Stop'\nSet-Location -LiteralPath $PSScriptRoot\npython prepare_hyp3_for_mintpy.py{prep_input_ps1_arg}{prep_tropo_arg}{prep_target_srs_arg}\nif ($LASTEXITCODE -ne 0) {{ exit $LASTEXITCODE }}\nsmallbaselineApp.py smallbaselineApp.cfg\nif ($LASTEXITCODE -ne 0) {{ exit $LASTEXITCODE }}\npython plot_baseline_network.py --input .\\bperp_file.txt --color-by coherence --coh-file .\\coherenceSpatialAvg.txt -o .\\out_baseline_network\nif ($LASTEXITCODE -ne 0) {{ exit $LASTEXITCODE }}\n"
        );

        let cfg_path = canon_ws.join("smallbaselineApp.cfg");
        let prep_script_path = canon_ws.join("prepare_hyp3_for_mintpy.py");
        let bperp_file_path = canon_ws.join("bperp_file.txt");
        let plot_script_path = canon_ws.join("plot_baseline_network.py");
        let run_script_sh_path = canon_ws.join("run_mintpy.sh");
        let run_script_ps1_path = canon_ws.join("run_mintpy.ps1");

        write_text_file_checked(&cfg_path, &canon_ws, &cfg_text)?;
        write_text_file_checked(&prep_script_path, &canon_ws, &prep_text)?;
        write_text_file_checked(&bperp_file_path, &canon_ws, &bperp_text)?;
        write_text_file_checked(&plot_script_path, &canon_ws, &plot_text)?;
        write_text_file_checked(&run_script_sh_path, &canon_ws, &run_sh_text)?;
        write_text_file_checked(&run_script_ps1_path, &canon_ws, &run_ps1_text)?;

        let canon_ws_str = canon_ws.to_string_lossy().into_owned();
        let now = now_rfc3339();
        {
            let _guard = self
                .io_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut store = load_manifest_store_unlocked(data_dir)?;
            stack_rec.workspace_dir = Some(canon_ws_str.clone());
            stack_rec.updated_at = now;
            upsert_stack_record(&mut store.stacks, stack_rec);
            for updated in &stack_products {
                if let Some(slot) = store
                    .products
                    .iter_mut()
                    .find(|p| p.product_id == updated.product_id)
                {
                    *slot = updated.clone();
                }
            }
            store.materialized_workspaces.retain(|w| w != &canon_ws_str);
            store
                .materialized_workspaces
                .insert(0, canon_ws_str.clone());
            store
                .materialized_workspaces
                .truncate(MAX_MATERIALIZED_WORKSPACES);
            write_atomic_json(&data_dir.join(IFG_MANIFEST_FILENAME), &store)?;
        }

        let generated_files = vec![
            "smallbaselineApp.cfg".to_owned(),
            "prepare_hyp3_for_mintpy.py".to_owned(),
            "bperp_file.txt".to_owned(),
            "plot_baseline_network.py".to_owned(),
            "run_mintpy.sh".to_owned(),
            "run_mintpy.ps1".to_owned(),
        ];

        Ok(IfgPrepareWorkspaceResult {
            stack_id: stack_id.to_owned(),
            effective_input_dir,
            workspace_dir: canon_ws_str,
            unpacked_pair_count,
            total_pair_count: stack_products.len(),
            valid_bperp_count,
            cfg_path: cfg_path.to_string_lossy().into_owned(),
            prep_script_path: prep_script_path.to_string_lossy().into_owned(),
            bperp_file_path: bperp_file_path.to_string_lossy().into_owned(),
            plot_script_path: plot_script_path.to_string_lossy().into_owned(),
            run_script_sh_path: run_script_sh_path.to_string_lossy().into_owned(),
            run_script_ps1_path: run_script_ps1_path.to_string_lossy().into_owned(),
            generated_files,
            warnings,
        })
    }

    pub fn open_dir(
        &self,
        data_dir: &Path,
        req: &IfgOpenDirRequest,
    ) -> Result<Hyp3OpenDirResult, ShellError> {
        let store = {
            let _guard = self
                .io_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            load_manifest_store_unlocked(data_dir)?
        };

        let raw = req
            .workspace_dir
            .as_deref()
            .or(req.dir_path.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                req.stack_id.as_deref().map(str::trim).and_then(|sid| {
                    store
                        .stacks
                        .iter()
                        .find(|s| s.stack_id == sid)
                        .and_then(|s| s.workspace_dir.clone().or_else(|| s.root_dir.clone()))
                })
            })
            .ok_or_else(|| shell_err("IFG_DIR_NOT_FOUND", "未指定可打开的目录"))?;

        let canon_req = fs::canonicalize(Path::new(&raw))
            .map_err(|_| shell_err("IFG_DIR_NOT_FOUND", "目标目录不存在或不可访问"))?;
        if !canon_req.is_dir() {
            return Err(shell_err("IFG_DIR_NOT_FOUND", "目标路径不是有效目录"));
        }

        let mut allowed_paths: Vec<String> = store.materialized_workspaces.clone();
        for s in &store.stacks {
            if let Some(r) = &s.root_dir {
                allowed_paths.push(r.clone());
            }
            if let Some(w) = &s.workspace_dir {
                allowed_paths.push(w.clone());
            }
        }
        for p in &store.products {
            if let Some(u) = &p.unpacked_dir {
                allowed_paths.push(u.clone());
            }
            if let Some(f) = &p.product_file_path {
                if let Some(parent) = Path::new(f).parent() {
                    allowed_paths.push(parent.to_string_lossy().into_owned());
                }
            }
            if let Some(z) = &p.original_zip_path {
                if let Some(parent) = Path::new(z).parent() {
                    allowed_paths.push(parent.to_string_lossy().into_owned());
                }
            }
        }

        let is_allowed = allowed_paths
            .iter()
            .any(|cand| fs::canonicalize(cand).is_ok_and(|c| c == canon_req));
        if !is_allowed {
            return Err(shell_err(
                "IFG_DIR_NOT_ALLOWED",
                "仅允许打开干涉产品清单已登记或受管的工作区目录",
            ));
        }

        if !cfg!(test) {
            open_dir_with_os(&canon_req)?;
        }

        Ok(Hyp3OpenDirResult {
            opened_dir: canon_req.to_string_lossy().into_owned(),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IfgSourceKind {
    Hyp3,
    LocalDir,
    Licsar,
    AriaGunw,
    NisarGunw,
    Opera,
    Egms,
    LocalIsce,
    RemoteHpc,
}

/// Canonical localized/human display label for an interferogram product source kind.
#[allow(dead_code)]
pub fn ifg_source_display_label(kind: IfgSourceKind) -> &'static str {
    match kind {
        IfgSourceKind::Hyp3 => "ASF HyP3",
        IfgSourceKind::LocalDir => "Local GeoTIFF",
        IfgSourceKind::Licsar => "COMET-LiCSAR",
        IfgSourceKind::AriaGunw => "ARIA S1 GUNW",
        IfgSourceKind::NisarGunw => "NISAR L2 GUNW",
        IfgSourceKind::Opera => "OPERA DISP-S1",
        IfgSourceKind::Egms => "EGMS",
        IfgSourceKind::LocalIsce => "Local ISCE2",
        IfgSourceKind::RemoteHpc => "Remote SSH/SLURM HPC",
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IfgProductFamily {
    InterferogramStack,
    DisplacementProduct,
}

pub fn default_product_family_for_source(kind: IfgSourceKind) -> IfgProductFamily {
    match kind {
        IfgSourceKind::Opera | IfgSourceKind::Egms => IfgProductFamily::DisplacementProduct,
        _ => IfgProductFamily::InterferogramStack,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IfgDiskStatus {
    Ready,
    IncompleteLayers,
    MissingSource,
    MissingUnpacked,
    Corrupt,
    ChecksumMismatch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IfgGeometryStatus {
    Unchecked,
    Ready,
    CrsMismatch,
    NoOverlap,
    Error,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IfgLayerPresence {
    #[serde(default)]
    pub unw_phase: bool,
    #[serde(default)]
    pub corr: bool,
    #[serde(default)]
    pub dem: bool,
    #[serde(default)]
    pub lv_theta: bool,
    #[serde(default)]
    pub lv_phi: bool,
    #[serde(default)]
    pub conncomp: bool,
    #[serde(default)]
    pub water_mask: bool,
    #[serde(default)]
    pub wrapped_phase: bool,
    #[serde(default)]
    pub metadata_txt: bool,
    #[serde(default)]
    pub missing_required: Vec<String>,
    #[serde(default)]
    pub missing_optional: Vec<String>,
    #[serde(default)]
    pub mintpy_ready: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct IfgProductEntry {
    pub product_id: String,
    pub stack_id: String,
    pub source_kind: IfgSourceKind,
    pub display_name: String,
    #[serde(default)]
    pub original_zip_path: Option<String>,
    #[serde(default)]
    pub unpacked_dir: Option<String>,
    #[serde(default)]
    pub product_file_path: Option<String>,
    #[serde(default)]
    pub product_level_tag: Option<String>,
    #[serde(default)]
    pub checksum_sha256: Option<String>,
    #[serde(default)]
    pub size_bytes: u64,
    #[serde(default)]
    pub date1: Option<String>,
    #[serde(default)]
    pub date2: Option<String>,
    #[serde(default)]
    pub temporal_baseline_days: Option<i64>,
    #[serde(default)]
    pub job_type: Option<String>,
    #[serde(default)]
    pub source_job_id: Option<String>,
    #[serde(default)]
    pub source_deployment: Option<String>,
    #[serde(default)]
    pub source_batch_name: Option<String>,
    #[serde(default)]
    pub bperp_m: Option<f64>,
    #[serde(default)]
    pub layers: IfgLayerPresence,
    pub disk_status: IfgDiskStatus,
    #[serde(default)]
    pub original_zip_exists: bool,
    #[serde(default)]
    pub unpacked_dir_exists: bool,
    #[serde(default)]
    pub status_detail: Option<String>,
    pub registered_at: String,
    #[serde(default)]
    pub last_verified_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct IfgStackRecord {
    pub stack_id: String,
    pub name: String,
    pub source_kind: IfgSourceKind,
    #[serde(default)]
    pub product_family: Option<IfgProductFamily>,
    #[serde(default)]
    pub source_deployment: Option<String>,
    #[serde(default)]
    pub root_dir: Option<String>,
    #[serde(default)]
    pub workspace_dir: Option<String>,
    #[serde(default = "default_geom_unchecked")]
    pub geometry_status: IfgGeometryStatus,
    #[serde(default)]
    pub geometry_detail: Option<String>,
    #[serde(default)]
    pub crs_epsg: Option<i64>,
    #[serde(default)]
    pub common_bounds: Option<Vec<f64>>,
    #[serde(default)]
    pub needs_clip_align: Option<bool>,
    pub created_at: String,
    pub updated_at: String,
}

fn default_geom_unchecked() -> IfgGeometryStatus {
    IfgGeometryStatus::Unchecked
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct IfgManifestPersistedStore {
    schema_version: u32,
    #[serde(default)]
    stacks: Vec<IfgStackRecord>,
    #[serde(default)]
    products: Vec<IfgProductEntry>,
    #[serde(default)]
    dismissed_hyp3_keys: BTreeSet<String>,
    #[serde(default)]
    materialized_workspaces: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct IfgStackSummary {
    pub stack_id: String,
    pub name: String,
    pub source_kind: IfgSourceKind,
    #[serde(default)]
    pub product_family: Option<IfgProductFamily>,
    pub source_deployment: Option<String>,
    pub root_dir: Option<String>,
    pub workspace_dir: Option<String>,
    pub product_count: usize,
    pub ready_product_count: usize,
    pub missing_path_count: usize,
    pub incomplete_layer_count: usize,
    pub corrupt_count: usize,
    pub total_bytes: u64,
    pub has_conncomp_all: bool,
    pub has_lv_phi_any: bool,
    pub epoch_dates: Vec<String>,
    pub duplicate_pair_warnings: Vec<String>,
    pub job_types: Vec<String>,
    pub geometry_status: IfgGeometryStatus,
    pub geometry_detail: Option<String>,
    pub crs_epsg: Option<i64>,
    pub common_bounds: Option<Vec<f64>>,
    pub needs_clip_align: Option<bool>,
    pub mintpy_ready: bool,
    pub warnings: Vec<String>,
    pub products: Vec<IfgProductEntry>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct IfgManifestListResponse {
    pub stacks: Vec<IfgStackSummary>,
    pub manifest_path: String,
    pub reconciled_hyp3_count: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IfgImportLocalDirRequest {
    pub dir_path: String,
    #[serde(default)]
    pub stack_name: Option<String>,
    #[serde(default)]
    pub conda_env_path: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IfgVerifyStackRequest {
    pub stack_id: String,
    #[serde(default)]
    pub check_checksums: Option<bool>,
    #[serde(default)]
    pub conda_env_path: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct IfgPrepareWorkspaceRequest {
    pub stack_id: String,
    #[serde(default)]
    pub workspace_dir: Option<String>,
    #[serde(default)]
    pub use_gacos: bool,
    #[serde(default)]
    pub tropo_method: Option<Hyp3MintpyTropoMethod>,
    #[serde(default)]
    pub unwrap_error_method: Option<Hyp3MintpyUnwrapErrorMethod>,
    #[serde(default)]
    pub coherence_threshold: Option<f64>,
    #[serde(default)]
    pub reference_lalo: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct IfgPrepareWorkspaceResult {
    pub stack_id: String,
    pub effective_input_dir: String,
    pub workspace_dir: String,
    pub unpacked_pair_count: usize,
    pub total_pair_count: usize,
    pub valid_bperp_count: usize,
    pub cfg_path: String,
    pub prep_script_path: String,
    pub bperp_file_path: String,
    pub plot_script_path: String,
    pub run_script_sh_path: String,
    pub run_script_ps1_path: String,
    pub generated_files: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IfgOpenDirRequest {
    #[serde(default)]
    pub stack_id: Option<String>,
    #[serde(default)]
    pub workspace_dir: Option<String>,
    #[serde(default)]
    pub dir_path: Option<String>,
}

fn load_manifest_store_unlocked(data_dir: &Path) -> Result<IfgManifestPersistedStore, ShellError> {
    let path = data_dir.join(IFG_MANIFEST_FILENAME);
    if !path.is_file() {
        return Ok(IfgManifestPersistedStore {
            schema_version: IFG_MANIFEST_SCHEMA_VERSION,
            ..IfgManifestPersistedStore::default()
        });
    }
    let text = fs::read_to_string(&path).map_err(|e| {
        shell_err(
            "IFG_MANIFEST_READ",
            &format!("读取干涉产品清单文件失败: {e}"),
        )
    })?;
    serde_json::from_str(&text).map_err(|e| {
        shell_err(
            "IFG_MANIFEST_DECODE",
            &format!("解析干涉产品清单文件失败: {e}"),
        )
    })
}

fn is_insar_job_type(jt: &Hyp3JobType) -> bool {
    matches!(
        jt,
        Hyp3JobType::InsarGamma | Hyp3JobType::InsarIsceBurst | Hyp3JobType::InsarIsceMultiBurst
    )
}

fn hyp3_product_id(deployment: Hyp3Deployment, job_id: &str, filename: &str) -> String {
    format!(
        "hyp3:{}:{job_id}:{}",
        deployment.as_str(),
        sha256_hex8(filename)
    )
}

fn hyp3_dismiss_key(deployment: Hyp3Deployment, job_id: &str, filename: &str) -> String {
    format!("{}:{job_id}:{filename}", deployment.as_str())
}

fn hyp3_dismiss_key_from_entry(entry: &IfgProductEntry) -> String {
    let dep = entry.source_deployment.as_deref().unwrap_or("basic");
    let jid = entry.source_job_id.as_deref().unwrap_or("");
    format!("{dep}:{jid}:{}", entry.display_name)
}

fn sha256_hex12(input: &str) -> String {
    let digest = Sha256::digest(input.as_bytes());
    format!("{:x}", digest).chars().take(12).collect()
}

fn sha256_file_hex(path: &Path) -> Result<(String, u64), ShellError> {
    let meta = fs::symlink_metadata(path)
        .map_err(|e| shell_err("IFG_IO_ERROR", &format!("无法读取文件信息: {e}")))?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(shell_err(
            "IFG_SYMLINK_BLOCKED",
            "拒绝校验符号链接或非普通文件",
        ));
    }
    let mut f = File::open(path)
        .map_err(|e| shell_err("IFG_IO_ERROR", &format!("打开文件计算校验和失败: {e}")))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let n = f
            .read(&mut buf)
            .map_err(|e| shell_err("IFG_IO_ERROR", &format!("读取文件内容失败: {e}")))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total = total.saturating_add(n as u64);
    }
    Ok((format!("{:x}", hasher.finalize()), total))
}

fn sha256_dir_hex(dir: &Path) -> Result<(String, u64), ShellError> {
    let sym = fs::symlink_metadata(dir)
        .map_err(|e| shell_err("IFG_IO_ERROR", &format!("无法读取目录信息: {e}")))?;
    if sym.file_type().is_symlink() || !sym.is_dir() {
        return Err(shell_err(
            "IFG_SYMLINK_BLOCKED",
            "拒绝校验符号链接或非目录路径",
        ));
    }
    let mut files: Vec<(String, PathBuf, u64)> = Vec::new();
    let rd =
        fs::read_dir(dir).map_err(|e| shell_err("IFG_IO_ERROR", &format!("读取目录失败: {e}")))?;
    for ent in rd.flatten() {
        let p = ent.path();
        let Some(name) = p.file_name().and_then(|s| s.to_str()).map(str::to_owned) else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        let lower = name.to_ascii_lowercase();
        if !(lower.ends_with(".tif")
            || lower.ends_with(".tiff")
            || lower.ends_with(".txt")
            || lower.ends_with(".nc")
            || lower.ends_with(".h5")
            || lower.ends_with(".csv"))
        {
            continue;
        }
        let Ok(m) = fs::symlink_metadata(&p) else {
            continue;
        };
        if m.file_type().is_symlink() || !m.is_file() {
            continue;
        }
        files.push((name, p, m.len()));
    }
    files.sort_by_key(|entry| entry.0.to_ascii_lowercase());

    let mut hasher = Sha256::new();
    let mut total = 0u64;
    let mut buf = [0u8; 64 * 1024];
    for (name, p, len) in files {
        hasher.update(format!("{name}:{len}:").as_bytes());
        let mut f = File::open(&p)
            .map_err(|e| shell_err("IFG_IO_ERROR", &format!("读取产物文件失败: {e}")))?;
        loop {
            let n = f
                .read(&mut buf)
                .map_err(|e| shell_err("IFG_IO_ERROR", &format!("读取产物文件失败: {e}")))?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            total = total.saturating_add(n as u64);
        }
    }
    Ok((format!("{:x}", hasher.finalize()), total))
}

fn is_ignored_auxiliary_filename(name: &str) -> bool {
    let base = name.rsplit('/').next().unwrap_or(name);
    base.starts_with("._")
        || base.starts_with('.')
        || base.ends_with(".tmp")
        || base.ends_with(".part")
}

pub fn classify_ifg_layer_names(entry_names: &[String]) -> IfgLayerPresence {
    let mut p = IfgLayerPresence::default();
    for raw in entry_names {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.ends_with('/') || is_ignored_auxiliary_filename(trimmed) {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        let base = lower.rsplit('/').next().unwrap_or(&lower);
        if base.ends_with(".txt") && !base.ends_with("readme.md.txt") {
            p.metadata_txt = true;
            continue;
        }
        if !(base.ends_with(".tif") || base.ends_with(".tiff")) {
            continue;
        }
        let mut stem = base
            .strip_suffix(".tiff")
            .or_else(|| base.strip_suffix(".tif"))
            .unwrap_or(base);
        // Normalize optional clip suffix produced by pre-aligned stacks
        if let Some(s) = stem.strip_suffix("_clipped") {
            stem = s;
        } else if let Some(s) = stem.strip_suffix("_clip") {
            stem = s;
        }
        if stem.ends_with("_unw_phase") {
            p.unw_phase = true;
        } else if stem.ends_with("_corr") {
            p.corr = true;
        } else if stem.ends_with("_dem") {
            p.dem = true;
        } else if stem.ends_with("_lv_theta") {
            p.lv_theta = true;
        } else if stem.ends_with("_lv_phi") {
            p.lv_phi = true;
        } else if stem.ends_with("_conncomp") {
            p.conncomp = true;
        } else if stem.ends_with("_water_mask") {
            p.water_mask = true;
        } else if stem.ends_with("_wrapped_phase") {
            p.wrapped_phase = true;
        }
    }

    if !p.unw_phase {
        p.missing_required.push("unw_phase".to_owned());
    }
    if !p.corr {
        p.missing_required.push("corr".to_owned());
    }
    if !p.dem {
        p.missing_required.push("dem".to_owned());
    }
    if !p.lv_theta {
        p.missing_required.push("lv_theta".to_owned());
    }
    if !p.conncomp {
        p.missing_optional.push("conncomp".to_owned());
    }
    if !p.lv_phi {
        p.missing_optional.push("lv_phi".to_owned());
    }
    if !p.water_mask {
        p.missing_optional.push("water_mask".to_owned());
    }
    p.mintpy_ready = p.missing_required.is_empty();
    p
}

fn parse_pair_dates_from_text_or_name(
    txt: Option<&ParsedHyp3TxtMetadata>,
    fallback_name: &str,
) -> (Option<String>, Option<String>, Option<i64>) {
    let mut d1 = txt.and_then(|m| m.reference_date.clone());
    let mut d2 = txt.and_then(|m| m.secondary_date.clone());

    if d1.is_none() || d2.is_none() {
        let extracted = extract_two_ymd8(fallback_name);
        if let Some((a, b)) = extracted {
            d1 = Some(a);
            d2 = Some(b);
        }
    }

    let dt = match (&d1, &d2) {
        (Some(a), Some(b)) => {
            match (
                NaiveDate::parse_from_str(a, "%Y%m%d"),
                NaiveDate::parse_from_str(b, "%Y%m%d"),
            ) {
                (Ok(da), Ok(db)) => Some((db - da).num_days().abs()),
                _ => None,
            }
        }
        _ => None,
    };

    (d1, d2, dt)
}

fn extract_two_ymd8(name: &str) -> Option<(String, String)> {
    let mut found: Vec<String> = Vec::new();
    let bytes = name.as_bytes();
    let mut i = 0;
    while i + 8 <= bytes.len() {
        let prev_is_digit = i > 0 && bytes[i - 1].is_ascii_digit();
        let next_is_digit = i + 8 < bytes.len() && bytes[i + 8].is_ascii_digit();
        if !prev_is_digit
            && !next_is_digit
            && (bytes[i] == b'2' || bytes[i] == b'1')
            && bytes[i..i + 8].iter().all(u8::is_ascii_digit)
        {
            if let Ok(cand) = std::str::from_utf8(&bytes[i..i + 8]) {
                if NaiveDate::parse_from_str(cand, "%Y%m%d").is_ok() {
                    found.push(cand.to_owned());
                    if found.len() == 2 {
                        return Some((found[0].clone(), found[1].clone()));
                    }
                    i += 8;
                    continue;
                }
            }
        }
        i += 1;
    }
    None
}

struct ZipInspectOutcome {
    layers: IfgLayerPresence,
    date1: Option<String>,
    date2: Option<String>,
    temporal_baseline_days: Option<i64>,
    bperp_m: Option<f64>,
}

fn inspect_zip_for_manifest(
    zip_path: &Path,
    display_name: &str,
) -> Result<ZipInspectOutcome, ShellError> {
    let sym = fs::symlink_metadata(zip_path)
        .map_err(|e| shell_err("IFG_IO_ERROR", &format!("检查 ZIP 状态失败: {e}")))?;
    if sym.file_type().is_symlink() || !sym.is_file() {
        return Err(shell_err(
            "IFG_SYMLINK_BLOCKED",
            "拒绝读取符号链接形式的 ZIP 归档",
        ));
    }
    let file = File::open(zip_path)
        .map_err(|e| shell_err("IFG_ZIP_OPEN", &format!("打开 ZIP 归档失败: {e}")))?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|e| shell_err("IFG_ZIP_CORRUPT", &format!("ZIP 归档损坏或无效: {e}")))?;
    if archive.len() > MAX_ZIP_ENTRIES_PER_ARCHIVE {
        return Err(shell_err(
            "IFG_ZIP_TOO_MANY_ENTRIES",
            "压缩包条目数量超出安全上限",
        ));
    }

    let mut names = Vec::with_capacity(archive.len());
    let mut txt_idx = None;
    for i in 0..archive.len() {
        let entry = archive
            .by_index(i)
            .map_err(|e| shell_err("IFG_ZIP_CORRUPT", &format!("读取 ZIP 条目失败: {e}")))?;
        if entry.encrypted() {
            return Err(shell_err("IFG_ZIP_ENCRYPTED", "不支持加密 ZIP 压缩包"));
        }
        if is_zip_entry_symlink(&entry) {
            return Err(shell_err("IFG_SYMLINK_BLOCKED", "不支持包含符号链接的 ZIP"));
        }
        let entry_name = entry
            .name()
            .map_err(|e| shell_err("IFG_ZIP_CORRUPT", &format!("读取 ZIP 条目名失败: {e}")))?;
        safe_enclosed_zip_relpath(entry_name.as_ref())?;
        if entry.is_dir() {
            continue;
        }
        let name = entry_name.into_owned();
        let lower = name.to_ascii_lowercase();
        if txt_idx.is_none() && lower.ends_with(".txt") && !lower.ends_with("readme.md.txt") {
            txt_idx = Some(i);
        }
        names.push(name);
    }

    let parsed_txt = if let Some(idx) = txt_idx {
        let entry = archive
            .by_index(idx)
            .map_err(|e| shell_err("IFG_ZIP_CORRUPT", &format!("读取元数据失败: {e}")))?;
        read_bounded_zip_entry(entry, MAX_INSPECT_TXT_BYTES)
            .ok()
            .map(|bytes| parse_hyp3_metadata_txt(&String::from_utf8_lossy(&bytes)))
    } else {
        None
    };

    let layers = classify_ifg_layer_names(&names);
    let (d1, d2, dt) = parse_pair_dates_from_text_or_name(parsed_txt.as_ref(), display_name);
    Ok(ZipInspectOutcome {
        layers,
        date1: d1,
        date2: d2,
        temporal_baseline_days: dt,
        bperp_m: parsed_txt.and_then(|m| m.bperp_m),
    })
}

fn inspect_extracted_dir_for_manifest(
    dir: &Path,
    display_name: &str,
) -> Result<ZipInspectOutcome, ShellError> {
    let sym = fs::symlink_metadata(dir)
        .map_err(|e| shell_err("IFG_IO_ERROR", &format!("检查目录状态失败: {e}")))?;
    if sym.file_type().is_symlink() || !sym.is_dir() {
        return Err(shell_err("IFG_SYMLINK_BLOCKED", "拒绝读取符号链接目录"));
    }
    let mut names = Vec::new();
    let mut txt_path: Option<PathBuf> = None;
    let rd = fs::read_dir(dir)
        .map_err(|e| shell_err("IFG_IO_ERROR", &format!("读取目录内容失败: {e}")))?;
    for ent in rd.flatten() {
        let p = ent.path();
        let Ok(m) = fs::symlink_metadata(&p) else {
            continue;
        };
        if m.file_type().is_symlink() || !m.is_file() {
            continue;
        }
        let Some(fname) = p.file_name().and_then(|s| s.to_str()).map(str::to_owned) else {
            continue;
        };
        if fname.starts_with('.') {
            continue;
        }
        let lower = fname.to_ascii_lowercase();
        if txt_path.is_none() && lower.ends_with(".txt") && !lower.ends_with("readme.md.txt") {
            txt_path = Some(p);
        }
        names.push(fname);
    }

    let parsed_txt = txt_path
        .as_deref()
        .and_then(|tp| fs::read_to_string(tp).ok())
        .map(|txt| parse_hyp3_metadata_txt(&txt));
    let layers = classify_ifg_layer_names(&names);
    let (d1, d2, dt) = parse_pair_dates_from_text_or_name(parsed_txt.as_ref(), display_name);
    Ok(ZipInspectOutcome {
        layers,
        date1: d1,
        date2: d2,
        temporal_baseline_days: dt,
        bperp_m: parsed_txt.and_then(|m| m.bperp_m),
    })
}

#[allow(clippy::too_many_arguments)]
fn build_hyp3_product_entry(
    product_id: &str,
    stack_id: &str,
    deployment: Hyp3Deployment,
    job_id: &str,
    job_type: &Hyp3JobType,
    batch_name: &str,
    filename: &str,
    zip_path: &Path,
    recorded_bytes: u64,
    registered_at: &str,
) -> IfgProductEntry {
    let exists = fs::symlink_metadata(zip_path)
        .map(|m| !m.file_type().is_symlink() && m.is_file())
        .unwrap_or(false);

    if !exists {
        let (d1, d2, dt) = parse_pair_dates_from_text_or_name(None, filename);
        return IfgProductEntry {
            product_id: product_id.to_owned(),
            stack_id: stack_id.to_owned(),
            source_kind: IfgSourceKind::Hyp3,
            display_name: filename.to_owned(),
            original_zip_path: Some(zip_path.to_string_lossy().into_owned()),
            unpacked_dir: None,
            product_file_path: None,
            product_level_tag: None,
            checksum_sha256: None,
            size_bytes: recorded_bytes,
            date1: d1,
            date2: d2,
            temporal_baseline_days: dt,
            job_type: Some(job_type.as_str().to_owned()),
            source_job_id: Some(job_id.to_owned()),
            source_deployment: Some(deployment.as_str().to_owned()),
            source_batch_name: Some(batch_name.to_owned()),
            bperp_m: None,
            layers: IfgLayerPresence::default(),
            disk_status: IfgDiskStatus::MissingSource,
            original_zip_exists: false,
            unpacked_dir_exists: false,
            status_detail: Some("原始 ZIP 文件不存在或已移动".to_owned()),
            registered_at: registered_at.to_owned(),
            last_verified_at: None,
        };
    }

    let sha_res = sha256_file_hex(zip_path);
    let inspect_res = inspect_zip_for_manifest(zip_path, filename);
    let (checksum, actual_bytes) = match sha_res {
        Ok((hex, len)) => (Some(hex), len),
        Err(_) => (None, recorded_bytes),
    };

    match inspect_res {
        Ok(outcome) => {
            let status = if outcome.layers.mintpy_ready {
                IfgDiskStatus::Ready
            } else {
                IfgDiskStatus::IncompleteLayers
            };
            let detail = if outcome.layers.mintpy_ready {
                None
            } else {
                Some(format!(
                    "缺少必填图层: {}",
                    outcome.layers.missing_required.join(", ")
                ))
            };
            IfgProductEntry {
                product_id: product_id.to_owned(),
                stack_id: stack_id.to_owned(),
                source_kind: IfgSourceKind::Hyp3,
                display_name: filename.to_owned(),
                original_zip_path: Some(zip_path.to_string_lossy().into_owned()),
                unpacked_dir: None,
                product_file_path: None,
                product_level_tag: None,
                checksum_sha256: checksum,
                size_bytes: actual_bytes,
                date1: outcome.date1,
                date2: outcome.date2,
                temporal_baseline_days: outcome.temporal_baseline_days,
                job_type: Some(job_type.as_str().to_owned()),
                source_job_id: Some(job_id.to_owned()),
                source_deployment: Some(deployment.as_str().to_owned()),
                source_batch_name: Some(batch_name.to_owned()),
                bperp_m: outcome.bperp_m,
                layers: outcome.layers,
                disk_status: status,
                original_zip_exists: true,
                unpacked_dir_exists: false,
                status_detail: detail,
                registered_at: registered_at.to_owned(),
                last_verified_at: Some(now_rfc3339()),
            }
        }
        Err(err) => {
            let (d1, d2, dt) = parse_pair_dates_from_text_or_name(None, filename);
            IfgProductEntry {
                product_id: product_id.to_owned(),
                stack_id: stack_id.to_owned(),
                source_kind: IfgSourceKind::Hyp3,
                display_name: filename.to_owned(),
                original_zip_path: Some(zip_path.to_string_lossy().into_owned()),
                unpacked_dir: None,
                product_file_path: None,
                product_level_tag: None,
                checksum_sha256: checksum,
                size_bytes: actual_bytes,
                date1: d1,
                date2: d2,
                temporal_baseline_days: dt,
                job_type: Some(job_type.as_str().to_owned()),
                source_job_id: Some(job_id.to_owned()),
                source_deployment: Some(deployment.as_str().to_owned()),
                source_batch_name: Some(batch_name.to_owned()),
                bperp_m: None,
                layers: IfgLayerPresence::default(),
                disk_status: IfgDiskStatus::Corrupt,
                original_zip_exists: true,
                unpacked_dir_exists: false,
                status_detail: err.context,
                registered_at: registered_at.to_owned(),
                last_verified_at: Some(now_rfc3339()),
            }
        }
    }
}

fn infer_stack_kind_and_family(products: &[IfgProductEntry]) -> (IfgSourceKind, IfgProductFamily) {
    let mut kinds: HashSet<IfgSourceKind> = HashSet::new();
    for p in products {
        kinds.insert(p.source_kind);
    }
    if kinds.len() == 1 {
        if let Some(only) = kinds.iter().next().copied() {
            return (only, default_product_family_for_source(only));
        }
    }
    if kinds.contains(&IfgSourceKind::NisarGunw) {
        return (
            IfgSourceKind::NisarGunw,
            IfgProductFamily::InterferogramStack,
        );
    }
    if kinds.contains(&IfgSourceKind::Opera) && !kinds.contains(&IfgSourceKind::LocalDir) {
        return (IfgSourceKind::Opera, IfgProductFamily::DisplacementProduct);
    }
    if kinds.contains(&IfgSourceKind::Egms) && !kinds.contains(&IfgSourceKind::LocalDir) {
        return (IfgSourceKind::Egms, IfgProductFamily::DisplacementProduct);
    }
    (
        IfgSourceKind::LocalDir,
        IfgProductFamily::InterferogramStack,
    )
}

fn dir_looks_like_licsar_pair(dir: &Path) -> bool {
    let Ok(rd) = fs::read_dir(dir) else {
        return false;
    };
    let mut has_unw = false;
    let mut has_cc = false;
    for ent in rd.flatten() {
        let p = ent.path();
        if let Ok(m) = fs::symlink_metadata(&p) {
            if m.file_type().is_symlink() || !m.is_file() {
                continue;
            }
            if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                if is_ignored_auxiliary_filename(name) {
                    continue;
                }
                let lower = name.to_ascii_lowercase();
                if lower.ends_with(".geo.unw.tif") || lower.ends_with(".geo.unw.tiff") {
                    has_unw = true;
                } else if lower.ends_with(".geo.cc.tif") || lower.ends_with(".geo.cc.tiff") {
                    has_cc = true;
                }
            }
        }
    }
    has_unw && has_cc
}

fn classify_single_file_external_product(
    filename: &str,
) -> Option<(IfgSourceKind, Option<&'static str>)> {
    if is_ignored_auxiliary_filename(filename) {
        return None;
    }
    let lower = filename.to_ascii_lowercase();
    if let Some(meta) = crate::nisar_l2_adapter::parse_nisar_gunw_filename(filename) {
        let tag = if meta.is_mosaic_subset {
            "NISAR L2 GUNW Mosaic Subset"
        } else if meta.is_subset {
            "NISAR L2 GUNW Subset"
        } else {
            "NISAR L2 GUNW"
        };
        return Some((IfgSourceKind::NisarGunw, Some(tag)));
    }
    if lower.starts_with("s1-gunw-") && lower.ends_with(".nc") {
        return Some((IfgSourceKind::AriaGunw, Some("ARIA S1 GUNW")));
    }
    if lower.starts_with("opera_l3_disp-s1_") && (lower.ends_with(".h5") || lower.ends_with(".nc"))
    {
        return Some((IfgSourceKind::Opera, Some("L3 DISP-S1")));
    }
    if lower.starts_with("egms_l2a_") && lower.ends_with(".csv") {
        return Some((IfgSourceKind::Egms, Some("L2A Basic")));
    }
    if lower.starts_with("egms_l2b_") && lower.ends_with(".csv") {
        return Some((IfgSourceKind::Egms, Some("L2B Calibrated")));
    }
    if lower.starts_with("egms_l3_")
        && (lower.ends_with(".tif") || lower.ends_with(".tiff") || lower.ends_with(".csv"))
    {
        return Some((IfgSourceKind::Egms, Some("L3 Ortho")));
    }
    None
}

fn build_single_file_external_entry(
    file_path: &Path,
    canon_str: &str,
    stack_id: &str,
    filename: &str,
    source_kind: IfgSourceKind,
    level_tag: Option<&'static str>,
    now: &str,
) -> IfgProductEntry {
    let product_id = format!("local:{}", sha256_hex12(canon_str));
    let (checksum, size_bytes) = sha256_file_hex(file_path)
        .map(|(h, sz)| (Some(h), sz))
        .unwrap_or((None, 0));
    let (date1, date2, temporal_baseline_days, job_type, layers) =
        if source_kind == IfgSourceKind::NisarGunw {
            let meta = crate::nisar_l2_adapter::parse_nisar_gunw_filename(filename);
            let (d1, d2, dt) = meta
                .as_ref()
                .map(|m| (m.date1.clone(), m.date2.clone(), m.temporal_baseline_days))
                .unwrap_or_else(|| parse_pair_dates_from_text_or_name(None, filename));
            let jt = meta.as_ref().map(|m| {
                let dir_short = match m.pass_direction.as_deref() {
                    Some("ASCENDING") => "ASC",
                    Some("DESCENDING") => "DESC",
                    _ => "UNK",
                };
                format!("NISAR_{}_GUNW_{dir_short}", m.band.as_str())
            });
            let ly = IfgLayerPresence {
                unw_phase: true,
                corr: true,
                dem: true,
                lv_theta: true,
                lv_phi: true,
                conncomp: true,
                mintpy_ready: true,
                ..Default::default()
            };
            (d1, d2, dt, jt, ly)
        } else {
            let (d1, d2, dt) = parse_pair_dates_from_text_or_name(None, filename);
            (d1, d2, dt, None, IfgLayerPresence::default())
        };
    let (status, detail) = if size_bytes > 0 {
        (IfgDiskStatus::Ready, None)
    } else {
        (
            IfgDiskStatus::Corrupt,
            Some("外部产品文件大小为 0 字节".to_owned()),
        )
    };
    IfgProductEntry {
        product_id,
        stack_id: stack_id.to_owned(),
        source_kind,
        display_name: filename.to_owned(),
        original_zip_path: None,
        unpacked_dir: None,
        product_file_path: Some(canon_str.to_owned()),
        product_level_tag: level_tag.map(str::to_owned),
        checksum_sha256: checksum,
        size_bytes,
        date1,
        date2,
        temporal_baseline_days,
        job_type,
        source_job_id: None,
        source_deployment: None,
        source_batch_name: None,
        bperp_m: None,
        layers,
        disk_status: status,
        original_zip_exists: false,
        unpacked_dir_exists: false,
        status_detail: detail,
        registered_at: now.to_owned(),
        last_verified_at: Some(now.to_owned()),
    }
}

fn build_local_licsar_entry(
    dir: &Path,
    stack_id: &str,
    display_name: &str,
    now: &str,
) -> Result<Option<IfgProductEntry>, ShellError> {
    if !dir_looks_like_licsar_pair(dir) {
        return Ok(None);
    }
    let canon_dir = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let canon_str = canon_dir.to_string_lossy().into_owned();
    let product_id = format!("local:{}", sha256_hex12(&canon_str));
    let (checksum, size_bytes) = sha256_dir_hex(&canon_dir)
        .map(|(h, sz)| (Some(h), sz))
        .unwrap_or((None, 0));
    let (date1, date2, temporal_baseline_days) =
        parse_pair_dates_from_text_or_name(None, display_name);
    let layers = IfgLayerPresence {
        unw_phase: true,
        corr: true,
        mintpy_ready: false,
        ..Default::default()
    };

    Ok(Some(IfgProductEntry {
        product_id,
        stack_id: stack_id.to_owned(),
        source_kind: IfgSourceKind::Licsar,
        display_name: display_name.to_owned(),
        original_zip_path: None,
        unpacked_dir: Some(canon_str),
        product_file_path: None,
        product_level_tag: Some("COMET-LiCSAR".to_owned()),
        checksum_sha256: checksum,
        size_bytes,
        date1,
        date2,
        temporal_baseline_days,
        job_type: None,
        source_job_id: None,
        source_deployment: None,
        source_batch_name: None,
        bperp_m: None,
        layers,
        disk_status: IfgDiskStatus::Ready,
        original_zip_exists: false,
        unpacked_dir_exists: true,
        status_detail: None,
        registered_at: now.to_owned(),
        last_verified_at: Some(now.to_owned()),
    }))
}

fn dir_looks_like_pair(dir: &Path) -> bool {
    let Ok(rd) = fs::read_dir(dir) else {
        return false;
    };
    for ent in rd.flatten() {
        let p = ent.path();
        if let Ok(m) = fs::symlink_metadata(&p) {
            if m.file_type().is_symlink() || !m.is_file() {
                continue;
            }
            if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                if is_ignored_auxiliary_filename(name) {
                    continue;
                }
                let lower = name.to_ascii_lowercase();
                if (lower.ends_with(".tif") || lower.ends_with(".tiff"))
                    && (lower.contains("_unw_phase")
                        || lower.contains("_corr")
                        || lower.contains("_dem")
                        || lower.contains("_lv_theta")
                        || lower.contains("_lv_phi")
                        || lower.contains("_conncomp")
                        || lower.contains("_wrapped_phase")
                        || lower.contains("_water_mask"))
                {
                    return true;
                }
            }
        }
    }
    false
}

fn scan_local_directory_products(
    canon_root: &Path,
    stack_id: &str,
) -> Result<Vec<IfgProductEntry>, ShellError> {
    let mut results: Vec<IfgProductEntry> = Vec::new();
    let mut seen_pair_paths: HashSet<String> = HashSet::new();
    let mut scanned = 0usize;
    let now = now_rfc3339();

    // 1. Check if root itself is a flat single-pair folder containing GeoTIFFs directly
    if dir_looks_like_pair(canon_root) {
        let display_name = canon_root
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("local_pair")
            .to_owned();
        if let Some(entry) = build_local_extracted_entry(canon_root, stack_id, &display_name, &now)?
        {
            seen_pair_paths.insert(canon_root.to_string_lossy().into_owned());
            results.push(entry);
        }
    } else if dir_looks_like_licsar_pair(canon_root) {
        let display_name = canon_root
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("licsar_pair")
            .to_owned();
        if let Some(entry) = build_local_licsar_entry(canon_root, stack_id, &display_name, &now)? {
            seen_pair_paths.insert(canon_root.to_string_lossy().into_owned());
            results.push(entry);
        }
    }

    // 2. Check preferred MintPy subdirectories (`aligned`, `interferograms`, `hyp3`) first
    // so an aligned workspace does not double-count raw interferograms.
    for sub in ["aligned", "interferograms", "hyp3"] {
        let sub_path = canon_root.join(sub);
        if let Ok(sym) = fs::symlink_metadata(&sub_path) {
            if !sym.file_type().is_symlink() && sym.is_dir() {
                let mut sub_entries = Vec::new();
                collect_pair_dirs_in_parent(
                    &sub_path,
                    stack_id,
                    &now,
                    &mut sub_entries,
                    &mut scanned,
                )?;
                if !sub_entries.is_empty() {
                    for entry in sub_entries {
                        if let Some(ref ud) = entry.unpacked_dir {
                            seen_pair_paths.insert(ud.clone());
                        }
                        results.push(entry);
                    }
                    break;
                }
            }
        }
    }

    // 3. Scan direct child directories and bounded subdirectories for `.zip`, pair dirs, and standard EO products
    collect_zips_and_pair_dirs(
        canon_root,
        stack_id,
        0,
        &now,
        &mut scanned,
        &mut seen_pair_paths,
        &mut results,
    )?;

    results.sort_by(|a, b| a.display_name.cmp(&b.display_name));
    Ok(results)
}

fn collect_pair_dirs_in_parent(
    parent: &Path,
    stack_id: &str,
    now: &str,
    out: &mut Vec<IfgProductEntry>,
    scanned: &mut usize,
) -> Result<(), ShellError> {
    let Ok(rd) = fs::read_dir(parent) else {
        return Ok(());
    };
    let mut children: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    children.sort();
    for child in children {
        if *scanned >= MAX_LOCAL_SCAN_ENTRIES {
            break;
        }
        *scanned += 1;
        let Ok(sym) = fs::symlink_metadata(&child) else {
            continue;
        };
        if sym.file_type().is_symlink() || !sym.is_dir() {
            continue;
        }
        let Some(fname) = child.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if fname.starts_with('.')
            || matches!(
                fname,
                "inputs" | "pic" | "derived" | "exports" | "mintpy" | "__pycache__"
            )
        {
            continue;
        }
        if dir_looks_like_pair(&child) {
            if let Some(entry) = build_local_extracted_entry(&child, stack_id, fname, now)? {
                out.push(entry);
            }
        } else if dir_looks_like_licsar_pair(&child) {
            if let Some(entry) = build_local_licsar_entry(&child, stack_id, fname, now)? {
                out.push(entry);
            }
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn collect_zips_and_pair_dirs(
    dir: &Path,
    stack_id: &str,
    depth: usize,
    now: &str,
    scanned: &mut usize,
    seen_paths: &mut HashSet<String>,
    out: &mut Vec<IfgProductEntry>,
) -> Result<(), ShellError> {
    if depth > MAX_LOCAL_SCAN_DEPTH || *scanned >= MAX_LOCAL_SCAN_ENTRIES {
        return Ok(());
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return Ok(());
    };
    let mut children: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    children.sort();
    for child in children {
        if *scanned >= MAX_LOCAL_SCAN_ENTRIES {
            break;
        }
        *scanned += 1;
        let Ok(sym) = fs::symlink_metadata(&child) else {
            continue;
        };
        if sym.file_type().is_symlink() {
            continue;
        }
        let Some(fname) = child.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if is_ignored_auxiliary_filename(fname) {
            continue;
        }
        if sym.is_file() {
            if fname.to_ascii_lowercase().ends_with(".zip") {
                let canon_str = fs::canonicalize(&child)
                    .unwrap_or_else(|_| child.clone())
                    .to_string_lossy()
                    .into_owned();
                if seen_paths.insert(canon_str.clone()) {
                    let entry = build_local_zip_entry(&child, &canon_str, stack_id, fname, now);
                    out.push(entry);
                }
            } else if let Some((kind, level_tag)) = classify_single_file_external_product(fname) {
                let canon_str = fs::canonicalize(&child)
                    .unwrap_or_else(|_| child.clone())
                    .to_string_lossy()
                    .into_owned();
                if seen_paths.insert(canon_str.clone()) {
                    let entry = build_single_file_external_entry(
                        &child, &canon_str, stack_id, fname, kind, level_tag, now,
                    );
                    out.push(entry);
                }
            }
            continue;
        }
        if sym.is_dir() {
            if matches!(
                fname,
                "inputs"
                    | "pic"
                    | "derived"
                    | "exports"
                    | "mintpy"
                    | "__pycache__"
                    | "aligned"
                    | "interferograms"
                    | "hyp3"
            ) {
                continue;
            }
            if dir_looks_like_pair(&child) {
                let canon_str = fs::canonicalize(&child)
                    .unwrap_or_else(|_| child.clone())
                    .to_string_lossy()
                    .into_owned();
                if seen_paths.insert(canon_str) {
                    if let Some(entry) = build_local_extracted_entry(&child, stack_id, fname, now)?
                    {
                        out.push(entry);
                        continue;
                    }
                }
            } else if dir_looks_like_licsar_pair(&child) {
                let canon_str = fs::canonicalize(&child)
                    .unwrap_or_else(|_| child.clone())
                    .to_string_lossy()
                    .into_owned();
                if seen_paths.insert(canon_str) {
                    if let Some(entry) = build_local_licsar_entry(&child, stack_id, fname, now)? {
                        out.push(entry);
                        continue;
                    }
                }
            }
            collect_zips_and_pair_dirs(&child, stack_id, depth + 1, now, scanned, seen_paths, out)?;
        }
    }
    Ok(())
}

fn build_local_zip_entry(
    zip_path: &Path,
    canon_str: &str,
    stack_id: &str,
    filename: &str,
    now: &str,
) -> IfgProductEntry {
    let product_id = format!("local:{}", sha256_hex12(canon_str));
    let (checksum, size_bytes) = sha256_file_hex(zip_path)
        .map(|(h, sz)| (Some(h), sz))
        .unwrap_or((None, 0));
    match inspect_zip_for_manifest(zip_path, filename) {
        Ok(outcome) => {
            let status = if outcome.layers.mintpy_ready {
                IfgDiskStatus::Ready
            } else {
                IfgDiskStatus::IncompleteLayers
            };
            let detail = if outcome.layers.mintpy_ready {
                None
            } else {
                Some(format!(
                    "缺少必填图层: {}",
                    outcome.layers.missing_required.join(", ")
                ))
            };
            IfgProductEntry {
                product_id,
                stack_id: stack_id.to_owned(),
                source_kind: IfgSourceKind::LocalDir,
                display_name: filename.to_owned(),
                original_zip_path: Some(canon_str.to_owned()),
                unpacked_dir: None,
                product_file_path: None,
                product_level_tag: None,
                checksum_sha256: checksum,
                size_bytes,
                date1: outcome.date1,
                date2: outcome.date2,
                temporal_baseline_days: outcome.temporal_baseline_days,
                job_type: None,
                source_job_id: None,
                source_deployment: None,
                source_batch_name: None,
                bperp_m: outcome.bperp_m,
                layers: outcome.layers,
                disk_status: status,
                original_zip_exists: true,
                unpacked_dir_exists: false,
                status_detail: detail,
                registered_at: now.to_owned(),
                last_verified_at: Some(now.to_owned()),
            }
        }
        Err(err) => {
            let (d1, d2, dt) = parse_pair_dates_from_text_or_name(None, filename);
            IfgProductEntry {
                product_id,
                stack_id: stack_id.to_owned(),
                source_kind: IfgSourceKind::LocalDir,
                display_name: filename.to_owned(),
                original_zip_path: Some(canon_str.to_owned()),
                unpacked_dir: None,
                product_file_path: None,
                product_level_tag: None,
                checksum_sha256: checksum,
                size_bytes,
                date1: d1,
                date2: d2,
                temporal_baseline_days: dt,
                job_type: None,
                source_job_id: None,
                source_deployment: None,
                source_batch_name: None,
                bperp_m: None,
                layers: IfgLayerPresence::default(),
                disk_status: IfgDiskStatus::Corrupt,
                original_zip_exists: true,
                unpacked_dir_exists: false,
                status_detail: err.context,
                registered_at: now.to_owned(),
                last_verified_at: Some(now.to_owned()),
            }
        }
    }
}

fn build_local_extracted_entry(
    dir: &Path,
    stack_id: &str,
    display_name: &str,
    now: &str,
) -> Result<Option<IfgProductEntry>, ShellError> {
    let outcome = inspect_extracted_dir_for_manifest(dir, display_name)?;
    if !outcome.layers.unw_phase
        && !outcome.layers.corr
        && !outcome.layers.dem
        && !outcome.layers.lv_theta
    {
        return Ok(None);
    }
    let canon_dir = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let canon_str = canon_dir.to_string_lossy().into_owned();
    let product_id = format!("local:{}", sha256_hex12(&canon_str));
    let (checksum, size_bytes) = sha256_dir_hex(&canon_dir)
        .map(|(h, sz)| (Some(h), sz))
        .unwrap_or((None, 0));
    let status = if outcome.layers.mintpy_ready {
        IfgDiskStatus::Ready
    } else {
        IfgDiskStatus::IncompleteLayers
    };
    let detail = if outcome.layers.mintpy_ready {
        None
    } else {
        Some(format!(
            "缺少必填图层: {}",
            outcome.layers.missing_required.join(", ")
        ))
    };

    Ok(Some(IfgProductEntry {
        product_id,
        stack_id: stack_id.to_owned(),
        source_kind: IfgSourceKind::LocalDir,
        display_name: display_name.to_owned(),
        original_zip_path: None,
        unpacked_dir: Some(canon_str),
        product_file_path: None,
        product_level_tag: None,
        checksum_sha256: checksum,
        size_bytes,
        date1: outcome.date1,
        date2: outcome.date2,
        temporal_baseline_days: outcome.temporal_baseline_days,
        job_type: None,
        source_job_id: None,
        source_deployment: None,
        source_batch_name: None,
        bperp_m: outcome.bperp_m,
        layers: outcome.layers,
        disk_status: status,
        original_zip_exists: false,
        unpacked_dir_exists: true,
        status_detail: detail,
        registered_at: now.to_owned(),
        last_verified_at: Some(now.to_owned()),
    }))
}

fn is_external_non_hyp3_entry(entry: &IfgProductEntry) -> bool {
    entry.product_file_path.is_some()
        || matches!(
            entry.source_kind,
            IfgSourceKind::Licsar
                | IfgSourceKind::AriaGunw
                | IfgSourceKind::Opera
                | IfgSourceKind::Egms
        )
}

fn refresh_fast_disk_status(products: &mut [IfgProductEntry]) {
    for entry in products {
        if let Some(file_str) = entry.product_file_path.as_deref() {
            let file_exists = fs::symlink_metadata(file_str)
                .ok()
                .is_some_and(|m| !m.file_type().is_symlink() && m.is_file());
            entry.original_zip_exists = false;
            entry.unpacked_dir_exists = false;
            if entry.disk_status == IfgDiskStatus::Corrupt
                || entry.disk_status == IfgDiskStatus::ChecksumMismatch
            {
                if !file_exists {
                    entry.disk_status = IfgDiskStatus::MissingSource;
                    entry.status_detail = Some("外部产品文件不存在或已移动".to_owned());
                }
                continue;
            }
            if !file_exists {
                entry.disk_status = IfgDiskStatus::MissingSource;
                entry.status_detail = Some("外部产品文件不存在或已移动".to_owned());
            } else {
                entry.disk_status = IfgDiskStatus::Ready;
                entry.status_detail = None;
            }
            continue;
        }

        let zip_exists = entry
            .original_zip_path
            .as_deref()
            .and_then(|p| fs::symlink_metadata(p).ok())
            .is_some_and(|m| !m.file_type().is_symlink() && m.is_file());
        let dir_exists = entry
            .unpacked_dir
            .as_deref()
            .and_then(|p| fs::symlink_metadata(p).ok())
            .is_some_and(|m| !m.file_type().is_symlink() && m.is_dir());

        entry.original_zip_exists = zip_exists;
        entry.unpacked_dir_exists = dir_exists;

        if entry.disk_status == IfgDiskStatus::Corrupt
            || entry.disk_status == IfgDiskStatus::ChecksumMismatch
        {
            // Preserve explicit verify failures if source still exists, until re-verified.
            if !zip_exists && entry.original_zip_path.is_some() {
                entry.disk_status = IfgDiskStatus::MissingSource;
                entry.status_detail = Some("原始 ZIP 文件不存在或已移动".to_owned());
            } else if !dir_exists && entry.original_zip_path.is_none() {
                entry.disk_status = IfgDiskStatus::MissingUnpacked;
                entry.status_detail = Some("产物目录不存在或已移动".to_owned());
            }
            continue;
        }

        if entry.original_zip_path.is_some() && !zip_exists {
            entry.disk_status = IfgDiskStatus::MissingSource;
            entry.status_detail = Some("原始 ZIP 文件不存在或已移动".to_owned());
        } else if entry.original_zip_path.is_none() && !dir_exists {
            entry.disk_status = IfgDiskStatus::MissingUnpacked;
            entry.status_detail = Some("产物目录不存在或已移动".to_owned());
        } else if entry.source_kind == IfgSourceKind::Licsar {
            let licsar_ok = entry
                .unpacked_dir
                .as_deref()
                .is_some_and(|p| dir_looks_like_licsar_pair(Path::new(p)));
            if licsar_ok {
                entry.disk_status = IfgDiskStatus::Ready;
                entry.status_detail = None;
            } else {
                entry.disk_status = IfgDiskStatus::IncompleteLayers;
                entry.status_detail =
                    Some("缺少 COMET-LiCSAR *.geo.unw.tif / *.geo.cc.tif 图层".to_owned());
            }
        } else if !entry.layers.mintpy_ready && !is_external_non_hyp3_entry(entry) {
            entry.disk_status = IfgDiskStatus::IncompleteLayers;
            entry.status_detail = Some(format!(
                "缺少必填图层: {}",
                entry.layers.missing_required.join(", ")
            ));
        } else {
            entry.disk_status = IfgDiskStatus::Ready;
            entry.status_detail = None;
        }
    }
}

fn verify_product_entry_on_disk(entry: &mut IfgProductEntry, check_checksums: bool, now: &str) {
    entry.last_verified_at = Some(now.to_owned());

    if let Some(file_str) = entry.product_file_path.clone() {
        entry.original_zip_exists = false;
        entry.unpacked_dir_exists = false;
        let file_path = Path::new(&file_str);
        let file_exists = fs::symlink_metadata(file_path)
            .ok()
            .is_some_and(|m| !m.file_type().is_symlink() && m.is_file());
        if !file_exists {
            entry.disk_status = IfgDiskStatus::MissingSource;
            entry.status_detail = Some("外部产品文件不存在或已移动".to_owned());
            return;
        }
        if check_checksums {
            match sha256_file_hex(file_path) {
                Ok((actual_sha, len)) => {
                    entry.size_bytes = len;
                    if len == 0 {
                        entry.disk_status = IfgDiskStatus::Corrupt;
                        entry.status_detail = Some("外部产品文件大小为 0 字节".to_owned());
                        return;
                    }
                    if let Some(expected) = entry.checksum_sha256.as_deref() {
                        if expected != actual_sha {
                            entry.disk_status = IfgDiskStatus::ChecksumMismatch;
                            entry.status_detail =
                                Some("外部产品文件 SHA-256 校验与登记记录不一致".to_owned());
                            return;
                        }
                    } else {
                        entry.checksum_sha256 = Some(actual_sha);
                    }
                }
                Err(err) => {
                    entry.disk_status = IfgDiskStatus::Corrupt;
                    entry.status_detail = err.context;
                    return;
                }
            }
        }
        entry.disk_status = IfgDiskStatus::Ready;
        entry.status_detail = None;
        return;
    }

    let zip_exists = entry
        .original_zip_path
        .as_deref()
        .and_then(|p| fs::symlink_metadata(p).ok())
        .is_some_and(|m| !m.file_type().is_symlink() && m.is_file());
    let dir_exists = entry
        .unpacked_dir
        .as_deref()
        .and_then(|p| fs::symlink_metadata(p).ok())
        .is_some_and(|m| !m.file_type().is_symlink() && m.is_dir());

    entry.original_zip_exists = zip_exists;
    entry.unpacked_dir_exists = dir_exists;

    if let Some(zip_str) = entry.original_zip_path.clone() {
        if !zip_exists {
            entry.disk_status = IfgDiskStatus::MissingSource;
            entry.status_detail = Some("原始 ZIP 文件不存在或已移动".to_owned());
            return;
        }
        let zip_path = Path::new(&zip_str);
        if check_checksums {
            match sha256_file_hex(zip_path) {
                Ok((actual_sha, len)) => {
                    entry.size_bytes = len;
                    if let Some(expected) = entry.checksum_sha256.as_deref() {
                        if expected != actual_sha {
                            entry.disk_status = IfgDiskStatus::ChecksumMismatch;
                            entry.status_detail = Some(
                                "ZIP 文件 SHA-256 校验与登记记录不一致，请核查或重新下载"
                                    .to_owned(),
                            );
                            return;
                        }
                    } else {
                        entry.checksum_sha256 = Some(actual_sha);
                    }
                }
                Err(err) => {
                    entry.disk_status = IfgDiskStatus::Corrupt;
                    entry.status_detail = err.context;
                    return;
                }
            }
        }
        match inspect_zip_for_manifest(zip_path, &entry.display_name) {
            Ok(outcome) => {
                entry.layers = outcome.layers;
                if entry.date1.is_none() {
                    entry.date1 = outcome.date1;
                }
                if entry.date2.is_none() {
                    entry.date2 = outcome.date2;
                }
                if entry.temporal_baseline_days.is_none() {
                    entry.temporal_baseline_days = outcome.temporal_baseline_days;
                }
                if entry.bperp_m.is_none() {
                    entry.bperp_m = outcome.bperp_m;
                }
                if entry.layers.mintpy_ready {
                    entry.disk_status = IfgDiskStatus::Ready;
                    entry.status_detail = None;
                } else {
                    entry.disk_status = IfgDiskStatus::IncompleteLayers;
                    entry.status_detail = Some(format!(
                        "缺少必填图层: {}",
                        entry.layers.missing_required.join(", ")
                    ));
                }
            }
            Err(err) => {
                entry.disk_status = IfgDiskStatus::Corrupt;
                entry.status_detail = err.context;
            }
        }
    } else if let Some(dir_str) = entry.unpacked_dir.clone() {
        if !dir_exists {
            entry.disk_status = IfgDiskStatus::MissingUnpacked;
            entry.status_detail = Some("产物目录不存在或已移动".to_owned());
            return;
        }
        let dir_path = Path::new(&dir_str);
        if check_checksums {
            match sha256_dir_hex(dir_path) {
                Ok((actual_sha, len)) => {
                    entry.size_bytes = len;
                    if let Some(expected) = entry.checksum_sha256.as_deref() {
                        if expected != actual_sha {
                            entry.disk_status = IfgDiskStatus::ChecksumMismatch;
                            entry.status_detail =
                                Some("目录产物文件已变动，SHA-256 与初始导入记录不一致".to_owned());
                            return;
                        }
                    } else {
                        entry.checksum_sha256 = Some(actual_sha);
                    }
                }
                Err(err) => {
                    entry.disk_status = IfgDiskStatus::Corrupt;
                    entry.status_detail = err.context;
                    return;
                }
            }
        }
        if entry.source_kind == IfgSourceKind::Licsar {
            if dir_looks_like_licsar_pair(dir_path) {
                entry.disk_status = IfgDiskStatus::Ready;
                entry.status_detail = None;
            } else {
                entry.disk_status = IfgDiskStatus::IncompleteLayers;
                entry.status_detail =
                    Some("缺少 COMET-LiCSAR *.geo.unw.tif / *.geo.cc.tif 图层".to_owned());
            }
            return;
        }
        match inspect_extracted_dir_for_manifest(dir_path, &entry.display_name) {
            Ok(outcome) => {
                entry.layers = outcome.layers;
                if entry.layers.mintpy_ready {
                    entry.disk_status = IfgDiskStatus::Ready;
                    entry.status_detail = None;
                } else {
                    entry.disk_status = IfgDiskStatus::IncompleteLayers;
                    entry.status_detail = Some(format!(
                        "缺少必填图层: {}",
                        entry.layers.missing_required.join(", ")
                    ));
                }
            }
            Err(err) => {
                entry.disk_status = IfgDiskStatus::Corrupt;
                entry.status_detail = err.context;
            }
        }
    } else {
        entry.disk_status = IfgDiskStatus::MissingSource;
        entry.status_detail = Some("缺少源文件或解包目录路径".to_owned());
    }
}

fn infer_direct_probe_dir(canon_root: &Path, products: &[IfgProductEntry]) -> Option<PathBuf> {
    let dir_paths: Vec<PathBuf> = products
        .iter()
        .filter(|p| p.layers.mintpy_ready && !p.original_zip_exists && p.unpacked_dir_exists)
        .filter_map(|p| p.unpacked_dir.as_deref().map(PathBuf::from))
        .collect();
    if dir_paths.is_empty() || dir_paths.len() != products.len() {
        return None;
    }
    detect_shared_parent_of_pair_dirs(&dir_paths, Some(canon_root)).or_else(|| {
        if canon_root.join("aligned").is_dir() || canon_root.join("interferograms").is_dir() {
            Some(canon_root.to_path_buf())
        } else {
            None
        }
    })
}

fn select_probe_dir_for_stack(
    stack: &IfgStackRecord,
    products: &[IfgProductEntry],
) -> Option<PathBuf> {
    if let Some(ws) = stack.workspace_dir.as_deref() {
        let ws_path = Path::new(ws);
        if ws_path.join("interferograms").is_dir() || ws_path.join("aligned").is_dir() {
            return Some(ws_path.to_path_buf());
        }
    }
    let dir_paths: Vec<PathBuf> = products
        .iter()
        .filter(|p| p.unpacked_dir_exists)
        .filter_map(|p| p.unpacked_dir.as_deref().map(PathBuf::from))
        .collect();
    detect_shared_parent_of_pair_dirs(&dir_paths, stack.root_dir.as_deref().map(Path::new))
}

fn apply_best_effort_probe(
    stack_rec: &mut IfgStackRecord,
    data_dir: &Path,
    probe_dir: &Path,
    conda_env_path: Option<&str>,
) {
    let req = InsarProbeRequest {
        input_dir: probe_dir.to_string_lossy().into_owned(),
        conda_env_path: conda_env_path.map(str::to_owned),
    };
    match probe_workspace(data_dir, &req) {
        Ok(resp) => {
            let crs_consistent = resp
                .probe
                .get("crs_consistent")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let has_overlap = resp
                .probe
                .get("has_common_overlap")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let needs_clip = resp.probe.get("needs_clip_align").and_then(|v| v.as_bool());
            let crs_epsg = resp.probe.get("crs_epsg").and_then(|v| v.as_i64());
            let common_bounds = resp
                .probe
                .get("common_bounds")
                .and_then(|v| v.as_array())
                .map(|arr| arr.iter().filter_map(|n| n.as_f64()).collect::<Vec<_>>());

            stack_rec.crs_epsg = crs_epsg;
            stack_rec.common_bounds = common_bounds;
            stack_rec.needs_clip_align = needs_clip;
            if !crs_consistent {
                stack_rec.geometry_status = IfgGeometryStatus::CrsMismatch;
                stack_rec.geometry_detail = Some(
                    "所含干涉对投影坐标系 (CRS) 不一致，无法统一裁剪或进行 SBAS 反演".to_owned(),
                );
            } else if !has_overlap {
                stack_rec.geometry_status = IfgGeometryStatus::NoOverlap;
                stack_rec.geometry_detail =
                    Some("各干涉对之间没有空间公共重叠区域，请检查区域或移除无关干涉对".to_owned());
            } else {
                stack_rec.geometry_status = IfgGeometryStatus::Ready;
                stack_rec.geometry_detail = None;
            }
        }
        Err(_) => {
            // Best-effort only: leave existing geometry status unchecked/intact if conda/gdal isn't configured yet
        }
    }
}

fn detect_shared_parent_of_pair_dirs(
    pair_dirs: &[PathBuf],
    allowed_root: Option<&Path>,
) -> Option<PathBuf> {
    if pair_dirs.is_empty() {
        return None;
    }
    let canon_allowed_root = allowed_root.and_then(|r| fs::canonicalize(r).ok());
    let first_parent = pair_dirs[0].parent()?.to_path_buf();
    for p in pair_dirs {
        if let Some(ref root) = canon_allowed_root {
            let canon_p = fs::canonicalize(p).unwrap_or_else(|_| p.clone());
            // Flat single-pair directory (pair_dir == root_dir) must NOT walk up to sibling parent!
            if canon_p == *root || !canon_p.starts_with(root) {
                return None;
            }
        }
        if p.parent() != Some(first_parent.as_path()) {
            return None;
        }
        if !dir_looks_like_pair(p) {
            return None;
        }
    }
    let resolved = if matches!(
        first_parent.file_name().and_then(|s| s.to_str()),
        Some("interferograms" | "aligned" | "hyp3")
    ) {
        first_parent
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| first_parent.clone())
    } else {
        first_parent
    };
    if let Some(ref root) = canon_allowed_root {
        let canon_res = fs::canonicalize(&resolved).unwrap_or_else(|_| resolved.clone());
        if !canon_res.starts_with(root) {
            return None;
        }
    }
    Some(resolved)
}

fn summarize_stack(stack: &IfgStackRecord, all_products: &[IfgProductEntry]) -> IfgStackSummary {
    let mut products: Vec<IfgProductEntry> = all_products
        .iter()
        .filter(|p| p.stack_id == stack.stack_id)
        .cloned()
        .collect();
    products.sort_by(|a, b| {
        a.date1
            .cmp(&b.date1)
            .then_with(|| a.date2.cmp(&b.date2))
            .then_with(|| a.display_name.cmp(&b.display_name))
    });

    let eff_family = stack
        .product_family
        .unwrap_or_else(|| default_product_family_for_source(stack.source_kind));
    let is_external_format = eff_family == IfgProductFamily::DisplacementProduct
        || matches!(
            stack.source_kind,
            IfgSourceKind::Licsar | IfgSourceKind::AriaGunw
        );

    let product_count = products.len();
    let ready_product_count = products
        .iter()
        .filter(|p| {
            p.disk_status == IfgDiskStatus::Ready && (is_external_format || p.layers.mintpy_ready)
        })
        .count();
    let missing_path_count = products
        .iter()
        .filter(|p| {
            matches!(
                p.disk_status,
                IfgDiskStatus::MissingSource | IfgDiskStatus::MissingUnpacked
            )
        })
        .count();
    let incomplete_layer_count = products
        .iter()
        .filter(|p| p.disk_status == IfgDiskStatus::IncompleteLayers)
        .count();
    let corrupt_count = products
        .iter()
        .filter(|p| {
            matches!(
                p.disk_status,
                IfgDiskStatus::Corrupt | IfgDiskStatus::ChecksumMismatch
            )
        })
        .count();

    let total_bytes: u64 = products.iter().map(|p| p.size_bytes).sum();
    let has_conncomp_all = product_count > 0 && products.iter().all(|p| p.layers.conncomp);
    let has_lv_phi_any = products.iter().any(|p| p.layers.lv_phi);

    let mut epoch_set = BTreeSet::new();
    let mut job_type_set = BTreeSet::new();
    let mut seen_pairs: HashMap<(String, String), Vec<String>> = HashMap::new();
    for p in &products {
        if let Some(d1) = &p.date1 {
            epoch_set.insert(d1.clone());
        }
        if let Some(d2) = &p.date2 {
            epoch_set.insert(d2.clone());
        }
        if let Some(jt) = &p.job_type {
            job_type_set.insert(jt.clone());
        }
        if let (Some(d1), Some(d2)) = (&p.date1, &p.date2) {
            let key = if d1 <= d2 {
                (d1.clone(), d2.clone())
            } else {
                (d2.clone(), d1.clone())
            };
            seen_pairs
                .entry(key)
                .or_default()
                .push(p.display_name.clone());
        }
    }

    let mut duplicate_pair_warnings = Vec::new();
    for ((d1, d2), names) in seen_pairs {
        if names.len() > 1 {
            duplicate_pair_warnings.push(format!(
                "日期对 {d1}_{d2} 存在 {} 份重复条目（{}）",
                names.len(),
                names.join(", ")
            ));
        }
    }

    let mut warnings = Vec::new();
    if missing_path_count > 0 {
        warnings.push(format!(
            "有 {missing_path_count} 项产物的磁盘路径已失效或移动，请恢复路径或移出清单后重新导入。"
        ));
    }
    if incomplete_layer_count > 0 {
        warnings.push(format!(
            "有 {incomplete_layer_count} 项产物缺少 MintPy 必填图层（需具备 unw_phase / corr / dem / lv_theta）。"
        ));
    }
    if corrupt_count > 0 {
        warnings.push(format!(
            "有 {corrupt_count} 项产物压缩包损坏或校验和不一致，请执行重新核验或重新下载。"
        ));
    }
    if !is_external_format
        && stack.source_kind != IfgSourceKind::NisarGunw
        && stack.source_kind != IfgSourceKind::RemoteHpc
        && !has_conncomp_all
        && ready_product_count > 0
    {
        warnings.push(
            "部分产物缺少 conncomp 连通分量图层，MintPy 解缠误差改正将自动降级为 no。".to_owned(),
        );
    }
    match stack.source_kind {
        IfgSourceKind::NisarGunw => {
            let names: Vec<&str> = products.iter().map(|p| p.display_name.as_str()).collect();
            let meta_map = crate::nisar_l2_adapter::summarize_nisar_stack_from_filenames(&names);
            let bands = meta_map.get("bands").map(String::as_str).unwrap_or("L");
            let subset_cnt = meta_map
                .get("subset_count")
                .map(String::as_str)
                .unwrap_or("0");
            warnings.push(format!(
                "NISAR L2 GUNW 产品（波段: {bands}，在线裁剪子集: {subset_cnt} 景）：运行 MintPy 时将自动适配为北上 GeoTIFF 并按选项扣除官方电离层相位屏（ionospherePhaseScreen）。"
            ));
            let non_nisar_count = products
                .iter()
                .filter(|p| p.source_kind != IfgSourceKind::NisarGunw)
                .count();
            if non_nisar_count > 0 {
                warnings.push(format!(
                    "检测到目录内混有 {non_nisar_count} 项非 NISAR L2 GUNW 产物；建议将 NISAR GUNW 单独存放，避免混用不兼容产品布局。"
                ));
            }
            if bands.contains(',') {
                warnings.push(
                    "检测到目录内同时包含 L 与 S 波段 NISAR GUNW；启动反演前预检将阻断混波段栈，请按波段拆分。".to_owned(),
                );
            }
        }
        IfgSourceKind::Opera => {
            warnings.push("OPERA DISP-S1 属于北美 30 m 雷达视线向 (LOS) Level-3 已反演地表位移产品，无需再次运行 MintPy SBAS 反演。".to_owned());
        }
        IfgSourceKind::Egms => {
            let levels: BTreeSet<&str> = products
                .iter()
                .filter_map(|p| p.product_level_tag.as_deref())
                .collect();
            if levels.contains("L2A Basic") {
                warnings.push("包含 EGMS L2A Basic（局部参考点相对 LOS 位移点）：仅在各自处理单元内部有意义，禁止直接用于跨区域拼接或绝对对比，跨区对比请改用 L2B/L3。".to_owned());
            }
            if levels.contains("L2B Calibrated") {
                warnings.push("包含 EGMS L2B Calibrated：已通过全欧 GNSS 网校准至绝对参考框架的视线向 (LOS) 位移时序。".to_owned());
            }
            if levels.contains("L3 Ortho") {
                warnings.push("包含 EGMS L3 Ortho：100 m EPSG:3035 格网正交分解产品（已拆分为垂直向与东西向水平分量），已反演就绪无需 SBAS 重算。".to_owned());
            }
        }
        IfgSourceKind::Licsar => {
            warnings.push("COMET-LiCSAR GeoTIFF 帧产品（*.geo.unw.tif / *.geo.cc.tif）：可直接配合 LiCSBAS 或 MintPy `processor = licsar` 流程进行时序分析。".to_owned());
        }
        IfgSourceKind::AriaGunw => {
            warnings.push("ARIA S1 GUNW NetCDF4 产品（~90 m EPSG:4326）：注意其电离层 (~1 km)、固体潮 (0.1°) 与 HRRR 对流层 (0.05°) 改正层分辨率各异，需通过 MintPy `processor = aria` 读取。".to_owned());
        }
        IfgSourceKind::RemoteHpc => {
            let any_mintpy_ready = products.iter().any(|p| p.layers.mintpy_ready);
            if any_mintpy_ready {
                warnings.push("远端 SSH/SLURM HPC 回传栈：已通过 Zone L 校验落盘，可直接读取衍生 velocity.h5 或通过 recommended_mintpy.cfg 衔接 MintPy，无需本地 GeoTIFF 解包。".to_owned());
            } else {
                warnings.push("远端 SSH/SLURM HPC 回传栈仅含 QC 摘要与快视图（例如 ISCE3 COMPASS），不包含直接 MintPy 输入；请按交接提示继续处理。".to_owned());
            }
        }
        _ => {}
    }
    if let Some(detail) = &stack.geometry_detail {
        warnings.push(detail.clone());
    }
    warnings.extend(duplicate_pair_warnings.iter().cloned());

    let geometry_ok = !matches!(
        stack.geometry_status,
        IfgGeometryStatus::CrsMismatch | IfgGeometryStatus::NoOverlap
    );
    let mintpy_ready = !is_external_format && ready_product_count > 0 && geometry_ok;

    IfgStackSummary {
        stack_id: stack.stack_id.clone(),
        name: stack.name.clone(),
        source_kind: stack.source_kind,
        product_family: Some(eff_family),
        source_deployment: stack.source_deployment.clone(),
        root_dir: stack.root_dir.clone(),
        workspace_dir: stack.workspace_dir.clone(),
        product_count,
        ready_product_count,
        missing_path_count,
        incomplete_layer_count,
        corrupt_count,
        total_bytes,
        has_conncomp_all,
        has_lv_phi_any,
        epoch_dates: epoch_set.into_iter().collect(),
        duplicate_pair_warnings,
        job_types: job_type_set.into_iter().collect(),
        geometry_status: stack.geometry_status,
        geometry_detail: stack.geometry_detail.clone(),
        crs_epsg: stack.crs_epsg,
        common_bounds: stack.common_bounds.clone(),
        needs_clip_align: stack.needs_clip_align,
        mintpy_ready,
        warnings,
        products,
        created_at: stack.created_at.clone(),
        updated_at: stack.updated_at.clone(),
    }
}

fn upsert_stack_record(stacks: &mut Vec<IfgStackRecord>, mut incoming: IfgStackRecord) {
    if let Some(slot) = stacks.iter_mut().find(|s| s.stack_id == incoming.stack_id) {
        if incoming.workspace_dir.is_none() {
            incoming.workspace_dir = slot.workspace_dir.clone();
        }
        if incoming.root_dir.is_none() {
            incoming.root_dir = slot.root_dir.clone();
        }
        if incoming.geometry_status == IfgGeometryStatus::Unchecked {
            incoming.geometry_status = slot.geometry_status;
            incoming.geometry_detail = slot.geometry_detail.clone();
            incoming.crs_epsg = slot.crs_epsg;
            incoming.common_bounds = slot.common_bounds.clone();
            incoming.needs_clip_align = slot.needs_clip_align;
        }
        incoming.created_at = slot.created_at.clone();
        *slot = incoming;
    } else {
        stacks.push(incoming);
    }
}

fn upsert_product_entry_preserving_unpacked(
    products: &mut Vec<IfgProductEntry>,
    mut incoming: IfgProductEntry,
) {
    if let Some(slot) = products
        .iter_mut()
        .find(|p| p.product_id == incoming.product_id)
    {
        if incoming.unpacked_dir.is_none() {
            incoming.unpacked_dir = slot.unpacked_dir.clone();
            incoming.unpacked_dir_exists = incoming
                .unpacked_dir
                .as_deref()
                .is_some_and(|p| Path::new(p).is_dir());
        }
        incoming.registered_at = slot.registered_at.clone();
        *slot = incoming;
    } else {
        products.push(incoming);
    }
}

fn unpack_zip_into_pair_dir(
    archive: &mut zip::ZipArchive<File>,
    canon_pair_dir: &Path,
    total_entries: &mut usize,
    total_unpacked_bytes: &mut u64,
) -> Result<(), ShellError> {
    for idx in 0..archive.len() {
        let mut entry = archive
            .by_index(idx)
            .map_err(|e| shell_err("HYP3_ZIP_CORRUPT", &format!("读取 ZIP 条目失败: {e}")))?;
        if entry.encrypted() {
            return Err(shell_err(
                "HYP3_ZIP_ENCRYPTED",
                "拒绝解包受密码保护的 ZIP 文件",
            ));
        }
        let entry_name = entry
            .name()
            .map_err(|e| shell_err("HYP3_ZIP_CORRUPT", &format!("读取 ZIP 条目名失败: {e}")))?;
        let rel = safe_enclosed_zip_relpath(entry_name.as_ref())?;
        if is_zip_entry_symlink(&entry) {
            return Err(shell_err(
                "HYP3_SYMLINK_BLOCKED",
                "检测到压缩包包含符号链接条目，已拒绝解包",
            ));
        }
        if entry.is_dir() {
            continue;
        }
        let stripped = strip_single_root_component(&rel);
        let hidden_entry = rel
            .components()
            .chain(stripped.components())
            .any(|component| {
                component
                    .as_os_str()
                    .to_str()
                    .is_some_and(|name| name.starts_with('.') || name == "__MACOSX")
            });
        if hidden_entry {
            // Never unpack hidden files, macOS AppleDouble `._*` sidecars, or
            // `__MACOSX/` entries into interferograms/ (they match MintPy globs).
            continue;
        }
        *total_entries = total_entries
            .checked_add(1)
            .ok_or_else(|| shell_err("HYP3_ZIP_TOO_MANY_ENTRIES", "工作区文件计数溢出"))?;
        if *total_entries > MAX_TOTAL_WORKSPACE_ENTRIES {
            return Err(shell_err(
                "HYP3_ZIP_TOO_MANY_ENTRIES",
                "工作区总解包文件数超出安全上限",
            ));
        }
        let out_path = canon_pair_dir.join(&stripped);
        if let Ok(meta) = fs::symlink_metadata(&out_path) {
            if meta.file_type().is_symlink() {
                return Err(shell_err(
                    "HYP3_SYMLINK_BLOCKED",
                    "解包目标路径存在符号链接，已阻止写入",
                ));
            }
        }
        let parent = out_path
            .parent()
            .ok_or_else(|| shell_err("HYP3_UNSAFE_PATH", "解包目标缺少合法父目录"))?;
        fs::create_dir_all(parent).map_err(|e| {
            shell_err(
                "HYP3_WORKSPACE_UNPACK_FAILED",
                &format!("创建解包父目录失败: {e}"),
            )
        })?;
        let canon_parent = fs::canonicalize(parent).map_err(|e| {
            shell_err(
                "HYP3_WORKSPACE_UNPACK_FAILED",
                &format!("校验解包父目录失败: {e}"),
            )
        })?;
        if !canon_parent.starts_with(canon_pair_dir) {
            return Err(shell_err(
                "HYP3_ZIP_SLIP_BLOCKED",
                "检测到非法相对路径穿越条目，已阻止写入",
            ));
        }
        let remaining_budget = MAX_TOTAL_UNPACKED_BYTES.saturating_sub(*total_unpacked_bytes);
        let per_file_cap = remaining_budget.min(MAX_SINGLE_UNPACKED_FILE_BYTES);
        let mut out_file = File::create(&out_path).map_err(|e| {
            shell_err(
                "HYP3_WORKSPACE_UNPACK_FAILED",
                &format!("写入解包文件失败: {e}"),
            )
        })?;
        let mut limited = (&mut entry).take(per_file_cap.saturating_add(1));
        let copied = std::io::copy(&mut limited, &mut out_file).map_err(|e| {
            shell_err(
                "HYP3_WORKSPACE_UNPACK_FAILED",
                &format!("解包数据写入失败: {e}"),
            )
        })?;
        if copied > per_file_cap {
            let _ = fs::remove_file(&out_path);
            return Err(shell_err(
                "HYP3_ZIP_BOMB_BLOCKED",
                "解包体积超出安全预算限制，已终止解包",
            ));
        }
        *total_unpacked_bytes += copied;
    }
    Ok(())
}

fn stage_extracted_dir_into_pair_dir(
    src_dir: &Path,
    dst_pair_dir: &Path,
) -> Result<(), ShellError> {
    let rd = fs::read_dir(src_dir)
        .map_err(|e| shell_err("IFG_IO_ERROR", &format!("读取产物目录失败: {e}")))?;
    for ent in rd.flatten() {
        let src_path = ent.path();
        let Ok(meta) = fs::symlink_metadata(&src_path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            continue;
        }
        let Some(fname) = src_path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if is_ignored_auxiliary_filename(fname) {
            continue;
        }
        let lower = fname.to_ascii_lowercase();
        if !(lower.ends_with(".tif")
            || lower.ends_with(".tiff")
            || lower.ends_with(".txt")
            || lower.ends_with(".rsc")
            || lower.ends_with("_nisar_mintpy_meta.json"))
        {
            continue;
        }
        fs::copy(&src_path, dst_pair_dir.join(fname)).map_err(|e| {
            shell_err(
                "HYP3_WORKSPACE_UNPACK_FAILED",
                &format!("暂存产物文件失败: {e}"),
            )
        })?;
    }
    Ok(())
}

fn extract_txt_metadata_from_dir(pair_dir: &Path) -> Option<ParsedHyp3TxtMetadata> {
    let rd = fs::read_dir(pair_dir).ok()?;
    for ent in rd.flatten() {
        let p = ent.path();
        let Ok(m) = fs::symlink_metadata(&p) else {
            continue;
        };
        if m.file_type().is_symlink() || !m.is_file() {
            continue;
        }
        if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
            if name.starts_with('.') {
                continue;
            }
            let lower = name.to_ascii_lowercase();
            if lower.ends_with(".txt") && !lower.ends_with("readme.md.txt") {
                if let Ok(txt) = fs::read_to_string(&p) {
                    let parsed = parse_hyp3_metadata_txt(&txt);
                    if parsed.reference_date.is_some() && parsed.secondary_date.is_some() {
                        return Some(parsed);
                    }
                }
            }
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn build_manifest_mintpy_cfg_text(
    batch_slug: &str,
    tropo_method: Hyp3MintpyTropoMethod,
    unwrap_method: Hyp3MintpyUnwrapErrorMethod,
    coh_thresh: f64,
    ref_lalo: Option<&str>,
    has_conncomp: bool,
    has_lv_phi: bool,
    has_water_mask: bool,
) -> String {
    let unwrap_line = format!("mintpy.unwrapError.method     = {}", unwrap_method.as_str());
    let unwrap_parameters = if unwrap_method.requires_conncomp() {
        "mintpy.unwrapError.connCompMinArea = 100\nmintpy.unwrapError.bridgePtsRadius = 5"
    } else {
        ""
    };
    let tropo_lines = match tropo_method {
        Hyp3MintpyTropoMethod::Pyaps => {
            "mintpy.troposphericDelay.method = pyaps\nmintpy.troposphericDelay.weatherModel = ERA5"
        }
        Hyp3MintpyTropoMethod::Opera => "mintpy.troposphericDelay.method = opera",
        Hyp3MintpyTropoMethod::Gacos => {
            "mintpy.troposphericDelay.method = gacos\nmintpy.troposphericDelay.gacosDir = ../GACOS"
        }
        Hyp3MintpyTropoMethod::HeightCorrelation => {
            "mintpy.troposphericDelay.method = height_correlation"
        }
        Hyp3MintpyTropoMethod::No => "mintpy.troposphericDelay.method = no",
    };
    let ref_line = match ref_lalo {
        Some(lalo) => format!("mintpy.reference.lalo             = {lalo}"),
        None => "mintpy.reference.lalo             = auto".to_owned(),
    };
    let conncomp_line = if has_conncomp {
        "mintpy.load.connCompFile      = ./aligned/[!.]*/[!.]*_conncomp_clip.tif"
    } else {
        "mintpy.load.connCompFile      = None"
    };
    let az_line = if has_lv_phi {
        "mintpy.load.azAngleFile       = ./aligned/[!.]*/[!.]*_lv_phi_clip.tif"
    } else {
        "mintpy.load.azAngleFile       = None"
    };
    let wm_line = if has_water_mask {
        "mintpy.load.waterMaskFile     = ./aligned/[!.]*/[!.]*_water_mask_clip.tif"
    } else {
        "mintpy.load.waterMaskFile     = None"
    };

    format!(
        r#"# EOStage / IFGProductManifest-to-MintPy Configuration (batch: {batch_slug})
mintpy.load.processor         = hyp3
mintpy.load.updateMode        = no
##-------- Geotiff inputs (generated by prepare_hyp3_for_mintpy.py)
mintpy.load.unwFile           = ./aligned/[!.]*/[!.]*_unw_phase_clip.tif
mintpy.load.corFile           = ./aligned/[!.]*/[!.]*_corr_clip.tif
{conncomp_line}
mintpy.load.demFile           = ./aligned/[!.]*/[!.]*_dem_clip.tif
mintpy.load.incAngleFile      = ./aligned/[!.]*/[!.]*_lv_theta_clip.tif
{az_line}
{wm_line}
##-------- Network & Phase Unwrapping Quality
mintpy.network.coherenceBased = yes
mintpy.network.minCoherence   = {coh_thresh:.2}
mintpy.network.keepMinSpanTree = yes
mintpy.networkInversion.weightFunc = var
mintpy.networkInversion.maskDataset = no
{unwrap_line}
{unwrap_parameters}
##-------- Reference & Tropospheric Delay
mintpy.solidEarthTides        = no
{ref_line}
{tropo_lines}
mintpy.deramp                 = linear
mintpy.topographicResidual    = yes
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::io::Write;
    use std::time::{SystemTime, UNIX_EPOCH};

    use crate::hyp3::{Hyp3LocalDownloadRecord, Hyp3PersistedStore, Hyp3TrackedJob};
    use insar_provider::hyp3::{Hyp3JobRecord, Hyp3StatusCode};
    use zip::write::SimpleFileOptions;

    struct TempDirGuard(PathBuf);

    impl TempDirGuard {
        fn new(label: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let dir = std::env::temp_dir().join(format!(
                "eostage-ifg-manifest-test-{label}-{}-{nanos}",
                std::process::id()
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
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

    fn create_sample_ifg_zip(
        path: &Path,
        prefix: &str,
        include_conncomp: bool,
        include_dem: bool,
        txt_body: Option<&str>,
    ) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        let file = File::create(path).unwrap();
        let mut zw = zip::ZipWriter::new(file);
        let opts = SimpleFileOptions::default();

        let mut names = vec![
            format!("{prefix}/{prefix}_unw_phase.tif"),
            format!("{prefix}/{prefix}_corr.tif"),
            format!("{prefix}/{prefix}_lv_theta.tif"),
        ];
        if include_dem {
            names.push(format!("{prefix}/{prefix}_dem.tif"));
        }
        if include_conncomp {
            names.push(format!("{prefix}/{prefix}_conncomp.tif"));
        }
        for name in names {
            zw.start_file(name, opts).unwrap();
            zw.write_all(b"II*\x00fake-tiff-payload").unwrap();
        }
        if let Some(txt) = txt_body {
            zw.start_file(format!("{prefix}/{prefix}.txt"), opts)
                .unwrap();
            zw.write_all(txt.as_bytes()).unwrap();
        }
        zw.finish().unwrap();
    }

    #[test]
    fn classify_layers_supports_clip_suffix_and_flags_missing_required() {
        let complete = vec![
            "S1_20260913_20260925_unw_phase_clip.tif".to_owned(),
            "S1_20260913_20260925_corr_clip.tif".to_owned(),
            "S1_20260913_20260925_dem_clipped.tif".to_owned(),
            "S1_20260913_20260925_lv_theta_clip.tif".to_owned(),
            "._S1_20260913_20260925_unw_phase_clip.tif".to_owned(),
        ];
        let res = classify_ifg_layer_names(&complete);
        assert!(res.mintpy_ready);
        assert!(res.missing_required.is_empty());
        assert!(res.missing_optional.contains(&"conncomp".to_owned()));

        let incomplete = vec![
            "S1_20260913_20260925_unw_phase.tif".to_owned(),
            "S1_20260913_20260925_corr.tif".to_owned(),
        ];
        let res2 = classify_ifg_layer_names(&incomplete);
        assert!(!res2.mintpy_ready);
        assert!(res2.missing_required.contains(&"dem".to_owned()));
        assert!(res2.missing_required.contains(&"lv_theta".to_owned()));
    }

    #[test]
    fn backfills_legacy_hyp3_insar_skips_rtc_and_respects_tombstone() {
        let dir = TempDirGuard::new("backfill");
        let data_dir = dir.path().join("app_data");
        fs::create_dir_all(&data_dir).unwrap();

        let insar_zip = dir
            .path()
            .join("dl/hefei_abc/S1_303048_IW2_20260913_20260925_VV_INT80_A36F.zip");
        create_sample_ifg_zip(
            &insar_zip,
            "S1_303048_IW2_20260913_20260925_VV_INT80_A36F",
            true,
            true,
            Some("Reference Granule: S1A_IW_SLC__1SDV_20260913T100000_000001\nSecondary Granule: S1A_IW_SLC__1SDV_20260925T100000_000002\nBaseline: 42.5\n"),
        );
        let rtc_zip = dir.path().join("dl/rtc_job/S1_RTC_20260913.zip");
        create_sample_ifg_zip(&rtc_zip, "S1_RTC_20260913", false, true, None);

        let mut store = Hyp3PersistedStore {
            schema_version: 1,
            jobs: vec![
                Hyp3TrackedJob {
                    deployment: Hyp3Deployment::Basic,
                    job: Hyp3JobRecord {
                        job_id: "job-insar-1".to_owned(),
                        job_type: Hyp3JobType::InsarIsceBurst,
                        status_code: Hyp3StatusCode::Succeeded,
                        user_id: Some("tester".to_owned()),
                        request_time: Some("2026-11-23T00:00:00Z".to_owned()),
                        expiration_time: None,
                        name: Some("hefei-sbas".to_owned()),
                        credit_cost: Some(1.0),
                        files: vec![],
                        logs: vec![],
                        browse_images: vec![],
                        thumbnail_images: vec![],
                        job_parameters: serde_json::json!({}),
                    },
                    last_synced_at: "2026-11-23T00:05:00Z".to_owned(),
                    local_project_name: Some("hefei-sbas".to_owned()),
                    local_downloads: BTreeMap::from([(
                        "S1_303048_IW2_20260913_20260925_VV_INT80_A36F.zip".to_owned(),
                        Hyp3LocalDownloadRecord {
                            saved_path: insar_zip.to_string_lossy().into_owned(),
                            bytes_written: fs::metadata(&insar_zip).unwrap().len(),
                            downloaded_at: "2026-11-23T00:10:00Z".to_owned(),
                            task_id: None,
                            exists_on_disk: true,
                            product_manifest: None,
                        },
                    )]),
                },
                Hyp3TrackedJob {
                    deployment: Hyp3Deployment::Basic,
                    job: Hyp3JobRecord {
                        job_id: "job-rtc-1".to_owned(),
                        job_type: Hyp3JobType::RtcGamma,
                        status_code: Hyp3StatusCode::Succeeded,
                        user_id: Some("tester".to_owned()),
                        request_time: Some("2026-11-23T00:00:00Z".to_owned()),
                        expiration_time: None,
                        name: Some("rtc-batch".to_owned()),
                        credit_cost: Some(5.0),
                        files: vec![],
                        logs: vec![],
                        browse_images: vec![],
                        thumbnail_images: vec![],
                        job_parameters: serde_json::json!({}),
                    },
                    last_synced_at: "2026-11-23T00:05:00Z".to_owned(),
                    local_project_name: Some("rtc-batch".to_owned()),
                    local_downloads: BTreeMap::from([(
                        "S1_RTC_20260913.zip".to_owned(),
                        Hyp3LocalDownloadRecord {
                            saved_path: rtc_zip.to_string_lossy().into_owned(),
                            bytes_written: 100,
                            downloaded_at: "2026-11-23T00:10:00Z".to_owned(),
                            task_id: None,
                            exists_on_disk: true,
                            product_manifest: None,
                        },
                    )]),
                },
            ],
            materialized_workspaces: vec![],
            job_name_aliases: BTreeMap::new(),
        };
        write_atomic_json(&data_dir.join(HYP3_JOBS_FILENAME), &store).unwrap();
        store.jobs.clear();

        let state = IfgManifestRuntimeState::new();
        let list = state.list_manifests(&data_dir).unwrap();
        assert_eq!(list.stacks.len(), 1);
        let stack = &list.stacks[0];
        assert_eq!(stack.name, "hefei-sbas");
        assert_eq!(stack.source_kind, IfgSourceKind::Hyp3);
        assert!(stack.mintpy_ready);
        assert!(stack.has_conncomp_all);
        assert_eq!(stack.products.len(), 1);
        assert_eq!(stack.products[0].date1.as_deref(), Some("20260913"));
        assert_eq!(stack.products[0].date2.as_deref(), Some("20260925"));
        assert_eq!(stack.products[0].temporal_baseline_days, Some(12));
        assert!(stack.products[0].checksum_sha256.is_some());

        // Ensure original ZIP survives prepare_workspace and remove_stack, AND tombstone prevents resurrection
        let original_zip_bytes = fs::read(&insar_zip).unwrap();
        let ws_dir = dir.path().join("ws_hefei");
        let prep = state
            .prepare_workspace(
                &data_dir,
                &IfgPrepareWorkspaceRequest {
                    stack_id: stack.stack_id.clone(),
                    workspace_dir: Some(ws_dir.to_string_lossy().into_owned()),
                    use_gacos: true,
                    tropo_method: None,
                    unwrap_error_method: None,
                    coherence_threshold: Some(0.4),
                    reference_lalo: None,
                },
            )
            .unwrap();
        assert_eq!(prep.unpacked_pair_count, 1);
        assert!(Path::new(&prep.cfg_path).is_file());
        let run_sh = fs::read_to_string(&prep.run_script_sh_path).unwrap();
        assert!(run_sh.contains("--tropo-method gacos --target-srs EPSG:4326"));
        let run_ps1 = fs::read_to_string(&prep.run_script_ps1_path).unwrap();
        assert!(run_ps1.contains("--tropo-method gacos --target-srs EPSG:4326"));
        assert!(run_ps1.contains("Set-Location -LiteralPath $PSScriptRoot"));
        assert_eq!(
            run_ps1
                .matches("if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }")
                .count(),
            3
        );
        assert_eq!(fs::read(&insar_zip).unwrap(), original_zip_bytes);

        let removed = state.remove_stack(&data_dir, &stack.stack_id).unwrap();
        assert!(removed);
        assert_eq!(fs::read(&insar_zip).unwrap(), original_zip_bytes);

        // Fresh state simulating restart: tombstone prevents auto-resurrection!
        let restarted = IfgManifestRuntimeState::new();
        let list_after_restart = restarted.list_manifests(&data_dir).unwrap();
        assert!(list_after_restart.stacks.is_empty());

        // Re-downloading explicitly clears tombstone
        restarted.register_hyp3_download_best_effort(
            &data_dir,
            Hyp3Deployment::Basic,
            "job-insar-1",
            &Hyp3JobType::InsarIsceBurst,
            Some("hefei-sbas"),
            "S1_303048_IW2_20260913_20260925_VV_INT80_A36F.zip",
            &insar_zip,
            original_zip_bytes.len() as u64,
        );
        let list_reacquired = restarted.list_manifests(&data_dir).unwrap();
        assert_eq!(list_reacquired.stacks.len(), 1);
    }

    #[test]
    fn imports_local_zips_and_extracted_dirs_rejects_empty_and_detects_missing_or_tampered_files() {
        let dir = TempDirGuard::new("import");
        let data_dir = dir.path().join("app_data");
        fs::create_dir_all(&data_dir).unwrap();

        let state = IfgManifestRuntimeState::new();

        // Empty dir rejected
        let empty_dir = dir.path().join("empty_folder");
        fs::create_dir_all(&empty_dir).unwrap();
        let err = state
            .import_local_dir(
                &data_dir,
                &IfgImportLocalDirRequest {
                    dir_path: empty_dir.to_string_lossy().into_owned(),
                    stack_name: None,
                    conda_env_path: None,
                },
            )
            .unwrap_err();
        assert_eq!(err.code, "IFG_IMPORT_NO_PRODUCTS");

        // Extracted clipped pair directory + incomplete ZIP
        let local_root = dir.path().join("local_ifg_stack");
        let extracted_pair = local_root.join("S1_20260901_20260913");
        fs::create_dir_all(&extracted_pair).unwrap();
        for suf in [
            "_unw_phase_clip.tif",
            "_corr_clip.tif",
            "_dem_clip.tif",
            "_lv_theta_clip.tif",
        ] {
            fs::write(
                extracted_pair.join(format!("S1_20260901_20260913{suf}")),
                b"tifdata",
            )
            .unwrap();
        }
        let zip_pair = local_root.join("S1_20260913_20260925_missing_dem.zip");
        create_sample_ifg_zip(&zip_pair, "S1_20260913_20260925", false, false, None);

        let imported = state
            .import_local_dir(
                &data_dir,
                &IfgImportLocalDirRequest {
                    dir_path: local_root.to_string_lossy().into_owned(),
                    stack_name: Some("custom-local".to_owned()),
                    conda_env_path: None,
                },
            )
            .unwrap();
        assert_eq!(imported.name, "custom-local");
        assert_eq!(imported.product_count, 2);
        assert_eq!(imported.ready_product_count, 1);
        assert_eq!(imported.incomplete_layer_count, 1);
        assert!(imported.mintpy_ready);

        // Tamper extracted tif -> verify detects ChecksumMismatch
        fs::write(
            extracted_pair.join("S1_20260901_20260913_unw_phase_clip.tif"),
            b"tampered!",
        )
        .unwrap();
        let verified = state
            .verify_stack(
                &data_dir,
                &IfgVerifyStackRequest {
                    stack_id: imported.stack_id.clone(),
                    check_checksums: Some(true),
                    conda_env_path: None,
                },
            )
            .unwrap();
        assert_eq!(verified.corrupt_count, 1);

        // Delete ZIP -> list detects MissingSource cleanly without crashing
        fs::remove_file(&zip_pair).unwrap();
        let after_del = state.list_manifests(&data_dir).unwrap();
        assert_eq!(after_del.stacks[0].missing_path_count, 1);

        // Secret-free persisted JSON
        let persisted_text = fs::read_to_string(data_dir.join(IFG_MANIFEST_FILENAME)).unwrap();
        assert!(!persisted_text.contains("Bearer "));
        assert!(!persisted_text.contains("access_token"));
        assert!(!persisted_text.contains("password"));
    }

    #[test]
    fn imports_flat_pair_nested_zips_duplicate_pair_warning_restart_persistence_and_security_guards(
    ) {
        let dir = TempDirGuard::new("edge");
        let data_dir = dir.path().join("app_data");
        fs::create_dir_all(&data_dir).unwrap();
        let state = IfgManifestRuntimeState::new();

        // (a) Flat single-pair directory import
        let flat_dir = dir.path().join("flat_single_20260901_20260913");
        fs::create_dir_all(&flat_dir).unwrap();
        for suf in ["_unw_phase.tif", "_corr.tif", "_dem.tif", "_lv_theta.tif"] {
            fs::write(
                flat_dir.join(format!("S1_20260901_20260913{suf}")),
                b"tifdata",
            )
            .unwrap();
        }
        let flat_stack = state
            .import_local_dir(
                &data_dir,
                &IfgImportLocalDirRequest {
                    dir_path: flat_dir.to_string_lossy().into_owned(),
                    stack_name: Some("flat-stack".to_owned()),
                    conda_env_path: None,
                },
            )
            .unwrap();
        assert_eq!(flat_stack.product_count, 1);
        assert_eq!(flat_stack.ready_product_count, 1);
        let ws_flat = dir.path().join("ws_flat");
        let flat_prep = state
            .prepare_workspace(
                &data_dir,
                &IfgPrepareWorkspaceRequest {
                    stack_id: flat_stack.stack_id.clone(),
                    workspace_dir: Some(ws_flat.to_string_lossy().into_owned()),
                    use_gacos: false,
                    tropo_method: None,
                    unwrap_error_method: None,
                    coherence_threshold: Some(0.4),
                    reference_lalo: None,
                },
            )
            .unwrap();
        // Flat dir gets staged cleanly under workspace/interferograms
        assert_eq!(flat_prep.effective_input_dir, flat_prep.workspace_dir);
        assert_eq!(flat_prep.unpacked_pair_count, 1);
        let flat_run_sh = fs::read_to_string(&flat_prep.run_script_sh_path).unwrap();
        assert!(flat_run_sh.contains("--tropo-method pyaps"));
        assert!(!flat_run_sh.contains("--target-srs"));

        // (b) & (c) Nested <project>_<id>/*.zip + duplicate (date1, date2) warning
        let nested_root = dir.path().join("nested_zips");
        create_sample_ifg_zip(
            &nested_root.join("proj_a/S1_20260913_20260925_A.zip"),
            "S1_20260913_20260925_A",
            false,
            true,
            None,
        );
        create_sample_ifg_zip(
            &nested_root.join("proj_b/S1_20260913_20260925_B.zip"),
            "S1_20260913_20260925_B",
            false,
            true,
            None,
        );
        // Also place a zip-slip archive that must fail safely as Corrupt (not extract)
        let evil_zip = nested_root.join("proj_evil/S1_20261001_20261013_evil.zip");
        fs::create_dir_all(evil_zip.parent().unwrap()).unwrap();
        {
            let f = File::create(&evil_zip).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file("../escape.tif", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(b"evil").unwrap();
            zw.finish().unwrap();
        }
        let nested_stack = state
            .import_local_dir(
                &data_dir,
                &IfgImportLocalDirRequest {
                    dir_path: nested_root.to_string_lossy().into_owned(),
                    stack_name: Some("nested-stack".to_owned()),
                    conda_env_path: None,
                },
            )
            .unwrap();
        assert_eq!(nested_stack.product_count, 3);
        assert_eq!(nested_stack.ready_product_count, 2);
        assert_eq!(nested_stack.corrupt_count, 1);
        assert_eq!(nested_stack.duplicate_pair_warnings.len(), 1);
        assert!(nested_stack
            .warnings
            .iter()
            .any(|w| w.contains("20260913_20260925")));

        // (d) Symlink directory import must fail closed
        #[cfg(unix)]
        {
            let link_path = dir.path().join("symlinked_dir");
            std::os::unix::fs::symlink(&nested_root, &link_path).unwrap();
            let sym_err = state
                .import_local_dir(
                    &data_dir,
                    &IfgImportLocalDirRequest {
                        dir_path: link_path.to_string_lossy().into_owned(),
                        stack_name: None,
                        conda_env_path: None,
                    },
                )
                .unwrap_err();
            assert_eq!(sym_err.code, "IFG_UNSAFE_PATH");
        }

        // (e) Fresh instance simulates restart persistence
        let restarted = IfgManifestRuntimeState::new();
        let persisted = restarted.list_manifests(&data_dir).unwrap();
        assert_eq!(persisted.stacks.len(), 2);
        assert!(persisted
            .stacks
            .iter()
            .any(|s| s.name == "nested-stack" && s.ready_product_count == 2));
    }

    #[test]
    fn multi_source_external_products_import_verify_persist_and_fail_closed_on_sbas() {
        let dir = TempDirGuard::new("multi_src_manifest");
        let data_dir = dir.path().join("app_data");
        fs::create_dir_all(&data_dir).unwrap();
        let state = IfgManifestRuntimeState::new();

        // 1. OPERA DISP-S1 (must NOT match L2 RTC)
        let opera_dir = dir.path().join("opera_disp");
        fs::create_dir_all(&opera_dir).unwrap();
        fs::write(
            opera_dir.join("OPERA_L3_DISP-S1_IW_F12345_VV_20170101_20250101_v1.0.h5"),
            b"opera-l3-hdf5",
        )
        .unwrap();
        fs::write(
            opera_dir.join("OPERA_L2_RTC-S1_T001_20250101.h5"),
            b"ignore-rtc",
        )
        .unwrap();
        let opera_sum = state
            .import_local_dir(
                &data_dir,
                &IfgImportLocalDirRequest {
                    dir_path: opera_dir.to_string_lossy().into_owned(),
                    stack_name: Some("opera-ca".to_owned()),
                    conda_env_path: None,
                },
            )
            .unwrap();
        assert_eq!(opera_sum.source_kind, IfgSourceKind::Opera);
        assert_eq!(
            opera_sum.product_family,
            Some(IfgProductFamily::DisplacementProduct)
        );
        assert_eq!(opera_sum.product_count, 1);
        assert_eq!(opera_sum.ready_product_count, 1);
        assert!(!opera_sum.mintpy_ready);
        assert!(opera_sum
            .warnings
            .iter()
            .any(|w| w.contains("OPERA DISP-S1")));

        // 2. EGMS mixed L2A + L2B + L3 folder (must keep Ready after list/verify & warn on L2A local-only)
        let egms_dir = dir.path().join("egms_eu");
        fs::create_dir_all(&egms_dir).unwrap();
        fs::write(
            egms_dir.join("EGMS_L2a_015_0258_IW2_VV_2019_2023.csv"),
            b"x,y\n1,2",
        )
        .unwrap();
        fs::write(
            egms_dir.join("EGMS_L2b_015_0258_IW2_VV_2019_2023.csv"),
            b"x,y\n1,2",
        )
        .unwrap();
        fs::write(
            egms_dir.join("EGMS_L3_E40N20_100m_U_2019_2023.tif"),
            b"tiff",
        )
        .unwrap();
        fs::write(egms_dir.join("notes.csv"), b"ignore-arbitrary-csv").unwrap();
        let egms_sum = state
            .import_local_dir(
                &data_dir,
                &IfgImportLocalDirRequest {
                    dir_path: egms_dir.to_string_lossy().into_owned(),
                    stack_name: Some("egms-mix".to_owned()),
                    conda_env_path: None,
                },
            )
            .unwrap();
        assert_eq!(egms_sum.source_kind, IfgSourceKind::Egms);
        assert_eq!(
            egms_sum.product_family,
            Some(IfgProductFamily::DisplacementProduct)
        );
        assert_eq!(egms_sum.product_count, 3);
        assert_eq!(egms_sum.ready_product_count, 3);
        assert!(egms_sum.warnings.iter().any(|w| w.contains("L2A Basic")));
        assert!(egms_sum
            .warnings
            .iter()
            .any(|w| w.contains("L2B Calibrated")));
        assert!(egms_sum.warnings.iter().any(|w| w.contains("L3 Ortho")));

        // Re-list & verify must keep Ready (never flip to IncompleteLayers or Corrupt)
        let listed = state.list_manifests(&data_dir).unwrap();
        let egms_listed = listed
            .stacks
            .iter()
            .find(|s| s.stack_id == egms_sum.stack_id)
            .unwrap();
        assert_eq!(egms_listed.ready_product_count, 3);
        assert_eq!(egms_listed.incomplete_layer_count, 0);
        let egms_verified = state
            .verify_stack(
                &data_dir,
                &IfgVerifyStackRequest {
                    stack_id: egms_sum.stack_id.clone(),
                    check_checksums: Some(true),
                    conda_env_path: None,
                },
            )
            .unwrap();
        assert_eq!(egms_verified.ready_product_count, 3);
        assert_eq!(egms_verified.corrupt_count, 0);

        // prepare_workspace must fail closed for DisplacementProduct
        let prep_err = state
            .prepare_workspace(
                &data_dir,
                &IfgPrepareWorkspaceRequest {
                    stack_id: opera_sum.stack_id.clone(),
                    workspace_dir: None,
                    use_gacos: false,
                    tropo_method: None,
                    unwrap_error_method: None,
                    coherence_threshold: None,
                    reference_lalo: None,
                },
            )
            .unwrap_err();
        assert_eq!(prep_err.code, "IFG_ALREADY_INVERTED_PRODUCT");

        // 3. COMET-LiCSAR & ARIA S1 GUNW
        let licsar_dir = dir.path().join("licsar_frame");
        let licsar_pair = licsar_dir.join("interferograms").join("20230101_20230113");
        fs::create_dir_all(&licsar_pair).unwrap();
        fs::write(licsar_pair.join("20230101_20230113.geo.unw.tif"), b"unw").unwrap();
        fs::write(licsar_pair.join("20230101_20230113.geo.cc.tif"), b"cc").unwrap();
        let licsar_sum = state
            .import_local_dir(
                &data_dir,
                &IfgImportLocalDirRequest {
                    dir_path: licsar_dir.to_string_lossy().into_owned(),
                    stack_name: Some("licsar-test".to_owned()),
                    conda_env_path: None,
                },
            )
            .unwrap();
        assert_eq!(licsar_sum.source_kind, IfgSourceKind::Licsar);
        assert_eq!(
            licsar_sum.product_family,
            Some(IfgProductFamily::InterferogramStack)
        );
        assert_eq!(licsar_sum.ready_product_count, 1);
        assert!(!licsar_sum.mintpy_ready);

        let aria_dir = dir.path().join("aria_gunw");
        fs::create_dir_all(&aria_dir).unwrap();
        fs::write(
            aria_dir.join("S1-GUNW-D-R-071-tops-20230201_20230120-123456-v2_0_6.nc"),
            b"netcdf4",
        )
        .unwrap();
        fs::write(aria_dir.join("era5_unrelated.nc"), b"ignore").unwrap();
        let aria_sum = state
            .import_local_dir(
                &data_dir,
                &IfgImportLocalDirRequest {
                    dir_path: aria_dir.to_string_lossy().into_owned(),
                    stack_name: Some("aria-test".to_owned()),
                    conda_env_path: None,
                },
            )
            .unwrap();
        assert_eq!(aria_sum.source_kind, IfgSourceKind::AriaGunw);
        assert_eq!(aria_sum.product_count, 1);
        assert_eq!(aria_sum.ready_product_count, 1);

        let aria_prep_err = state
            .prepare_workspace(
                &data_dir,
                &IfgPrepareWorkspaceRequest {
                    stack_id: aria_sum.stack_id.clone(),
                    workspace_dir: None,
                    use_gacos: false,
                    tropo_method: None,
                    unwrap_error_method: None,
                    coherence_threshold: None,
                    reference_lalo: None,
                },
            )
            .unwrap_err();
        assert_eq!(aria_prep_err.code, "IFG_UNSUPPORTED_MINTPY_DIRECT_FORMAT");
    }

    #[test]
    fn legacy_persisted_manifest_without_product_family_deserializes_cleanly() {
        let dir = TempDirGuard::new("legacy_manifest");
        let data_dir = dir.path().join("app_data");
        fs::create_dir_all(&data_dir).unwrap();
        let legacy_json = serde_json::json!({
            "schema_version": 1,
            "stacks": [
                {
                    "stack_id": "legacy:opera1",
                    "name": "legacy-opera",
                    "source_kind": "opera",
                    "created_at": "2026-11-20T00:00:00Z",
                    "updated_at": "2026-11-20T00:00:00Z"
                }
            ],
            "products": [],
            "dismissed_hyp3_keys": [],
            "materialized_workspaces": []
        });
        fs::write(
            data_dir.join(IFG_MANIFEST_FILENAME),
            serde_json::to_string_pretty(&legacy_json).unwrap(),
        )
        .unwrap();

        let state = IfgManifestRuntimeState::new();
        let listed = state.list_manifests(&data_dir).unwrap();
        assert_eq!(listed.stacks.len(), 1);
        assert_eq!(listed.stacks[0].source_kind, IfgSourceKind::Opera);
        assert_eq!(
            listed.stacks[0].product_family,
            Some(IfgProductFamily::DisplacementProduct)
        );
    }

    #[test]
    fn unpack_zip_into_pair_dir_skips_dot_appledouble_and_macosx_entries() {
        let dir = TempDirGuard::new("unpack_skip_appledouble");
        let zip_path = dir.path().join("pair.zip");
        let pair_dir = dir.path().join("pair_out");
        fs::create_dir_all(&pair_dir).unwrap();
        let canon_pair_dir = fs::canonicalize(&pair_dir).unwrap();

        {
            let file = File::create(&zip_path).unwrap();
            let mut zip_writer = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default();
            zip_writer
                .start_file("pair/S1_unw_phase.tif", opts)
                .unwrap();
            zip_writer.write_all(b"real-unw").unwrap();
            zip_writer.start_file("._foo_unw_phase.tif", opts).unwrap();
            zip_writer.write_all(b"appledouble-root").unwrap();
            zip_writer
                .start_file("pair/._nested_corr.tif", opts)
                .unwrap();
            zip_writer.write_all(b"appledouble-nested").unwrap();
            zip_writer.start_file(".hidden/secret.tif", opts).unwrap();
            zip_writer.write_all(b"hidden-dir").unwrap();
            zip_writer.start_file("__MACOSX/._bar.tif", opts).unwrap();
            zip_writer.write_all(b"macosx-appledouble").unwrap();
            zip_writer.start_file("__MACOSX/bar.tif", opts).unwrap();
            zip_writer.write_all(b"macosx-meta").unwrap();
            zip_writer.finish().unwrap();
        }

        let file = File::open(&zip_path).unwrap();
        let mut archive = zip::ZipArchive::new(file).unwrap();
        let mut total_entries = 0usize;
        let mut total_unpacked_bytes = 0u64;
        unpack_zip_into_pair_dir(
            &mut archive,
            &canon_pair_dir,
            &mut total_entries,
            &mut total_unpacked_bytes,
        )
        .unwrap();

        assert_eq!(total_entries, 1);
        assert_eq!(total_unpacked_bytes, b"real-unw".len() as u64);
        assert!(canon_pair_dir.join("S1_unw_phase.tif").is_file());
        assert!(!canon_pair_dir.join("._foo_unw_phase.tif").exists());
        assert!(!canon_pair_dir.join("._nested_corr.tif").exists());
        assert!(!canon_pair_dir.join(".hidden").exists());
        assert!(!canon_pair_dir.join("__MACOSX").exists());
    }

    #[test]
    fn imports_nisar_l2_gunw_full_and_subset_files_as_mintpy_ready() {
        let dir =
            std::env::temp_dir().join(format!("eostage_nisar_gunw_import_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let data_dir = dir.join("appdata");
        let gunw_dir = dir.join("gunw_stack");
        fs::create_dir_all(&data_dir).unwrap();
        fs::create_dir_all(&gunw_dir).unwrap();

        let full = "NISAR_L2_PR_GUNW_037_163_D_073_038_2005_SH_A_20261206T225743_20261206T225818_20261218T225743_20261218T225818_P05036_N_F_J_001.h5";
        let subset = "NISAR_L2_PR_GUNW_038_163_D_073_038_2005_SH_A_20261218T225743_20261230T225743_001_SUBSET.h5";
        fs::write(gunw_dir.join(full), b"synthetic-h5-1").unwrap();
        fs::write(gunw_dir.join(subset), b"synthetic-h5-2").unwrap();

        let runtime = IfgManifestRuntimeState::new();
        let summary = runtime
            .import_local_dir(
                &data_dir,
                &IfgImportLocalDirRequest {
                    dir_path: gunw_dir.to_string_lossy().into_owned(),
                    stack_name: Some("NISAR L-band Test".to_owned()),
                    conda_env_path: None,
                },
            )
            .expect("should import NISAR GUNW directory");

        assert_eq!(summary.source_kind, IfgSourceKind::NisarGunw);
        assert_eq!(
            ifg_source_display_label(summary.source_kind),
            "NISAR L2 GUNW"
        );
        assert_eq!(summary.product_count, 2);
        assert_eq!(summary.ready_product_count, 2);
        assert!(summary.mintpy_ready);
        assert_eq!(
            summary.epoch_dates,
            vec!["20261206", "20261218", "20261230"]
        );
        assert_eq!(summary.products[0].temporal_baseline_days, Some(12));
        assert!(summary
            .warnings
            .iter()
            .any(|w| w.contains("ionospherePhaseScreen")));

        let ws_target = dir.join("nisar_ws");
        let prep_res = runtime
            .prepare_workspace(
                &data_dir,
                &IfgPrepareWorkspaceRequest {
                    stack_id: summary.stack_id.clone(),
                    workspace_dir: Some(ws_target.to_string_lossy().into_owned()),
                    use_gacos: false,
                    tropo_method: None,
                    unwrap_error_method: None,
                    coherence_threshold: None,
                    reference_lalo: None,
                },
            )
            .expect("NISAR L2 GUNW prepare_workspace should succeed via direct-pass path");
        assert_eq!(prep_res.stack_id, summary.stack_id);
        assert_eq!(prep_res.unpacked_pair_count, 2);
        assert_eq!(prep_res.total_pair_count, 2);
        assert!(prep_res.generated_files.is_empty());
        assert!(prep_res.effective_input_dir.ends_with("gunw_stack"));
        assert!(Path::new(&prep_res.workspace_dir).is_dir());

        // Mixed incompatible layout emits non-blocking warning instead of dropping NISAR stack.
        let opera = "OPERA_L3_DISP-S1_IW_F001_VV_20260101_20260113_v1.h5";
        fs::write(gunw_dir.join(opera), b"synthetic-opera").unwrap();
        let mixed = runtime
            .import_local_dir(
                &data_dir,
                &IfgImportLocalDirRequest {
                    dir_path: gunw_dir.to_string_lossy().into_owned(),
                    stack_name: None,
                    conda_env_path: None,
                },
            )
            .expect("mixed dir should still scan with warning");
        assert_eq!(mixed.source_kind, IfgSourceKind::NisarGunw);
        assert!(mixed
            .warnings
            .iter()
            .any(|w| w.contains("混有 1 项非 NISAR")));
        let _ = fs::remove_dir_all(&dir);
    }
}
