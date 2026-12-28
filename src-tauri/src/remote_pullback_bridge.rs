//! Validated landing bridge from remote SSH/SLURM pullbacks into local EOStage
//! InSAR projects, `ifg_manifest`, and MintPy handoff directories.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use insar_agent::insar_engine_adapter::{
    InsarRemoteEngineKind, InsarStackJobSpec, MintpyBridgeOutput,
};
use insar_agent::pullback_validator::{PullbackManifest, PullbackValidator};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::ifg_manifest::IfgManifestRuntimeState as IfgS;
use crate::insar_assistant_tools::{
    InsarEventEmitter, INSAR_MAP_OVERLAY_READY_EVENT, INSAR_PROJECT_UPDATED_EVENT,
};
use crate::insar_project::{
    self, InsarL2EngineKind, InsarProjectRunEntry, InsarProjectRuntimeState as ProjS,
    InsarRunMetricsSnapshot, InsarSopRecipeId, RemoteComputeProjectBinding,
};
use crate::remote_compute_commands::{map_e, pb_io, rc_err};
use crate::workspace_commands::strip_windows_verbatim_disk_prefix;
use crate::ShellError;

type Res<T> = Result<T, ShellError>;

pub const PULLBACK_MANIFEST_FILENAME: &str = "pullback_manifest.v1.json";

pub fn engine_slug(engine: InsarRemoteEngineKind) -> &'static str {
    match engine {
        InsarRemoteEngineKind::Isce2TopsStack => "isce2",
        InsarRemoteEngineKind::Isce2AlosStack => "isce2_alos",
        InsarRemoteEngineKind::GammaCommercial => "gamma",
        InsarRemoteEngineKind::Isce3CompassNisar => "isce3",
        InsarRemoteEngineKind::OperaDolphin => "dolphin",
    }
}

pub(crate) fn is_safe_id(raw: &str) -> bool {
    let trimmed = raw.trim();
    !trimmed.is_empty()
        && trimmed.len() <= 96
        && !trimmed.starts_with('.')
        && !trimmed.contains("..")
        && trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

pub(crate) fn normalize_persisted_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    strip_windows_verbatim_disk_prefix(&raw).unwrap_or_else(|_| raw.into_owned())
}

fn is_disallowed_root_or_system_dir(path: &Path) -> bool {
    let raw = path.to_string_lossy();
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "/" || trimmed == "\\" {
        return true;
    }
    let normalized = trimmed.replace('\\', "/");
    let lower = normalized.trim_end_matches('/').to_ascii_lowercase();
    if lower.is_empty() {
        return true;
    }
    if lower.len() == 2 && lower.as_bytes()[1] == b':' {
        return true;
    }
    const SYSTEM_PREFIXES: &[&str] = &[
        "/etc",
        "/private/etc",
        "/usr",
        "/bin",
        "/sbin",
        "/system",
        "/library",
        "/proc",
        "/sys",
        "/dev",
        "/boot",
        "/root",
        "c:/windows",
        "c:/program files",
        "c:/program files (x86)",
        "c:/programdata",
    ];
    if SYSTEM_PREFIXES
        .iter()
        .any(|prefix| lower == *prefix || lower.starts_with(&format!("{prefix}/")))
    {
        return true;
    }
    path.components().any(|c| {
        let seg = c.as_os_str().to_string_lossy().to_ascii_lowercase();
        matches!(seg.as_str(), ".ssh" | ".gnupg" | ".aws" | ".kube")
    })
}

/// Validates `project_root` before initiating any remote SSH transfer or landing
/// pullback files locally: must be an existing non-symlink absolute directory,
/// outside OS/system/credential directories, and (when `require_manifest` is true)
/// contain a valid `project.eostage.json` manifest.
pub(crate) fn validate_project_root_dir(raw: &Path, require_manifest: bool) -> Res<PathBuf> {
    let raw_str = raw.to_string_lossy();
    let stripped = strip_windows_verbatim_disk_prefix(&raw_str)
        .map_err(|e| rc_err("REMOTE_PULLBACK_INVALID_PROJECT_ROOT", e.message_key))?;
    let path = PathBuf::from(stripped.trim());
    if !path.is_absolute() {
        return Err(rc_err(
            "REMOTE_PULLBACK_INVALID_PROJECT_ROOT",
            "project_root must be an absolute directory path",
        ));
    }
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(rc_err(
            "REMOTE_PULLBACK_INVALID_PROJECT_ROOT",
            "project_root must not contain parent-directory traversal segments",
        ));
    }
    if is_disallowed_root_or_system_dir(&path) {
        return Err(rc_err(
            "REMOTE_PULLBACK_INVALID_PROJECT_ROOT",
            "project_root must not point to a root, system, or credential directory",
        ));
    }
    let meta = fs::symlink_metadata(&path).map_err(|_| {
        rc_err(
            "REMOTE_PULLBACK_INVALID_PROJECT_ROOT",
            "project_root does not exist or cannot be inspected",
        )
    })?;
    if meta.file_type().is_symlink() {
        return Err(rc_err(
            "REMOTE_PULLBACK_SYMLINK",
            "project_root must not be a symbolic link",
        ));
    }
    if !meta.is_dir() {
        return Err(rc_err(
            "REMOTE_PULLBACK_INVALID_PROJECT_ROOT",
            "project_root must be an existing directory",
        ));
    }
    let canon = fs::canonicalize(&path).map_err(|_| {
        rc_err(
            "REMOTE_PULLBACK_INVALID_PROJECT_ROOT",
            "failed to canonicalize project_root",
        )
    })?;
    let canon_clean = PathBuf::from(normalize_persisted_path(&canon));
    if is_disallowed_root_or_system_dir(&canon_clean) {
        return Err(rc_err(
            "REMOTE_PULLBACK_INVALID_PROJECT_ROOT",
            "canonical project_root resolves to a disallowed system or credential directory",
        ));
    }
    if require_manifest {
        let manifest_path = canon_clean.join(insar_project::INSAR_PROJECT_MANIFEST_FILENAME);
        let m_meta = fs::symlink_metadata(&manifest_path).map_err(|_| {
            rc_err(
                "REMOTE_PULLBACK_INVALID_PROJECT_ROOT",
                "project_root must contain project.eostage.json",
            )
        })?;
        if m_meta.file_type().is_symlink() || !m_meta.is_file() {
            return Err(rc_err(
                "REMOTE_PULLBACK_INVALID_PROJECT_ROOT",
                "project.eostage.json must be a regular file",
            ));
        }
        let raw_manifest = fs::read_to_string(&manifest_path).map_err(|_| {
            rc_err(
                "REMOTE_PULLBACK_INVALID_PROJECT_ROOT",
                "failed to read project.eostage.json",
            )
        })?;
        let parsed: serde_json::Value = serde_json::from_str(&raw_manifest).map_err(|_| {
            rc_err(
                "REMOTE_PULLBACK_INVALID_PROJECT_ROOT",
                "project.eostage.json is not valid JSON",
            )
        })?;
        if parsed
            .get("project_id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .is_none_or(str::is_empty)
        {
            return Err(rc_err(
                "REMOTE_PULLBACK_INVALID_PROJECT_ROOT",
                "project.eostage.json is missing a valid project_id",
            ));
        }
    }
    Ok(canon_clean)
}

fn validated_relative_subpath(rel_raw: &str) -> Res<PathBuf> {
    let rel = Path::new(rel_raw);
    if rel.is_absolute() || rel_raw.trim().is_empty() || rel_raw.contains('\\') {
        return Err(rc_err(
            "REMOTE_PULLBACK_POLICY_DENIED",
            "Invalid relative path in pullback manifest",
        ));
    }
    let mut clean = PathBuf::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(seg) => {
                let s = seg.to_string_lossy();
                if s.is_empty() || s == "." || s == ".." {
                    return Err(rc_err(
                        "REMOTE_PULLBACK_POLICY_DENIED",
                        "Invalid path segment in pullback manifest",
                    ));
                }
                clean.push(seg);
            }
            _ => {
                return Err(rc_err(
                    "REMOTE_PULLBACK_POLICY_DENIED",
                    "Non-normal path component in pullback manifest",
                ));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(rc_err(
            "REMOTE_PULLBACK_POLICY_DENIED",
            "Empty relative path in pullback manifest",
        ));
    }
    Ok(clean)
}

fn sanitize_mintpy_cfg_lines(raw: &str) -> String {
    raw.lines()
        .map(|line| {
            let trimmed = line.trim_start();
            if trimmed.starts_with("eostage.") {
                format!("# {trimmed}")
            } else {
                line.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemotePullbackLandReceipt {
    pub stack_id: String,
    pub stack_dir: PathBuf,
    pub handoff_dir: PathBuf,
    pub qc_summary_path: PathBuf,
    pub pullback_manifest_path: PathBuf,
    pub recommended_mintpy_cfg_path: Option<PathBuf>,
    pub dolphin_handoff_hint: Option<String>,
    pub direct_velocity_h5_path: Option<PathBuf>,
    pub quicklook_png_paths: Vec<PathBuf>,
    pub verified_files: Vec<String>,
    pub total_bytes: u64,
    pub manifest_registered: bool,
    pub project_updated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
}

/// Traverses `rel_dir` component-by-component under `root`, creating missing
/// directories with `fs::create_dir` and rejecting any symlink or non-directory
/// ancestor without following symlinks.
fn ensure_dir_no_symlinks(root: &Path, rel_dir: &Path) -> Res<PathBuf> {
    let root_meta = fs::symlink_metadata(root).map_err(pb_io)?;
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return Err(rc_err(
            "REMOTE_PULLBACK_SYMLINK",
            format!("local root '{}' must be a real directory", root.display()),
        ));
    }
    let mut cur = root.to_path_buf();
    for comp in rel_dir.components() {
        let seg = match comp {
            Component::Normal(s) => s,
            Component::CurDir => continue,
            _ => {
                return Err(rc_err(
                    "REMOTE_PULLBACK_POLICY_DENIED",
                    format!(
                        "unsafe local directory component in '{}'",
                        rel_dir.display()
                    ),
                ));
            }
        };
        let seg_str = seg.to_string_lossy();
        if seg_str.is_empty()
            || seg_str == "."
            || seg_str == ".."
            || seg_str.contains(['/', '\\', '\0'])
        {
            return Err(rc_err(
                "REMOTE_PULLBACK_POLICY_DENIED",
                format!("unsafe local path segment '{seg_str}'"),
            ));
        }
        cur.push(seg);
        match fs::symlink_metadata(&cur) {
            Ok(m) => {
                if m.file_type().is_symlink() || !m.is_dir() {
                    return Err(rc_err(
                        "REMOTE_PULLBACK_SYMLINK",
                        format!(
                            "symlink or non-directory ancestor rejected: '{}'",
                            cur.display()
                        ),
                    ));
                }
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {
                fs::create_dir(&cur).map_err(pb_io)?;
                let created_meta = fs::symlink_metadata(&cur).map_err(pb_io)?;
                if created_meta.file_type().is_symlink() || !created_meta.is_dir() {
                    return Err(rc_err(
                        "REMOTE_PULLBACK_SYMLINK",
                        format!(
                            "symlink ancestor detected after create: '{}'",
                            cur.display()
                        ),
                    ));
                }
            }
            Err(e) => return Err(pb_io(e)),
        }
    }
    Ok(cur)
}

fn write_atomic(project_root: &Path, path: &Path, bytes: &[u8]) -> Res<()> {
    let rel = path.strip_prefix(project_root).map_err(|_| {
        rc_err(
            "REMOTE_PULLBACK_POLICY_DENIED",
            "Destination path escapes project_root",
        )
    })?;
    let rel_parent = rel.parent().unwrap_or_else(|| Path::new(""));
    let dir = ensure_dir_no_symlinks(project_root, rel_parent)?;
    if let Ok(m) = fs::symlink_metadata(path) {
        if m.file_type().is_symlink() || m.is_dir() {
            return Err(rc_err("REMOTE_PULLBACK_SYMLINK", "Symlink rejected"));
        }
    }
    let tmp = dir.join(format!(
        ".tmp_{}_{}",
        path.file_name().and_then(|s| s.to_str()).unwrap_or("f"),
        std::process::id()
    ));
    if fs::symlink_metadata(&tmp).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(rc_err(
            "REMOTE_PULLBACK_SYMLINK",
            "Symlink temp file rejected",
        ));
    }
    fs::write(&tmp, bytes).map_err(pb_io)?;
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        pb_io(e)
    })
}

#[allow(clippy::too_many_arguments)]
pub fn land_validated_pullback(
    data_dir: &Path,
    ifg: &IfgS,
    proj: &ProjS,
    emitter: Option<&InsarEventEmitter>,
    spec: &InsarStackJobSpec,
    slurm_job_id: &str,
    project_root: &Path,
    staging_dir: &Path,
    manifest: &PullbackManifest,
    bridge: &MintpyBridgeOutput,
    recipe_id: InsarSopRecipeId,
) -> Res<RemotePullbackLandReceipt> {
    let rid = spec.run_id.trim();
    if !is_safe_id(rid) {
        return Err(rc_err("REMOTE_PULLBACK_INVALID_TOKEN", "Invalid run_id"));
    }
    let canon_project_root = validate_project_root_dir(project_root, false)?;
    let slug = engine_slug(spec.engine);
    let val = PullbackValidator::default();
    let total_bytes = val.validate_manifest(manifest).map_err(|e| {
        let msg = e.to_string();
        let code = if msg.to_ascii_lowercase().contains("quota")
            || msg.to_ascii_lowercase().contains("exceed")
            || msg.to_ascii_lowercase().contains("limit")
        {
            "ERR_PULLBACK_QUOTA_EXCEEDED"
        } else {
            "REMOTE_PULLBACK_POLICY_DENIED"
        };
        rc_err(code, msg)
    })?;
    for entry in &manifest.files {
        val.verify_pulled_file_under_root(staging_dir, entry)
            .map_err(map_e("REMOTE_PULLBACK_VERIFY_FAILED"))?;
    }

    let stack_rel = PathBuf::from("03_Ifg_Stacks").join(format!("remote_{slug}_{rid}"));
    let qc_dir = ensure_dir_no_symlinks(&canon_project_root, &stack_rel.join("qc"))?;
    let der_dir = ensure_dir_no_symlinks(&canon_project_root, &stack_rel.join("derived"))?;
    let h_dir = ensure_dir_no_symlinks(
        &canon_project_root,
        &PathBuf::from("04_Inversion_Runs").join(format!("remote_{rid}")),
    )?;
    let s_dir = canon_project_root.join(&stack_rel);

    let (mut files, mut pngs, mut vel_h5) = (Vec::new(), Vec::new(), None);
    let mut seen_destinations: BTreeSet<PathBuf> = BTreeSet::new();
    for e in &manifest.files {
        let clean_rel = validated_relative_subpath(&e.rel_path)?;
        let fname = clean_rel
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| rc_err("REMOTE_PULLBACK_IO", "missing filename"))?;
        let lo = fname.to_ascii_lowercase();
        let first_seg = clean_rel
            .components()
            .next()
            .map(|c| c.as_os_str().to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        let dst = if first_seg == "derived" || first_seg == "qc" {
            s_dir.join(&clean_rel)
        } else if lo.ends_with(".h5") {
            der_dir.join(&clean_rel)
        } else {
            qc_dir.join(&clean_rel)
        };
        if !seen_destinations.insert(dst.clone()) {
            return Err(rc_err(
                "REMOTE_PULLBACK_PATH_COLLISION",
                format!("duplicate pullback destination '{}'", e.rel_path),
            ));
        }
        write_atomic(
            &canon_project_root,
            &dst,
            &fs::read(staging_dir.join(&clean_rel)).map_err(pb_io)?,
        )?;
        files.push(e.rel_path.clone());
        if lo.ends_with(".png") {
            pngs.push(dst);
        } else if lo == "geo_velocity.h5" || (lo == "velocity.h5" && vel_h5.is_none()) {
            vel_h5 = Some(dst);
        }
    }

    let pullback_manifest_path = qc_dir.join(PULLBACK_MANIFEST_FILENAME);
    write_atomic(
        &canon_project_root,
        &pullback_manifest_path,
        &serde_json::to_vec_pretty(manifest).map_err(pb_io)?,
    )?;

    let s_dir_str = normalize_persisted_path(&s_dir);
    let h_dir_str = normalize_persisted_path(&h_dir);
    let qc_path = qc_dir.join("qc_summary.json");
    let qc = json!({
        "schema_version": 1,
        "engine": slug,
        "run_id": rid,
        "slurm_job_id": slurm_job_id,
        "total_bytes": total_bytes,
        "verified_files": files,
        "pullback_manifest": normalize_persisted_path(&pullback_manifest_path),
        "mintpy_load_processor": bridge.mintpy_load_processor,
        "qc_metrics": bridge.qc_metrics,
        "qc_warnings": bridge.qc_warnings
    });
    write_atomic(
        &canon_project_root,
        &qc_path,
        &serde_json::to_vec_pretty(&qc).map_err(pb_io)?,
    )?;

    let (cfg_path, hint) = if bridge
        .mintpy_load_processor
        .trim()
        .eq_ignore_ascii_case("none")
    {
        (
            None,
            Some("mintpy_load_processor=none: use Dolphin handoff or derived velocity.h5.".into()),
        )
    } else {
        let cfg = h_dir.join("recommended_mintpy.cfg");
        let sanitized_bridge_cfg = sanitize_mintpy_cfg_lines(bridge.recommended_mintpy_cfg.trim());
        let body = format!(
            "# EOStage-Source: remote_hpc\n# EOStage-Remote-Engine: {slug}\n# EOStage-Remote-JobId: {slurm_job_id}\n# EOStage-Remote-RunId: {rid}\n# EOStage-Remote-StackDir: {s_dir_str}\nmintpy.load.processor = {}\n{}\n",
            bridge.mintpy_load_processor.trim(),
            sanitized_bridge_cfg
        );
        write_atomic(&canon_project_root, &cfg, body.as_bytes())?;
        (Some(cfg), None)
    };
    let hj = json!({
        "schema_version": 1,
        "engine": slug,
        "run_id": rid,
        "stack_dir": s_dir_str,
        "recommended_mintpy_cfg": cfg_path.as_deref().map(normalize_persisted_path),
        "dolphin_handoff_hint": hint,
        "direct_velocity_h5": vel_h5.as_deref().map(normalize_persisted_path),
        "pullback_manifest": normalize_persisted_path(&pullback_manifest_path),
    });
    write_atomic(
        &canon_project_root,
        &h_dir.join("mintpy_handoff.json"),
        &serde_json::to_vec_pretty(&hj).map_err(pb_io)?,
    )?;

    let stack_id = format!("remote_hpc:{slug}:{rid}");
    let pri = vel_h5
        .as_deref()
        .or(cfg_path.as_deref())
        .or(Some(qc_path.as_path()));
    ifg.register_remote_pullback_stack(
        data_dir,
        &stack_id,
        &format!("Remote {slug} ({rid})"),
        slug,
        slurm_job_id,
        &s_dir,
        &h_dir,
        pri,
        total_bytes,
        cfg_path.is_some() || vel_h5.is_some(),
    )?;

    let now = chrono::Utc::now().to_rfc3339();
    let prev = pngs.first().map(|p| normalize_persisted_path(p));
    let run_id_key = format!("remote_{rid}");
    let run_entry = InsarProjectRunEntry {
        run_id: run_id_key.clone(),
        recipe_id,
        l2_engine: InsarL2EngineKind::RemoteSshSlurm,
        created_at: now.clone(),
        finished_at: Some(now),
        final_state: "succeeded".into(),
        workspace_dir: Some(s_dir_str),
        mintpy_dir: Some(h_dir_str.clone()),
        snapshot_dir: None,
        param_overrides_snapshot: BTreeMap::new(),
        metrics: InsarRunMetricsSnapshot::default(),
        mode_quality_status: Some("pass".into()),
        mode_quality_verdict_id: None,
        preview_png_path: prev.clone(),
        preview_png_data_url: None,
        map_overlay_png_path: prev,
        map_overlay_bounds_latlon: None,
        timeseries_base_sha256: None,
    };
    let binding = RemoteComputeProjectBinding {
        profile_id: spec.target_profile_id.clone(),
        engine_kind: slug.into(),
        remote_work_root: spec.zone_w_run_dir.clone(),
        last_run_id: Some(rid.into()),
        last_slurm_job_id: Some(slurm_job_id.into()),
    };
    let project_id = if canon_project_root
        .join(insar_project::INSAR_PROJECT_MANIFEST_FILENAME)
        .is_file()
    {
        let updated_manifest = insar_project::register_remote_pullback_run(
            proj,
            data_dir,
            &canon_project_root,
            &stack_id,
            Some(&h_dir_str),
            binding,
            run_entry,
            recipe_id,
        )?;
        Some(updated_manifest.project_id)
    } else {
        None
    };
    let project_updated = project_id.is_some();

    if let (Some(emit), Some(pid)) = (emitter, project_id.as_deref()) {
        emit(
            INSAR_PROJECT_UPDATED_EVENT,
            json!({
                "project_id": pid,
                "reason": "remote_hpc_pullback_done",
                "run_id": run_id_key,
                "timestamp_ms": now_epoch_ms(),
            }),
        );
        if vel_h5.is_some() || !pngs.is_empty() {
            let layer_kind = if vel_h5.is_some() {
                "velocity"
            } else {
                "coherence"
            };
            emit(
                INSAR_MAP_OVERLAY_READY_EVENT,
                json!({
                    "project_id": pid,
                    "source_kind": "remote_hpc",
                    "layer_kind": layer_kind,
                    "run_id": run_id_key,
                }),
            );
        }
    }
    Ok(RemotePullbackLandReceipt {
        stack_id,
        stack_dir: s_dir,
        handoff_dir: h_dir,
        qc_summary_path: qc_path,
        pullback_manifest_path,
        recommended_mintpy_cfg_path: cfg_path,
        dolphin_handoff_hint: hint,
        direct_velocity_h5_path: vel_h5,
        quicklook_png_paths: pngs,
        verified_files: files,
        total_bytes,
        manifest_registered: true,
        project_updated,
        project_id,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::sync::{Arc, Mutex};

    #[test]
    fn lands_all_four_engines_and_blocks_raw_slc() {
        let sha = |b: &[u8]| {
            Sha256::digest(b)
                .iter()
                .map(|x| format!("{x:02x}"))
                .collect::<String>()
        };
        let tmp = std::env::temp_dir().join(format!("eostage_rpb_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let (d, p, s) = (tmp.join("d"), tmp.join("p"), tmp.join("s"));
        for dir in [
            &d,
            &p,
            &s.join("qc"),
            &s.join("qc/nested"),
            &s.join("derived"),
        ] {
            fs::create_dir_all(dir).unwrap();
        }
        let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x40\0\0\0\x40\x08\x02\0\0\0\0\0\0\0\0\0\0\0IEND\xAE\x42\x60\x82";
        let h5 = b"HDF5_MOCK_VELOCITY_PAYLOAD";
        fs::write(s.join("qc/coherence.png"), png).unwrap();
        fs::write(s.join("qc/nested/coherence.png"), png).unwrap();
        fs::write(s.join("derived/geo_velocity.h5"), h5).unwrap();
        fs::write(s.join("raw.slc"), b"RAW_SLC").unwrap();
        let (ifg, proj) = (IfgS::new(), ProjS::new());
        let cr = serde_json::from_value(
            json!({"name":"R","root_dir":p,"active_recipe_id":"sop03_hyp3_mintpy_sbas"}),
        )
        .unwrap();
        let created = insar_project::create_project(&proj, &d, &cr).unwrap();
        let m_ok: PullbackManifest = serde_json::from_str(&format!(
            r#"{{"schema_version":1,"run_id":"t","files":[{{"rel_path":"qc/coherence.png","byte_size":{},"sha256":"{}","is_quicklook_png":true,"allow_derived_h5":false}},{{"rel_path":"qc/nested/coherence.png","byte_size":{},"sha256":"{}","is_quicklook_png":true,"allow_derived_h5":false}},{{"rel_path":"derived/geo_velocity.h5","byte_size":{},"sha256":"{}","is_quicklook_png":false,"allow_derived_h5":true}}]}}"#,
            png.len(),
            sha(png),
            png.len(),
            sha(png),
            h5.len(),
            sha(h5)
        ))
        .unwrap();
        let mk = |eng: &str, run: &str, pn: &str| -> (InsarStackJobSpec, MintpyBridgeOutput) {
            let sp = serde_json::from_str(&format!(r#"{{"target_profile_id":"h1","project_id":"p1","run_id":"{run}","engine":"{eng}","sensor":"sentinel-1","aoi_bbox_snwe":[30.0,31.0,100.0,101.0],"zone_r_slc_dir":"/r","zone_r_dem_path":"/d","zone_w_run_dir":"/s","slurm_partition":"g","cpus_per_task":8,"mem_gb":32,"gpus":0,"walltime_hours":4,"max_pullback_bytes":1048576}}"#)).unwrap();
            let br = serde_json::from_str(&format!(r#"{{"engine":"{eng}","local_qc_dir":"{}","local_manifest_path":"{}","mintpy_load_processor":"{pn}","recommended_mintpy_cfg":"mintpy.load.unwFile=derived/geo_velocity.h5","pulled_files":[],"pulled_quicklooks":[],"total_pulled_bytes":128,"qc_metrics":{{}},"qc_warnings":[]}}"#, s.join("qc").display(), s.join("m.json").display())).unwrap();
            (sp, br)
        };
        let events: Arc<Mutex<Vec<(String, serde_json::Value)>>> = Arc::new(Mutex::new(Vec::new()));
        let events_cb = Arc::clone(&events);
        let emitter: InsarEventEmitter = Arc::new(move |ev, payload| {
            events_cb.lock().unwrap().push((ev.to_owned(), payload));
        });
        for (i, (eng, pn, cfg)) in [
            ("isce2_tops_stack", "isce", true),
            ("gamma_commercial", "gamma", true),
            ("isce3_compass_nisar", "none", false),
            ("opera_dolphin", "dolphin", true),
        ]
        .iter()
        .enumerate()
        {
            let (sp, br) = mk(eng, &format!("r{i}"), pn);
            let r = land_validated_pullback(
                &d,
                &ifg,
                &proj,
                Some(&emitter),
                &sp,
                "99",
                &p,
                &s,
                &m_ok,
                &br,
                InsarSopRecipeId::Sop03Hyp3MintpySbas,
            )
            .unwrap();
            assert!(
                r.manifest_registered
                    && r.project_updated
                    && r.project_id.as_deref() == Some(created.project_id.as_str())
                    && r.qc_summary_path.is_file()
                    && r.pullback_manifest_path.is_file()
                    && r.stack_dir.join("qc/nested/coherence.png").is_file()
                    && r.direct_velocity_h5_path
                        .as_ref()
                        .is_some_and(|f| f.is_file())
            );
            assert_eq!(
                (
                    r.recommended_mintpy_cfg_path.is_some(),
                    r.dolphin_handoff_hint.is_some()
                ),
                (*cfg, !*cfg)
            );
            if let Some(cfg_file) = &r.recommended_mintpy_cfg_path {
                let text = fs::read_to_string(cfg_file).unwrap();
                assert!(!text.contains("\neostage.remote.stackDir"));
                assert!(text.contains("# EOStage-Remote-StackDir:"));
            }
        }
        let recorded = events.lock().unwrap();
        assert_eq!(recorded.len(), 8);
        assert_eq!(recorded[0].0, INSAR_PROJECT_UPDATED_EVENT);
        assert_eq!(recorded[0].1["project_id"], created.project_id);
        assert_eq!(recorded[0].1["reason"], "remote_hpc_pullback_done");
        assert!(recorded[0].1["timestamp_ms"].as_u64().is_some());
        assert_eq!(recorded[1].0, INSAR_MAP_OVERLAY_READY_EVENT);
        assert_eq!(recorded[1].1["project_id"], created.project_id);
        assert_eq!(recorded[1].1["source_kind"], "remote_hpc");
        assert_eq!(recorded[1].1["layer_kind"], "velocity");

        assert_eq!(ifg.list_manifests_readonly(&d).unwrap().stacks.len(), 4);
        let bad: PullbackManifest = serde_json::from_str(&format!(r#"{{"schema_version":1,"run_id":"b","files":[{{"rel_path":"raw.slc","byte_size":7,"sha256":"{}","is_quicklook_png":false,"allow_derived_h5":false}}]}}"#, sha(b"RAW_SLC"))).unwrap();
        let (sp, br) = mk("isce2_tops_stack", "bad", "isce");
        assert_eq!(
            land_validated_pullback(
                &d,
                &ifg,
                &proj,
                None,
                &sp,
                "99",
                &p,
                &s,
                &bad,
                &br,
                InsarSopRecipeId::Sop03Hyp3MintpySbas
            )
            .unwrap_err()
            .code,
            "REMOTE_PULLBACK_POLICY_DENIED"
        );
        assert!(!p.join("03_Ifg_Stacks/remote_isce2_bad").exists());
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn validates_project_root_boundaries_and_rejects_system_and_symlink_dirs() {
        let tmp = std::env::temp_dir().join(format!("eostage_rpb_root_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        assert!(validate_project_root_dir(Path::new("relative/dir"), false).is_err());
        #[cfg(unix)]
        {
            assert!(validate_project_root_dir(Path::new("/"), false).is_err());
            assert!(validate_project_root_dir(Path::new("/etc"), false).is_err());
            let link = tmp.join("sym_root");
            std::os::unix::fs::symlink(&tmp, &link).unwrap();
            assert_eq!(
                validate_project_root_dir(&link, false).unwrap_err().code,
                "REMOTE_PULLBACK_SYMLINK"
            );
        }
        assert!(validate_project_root_dir(&tmp, true).is_err());
        let _ = fs::remove_dir_all(&tmp);
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlink_ancestor_before_landing_pullback_files() {
        let sha = |b: &[u8]| {
            Sha256::digest(b)
                .iter()
                .map(|x| format!("{x:02x}"))
                .collect::<String>()
        };
        let tmp = std::env::temp_dir().join(format!("eostage_rpb_sym_anc_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let (d, p, s, outside) = (
            tmp.join("d"),
            tmp.join("p"),
            tmp.join("s"),
            tmp.join("outside"),
        );
        for dir in [&d, &p, &s.join("derived"), &outside] {
            fs::create_dir_all(dir).unwrap();
        }
        let h5 = b"HDF5_ESCAPE_TEST_PAYLOAD";
        fs::write(s.join("derived/geo_velocity.h5"), h5).unwrap();

        // Plant a symlink at destination ancestor `03_Ifg_Stacks/remote_isce2_run1/derived -> outside`.
        let stack_parent = p.join("03_Ifg_Stacks/remote_isce2_run1");
        fs::create_dir_all(&stack_parent).unwrap();
        std::os::unix::fs::symlink(&outside, stack_parent.join("derived")).unwrap();

        let (ifg, proj) = (IfgS::new(), ProjS::new());
        let manifest: PullbackManifest = serde_json::from_str(&format!(
            r#"{{"schema_version":1,"run_id":"run1","files":[{{"rel_path":"derived/geo_velocity.h5","byte_size":{},"sha256":"{}","is_quicklook_png":false,"allow_derived_h5":true}}]}}"#,
            h5.len(),
            sha(h5)
        ))
        .unwrap();
        let sp: InsarStackJobSpec = serde_json::from_str(
            r#"{"target_profile_id":"h1","project_id":"p1","run_id":"run1","engine":"isce2_tops_stack","sensor":"sentinel-1","aoi_bbox_snwe":[30.0,31.0,100.0,101.0],"zone_r_slc_dir":"/r","zone_r_dem_path":"/d","zone_w_run_dir":"/s","slurm_partition":"g","cpus_per_task":8,"mem_gb":32,"gpus":0,"walltime_hours":4,"max_pullback_bytes":1048576}"#, 
        )
        .unwrap();
        let br: MintpyBridgeOutput = serde_json::from_str(&format!(
            r#"{{"engine":"isce2_tops_stack","local_qc_dir":"{}","local_manifest_path":"{}","mintpy_load_processor":"isce","recommended_mintpy_cfg":"","pulled_files":[],"pulled_quicklooks":[],"total_pulled_bytes":24,"qc_metrics":{{}},"qc_warnings":[]}}"#,
            s.join("qc").display(),
            s.join("m.json").display()
        ))
        .unwrap();

        let err = land_validated_pullback(
            &d,
            &ifg,
            &proj,
            None,
            &sp,
            "99",
            &p,
            &s,
            &manifest,
            &br,
            InsarSopRecipeId::Sop03Hyp3MintpySbas,
        )
        .expect_err("symlink ancestor in destination must be rejected");
        assert_eq!(err.code, "REMOTE_PULLBACK_SYMLINK");
        assert!(
            !outside.join("geo_velocity.h5").exists(),
            "pullback must never write through symlink ancestor to outside dir"
        );
        assert_eq!(
            fs::read_dir(&outside).unwrap().count(),
            0,
            "outside directory must remain completely untouched"
        );
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn prefers_geo_velocity_over_radar_velocity_in_handoff_regardless_of_order() {
        let sha = |b: &[u8]| {
            Sha256::digest(b)
                .iter()
                .map(|x| format!("{x:02x}"))
                .collect::<String>()
        };
        let tmp = std::env::temp_dir().join(format!("eostage_rpb_geovel_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let (d, p, s) = (tmp.join("d"), tmp.join("p"), tmp.join("s"));
        for dir in [&d, &p, &s.join("derived")] {
            fs::create_dir_all(dir).unwrap();
        }
        let radar = b"HDF5_RADAR_VELOCITY";
        let geo = b"HDF5_GEO_VELOCITY";
        fs::write(s.join("derived/velocity.h5"), radar).unwrap();
        fs::write(s.join("derived/geo_velocity.h5"), geo).unwrap();

        let (ifg, proj) = (IfgS::new(), ProjS::new());
        // Place geo_velocity.h5 BEFORE velocity.h5 so radar velocity is visited second.
        let manifest: PullbackManifest = serde_json::from_str(&format!(
            r#"{{"schema_version":1,"run_id":"geopref","files":[{{"rel_path":"derived/geo_velocity.h5","byte_size":{},"sha256":"{}","is_quicklook_png":false,"allow_derived_h5":true}},{{"rel_path":"derived/velocity.h5","byte_size":{},"sha256":"{}","is_quicklook_png":false,"allow_derived_h5":true}}]}}"#,
            geo.len(),
            sha(geo),
            radar.len(),
            sha(radar)
        ))
        .unwrap();
        let sp: InsarStackJobSpec = serde_json::from_str(
            r#"{"target_profile_id":"h1","project_id":"p1","run_id":"geopref","engine":"isce2_tops_stack","sensor":"sentinel-1","aoi_bbox_snwe":[30.0,31.0,100.0,101.0],"zone_r_slc_dir":"/r","zone_r_dem_path":"/d","zone_w_run_dir":"/s","slurm_partition":"g","cpus_per_task":8,"mem_gb":32,"gpus":0,"walltime_hours":4,"max_pullback_bytes":1048576}"#,
        )
        .unwrap();
        let br: MintpyBridgeOutput = serde_json::from_str(&format!(
            r#"{{"engine":"isce2_tops_stack","local_qc_dir":"{}","local_manifest_path":"{}","mintpy_load_processor":"isce","recommended_mintpy_cfg":"","pulled_files":[],"pulled_quicklooks":[],"total_pulled_bytes":36,"qc_metrics":{{}},"qc_warnings":[]}}"#,
            s.join("qc").display(),
            s.join("m.json").display()
        ))
        .unwrap();

        let receipt = land_validated_pullback(
            &d,
            &ifg,
            &proj,
            None,
            &sp,
            "99",
            &p,
            &s,
            &manifest,
            &br,
            InsarSopRecipeId::Sop03Hyp3MintpySbas,
        )
        .unwrap();
        assert_eq!(
            receipt
                .direct_velocity_h5_path
                .as_deref()
                .and_then(|path| path.file_name())
                .and_then(|name| name.to_str()),
            Some("geo_velocity.h5"),
            "handoff must prefer geo_velocity.h5 over radar velocity.h5 regardless of manifest order"
        );
        let _ = fs::remove_dir_all(&tmp);
    }
}
