//! Validated landing bridge from remote SSH/SLURM pullbacks into local EOStage
//! InSAR projects, `ifg_manifest`, and MintPy handoff directories.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use insar_agent::insar_engine_adapter::{
    InsarRemoteEngineKind, InsarStackJobSpec, MintpyBridgeOutput,
};
use insar_agent::pullback_validator::{PullbackManifest, PullbackValidator};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::ifg_manifest::IfgManifestRuntimeState as IfgS;
use crate::insar_assistant_tools::InsarEventEmitter;
use crate::insar_project::{
    self, InsarL2EngineKind, InsarProjectRunEntry, InsarProjectRuntimeState as ProjS,
    InsarRunMetricsSnapshot, InsarSopRecipeId, RemoteComputeProjectBinding,
};
use crate::remote_compute_commands::{map_e, pb_io, rc_err};
use crate::ShellError;

type Res<T> = Result<T, ShellError>;

pub fn engine_slug(engine: InsarRemoteEngineKind) -> &'static str {
    match engine {
        InsarRemoteEngineKind::Isce2TopsStack => "isce2",
        InsarRemoteEngineKind::Isce2AlosStack => "isce2_alos",
        InsarRemoteEngineKind::GammaCommercial => "gamma",
        InsarRemoteEngineKind::Isce3CompassNisar => "isce3",
        InsarRemoteEngineKind::OperaDolphin => "dolphin",
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemotePullbackLandReceipt {
    pub stack_id: String,
    pub stack_dir: PathBuf,
    pub handoff_dir: PathBuf,
    pub qc_summary_path: PathBuf,
    pub recommended_mintpy_cfg_path: Option<PathBuf>,
    pub dolphin_handoff_hint: Option<String>,
    pub direct_velocity_h5_path: Option<PathBuf>,
    pub quicklook_png_paths: Vec<PathBuf>,
    pub verified_files: Vec<String>,
    pub total_bytes: u64,
    pub manifest_registered: bool,
    pub project_updated: bool,
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Res<()> {
    if fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(rc_err("REMOTE_PULLBACK_SYMLINK", "Symlink rejected"));
    }
    let dir = path
        .parent()
        .ok_or_else(|| rc_err("REMOTE_PULLBACK_IO", "parent"))?;
    fs::create_dir_all(dir).map_err(pb_io)?;
    let tmp = dir.join(format!(
        ".tmp_{}_{}",
        path.file_name().and_then(|s| s.to_str()).unwrap_or("f"),
        std::process::id()
    ));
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
    if rid.is_empty()
        || rid.len() > 96
        || rid.contains("..")
        || !rid
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_-.".contains(c))
    {
        return Err(rc_err("REMOTE_PULLBACK_INVALID_TOKEN", "Invalid run_id"));
    }
    let slug = engine_slug(spec.engine);
    let val = PullbackValidator::default();
    let total_bytes = val
        .validate_manifest(manifest)
        .map_err(map_e("REMOTE_PULLBACK_POLICY_DENIED"))?;
    for entry in &manifest.files {
        val.verify_pulled_file_under_root(staging_dir, entry)
            .map_err(map_e("REMOTE_PULLBACK_VERIFY_FAILED"))?;
    }

    let s_dir = project_root
        .join("03_Ifg_Stacks")
        .join(format!("remote_{slug}_{rid}"));
    let (qc_dir, der_dir, h_dir) = (
        s_dir.join("qc"),
        s_dir.join("derived"),
        project_root
            .join("04_Inversion_Runs")
            .join(format!("remote_{rid}")),
    );
    for d in [&qc_dir, &der_dir, &h_dir] {
        fs::create_dir_all(d).map_err(pb_io)?;
    }

    let (mut files, mut pngs, mut vel_h5) = (Vec::new(), Vec::new(), None);
    for e in &manifest.files {
        let f = Path::new(&e.rel_path)
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| rc_err("REMOTE_PULLBACK_IO", "f"))?;
        let lo = f.to_ascii_lowercase();
        let dst = if lo.ends_with(".h5") || e.rel_path.starts_with("derived/") {
            der_dir.join(f)
        } else {
            qc_dir.join(f)
        };
        write_atomic(
            &dst,
            &fs::read(staging_dir.join(&e.rel_path)).map_err(pb_io)?,
        )?;
        files.push(e.rel_path.clone());
        if lo.ends_with(".png") {
            pngs.push(dst);
        } else if matches!(lo.as_str(), "velocity.h5" | "geo_velocity.h5") {
            vel_h5 = Some(dst);
        }
    }

    let qc_path = qc_dir.join("qc_summary.json");
    let qc = json!({"schema_version":1,"engine":slug,"run_id":rid,"slurm_job_id":slurm_job_id,"total_bytes":total_bytes,"verified_files":files,"mintpy_load_processor":bridge.mintpy_load_processor,"qc_metrics":bridge.qc_metrics,"qc_warnings":bridge.qc_warnings});
    write_atomic(&qc_path, &serde_json::to_vec_pretty(&qc).map_err(pb_io)?)?;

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
        let body = format!("# EOStage Remote ({slug})\nmintpy.load.processor = {}\neostage.remote.stackDir = {}\n{}\n", bridge.mintpy_load_processor, s_dir.display(), bridge.recommended_mintpy_cfg.trim());
        write_atomic(&cfg, body.as_bytes())?;
        (Some(cfg), None)
    };
    let hj = json!({"schema_version":1,"engine":slug,"run_id":rid,"stack_dir":s_dir,"recommended_mintpy_cfg":cfg_path,"dolphin_handoff_hint":hint,"direct_velocity_h5":vel_h5});
    write_atomic(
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
    let prev = pngs.first().map(|p| p.to_string_lossy().into_owned());
    let run_entry = InsarProjectRunEntry {
        run_id: format!("remote_{rid}"),
        recipe_id,
        l2_engine: InsarL2EngineKind::RemoteSshSlurm,
        created_at: now.clone(),
        finished_at: Some(now),
        final_state: "succeeded".into(),
        workspace_dir: Some(s_dir.to_string_lossy().into_owned()),
        mintpy_dir: Some(h_dir.to_string_lossy().into_owned()),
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
    let project_updated = if project_root
        .join(insar_project::INSAR_PROJECT_MANIFEST_FILENAME)
        .is_file()
    {
        insar_project::register_remote_pullback_run(
            proj,
            data_dir,
            project_root,
            &stack_id,
            Some(&h_dir.to_string_lossy()),
            binding,
            run_entry,
        )?;
        true
    } else {
        false
    };

    if let Some(emit) = emitter {
        emit(
            "insar:project-updated",
            json!({"stack_id":stack_id,"run_id":rid,"engine":slug,"project_updated":project_updated}),
        );
        if let Some(png) = pngs.first() {
            emit(
                "insar:map-overlay-ready",
                json!({"stack_id":stack_id,"overlay_png_path":png,"engine":slug}),
            );
        }
    }
    Ok(RemotePullbackLandReceipt {
        stack_id,
        stack_dir: s_dir,
        handoff_dir: h_dir,
        qc_summary_path: qc_path,
        recommended_mintpy_cfg_path: cfg_path,
        dolphin_handoff_hint: hint,
        direct_velocity_h5_path: vel_h5,
        quicklook_png_paths: pngs,
        verified_files: files,
        total_bytes,
        manifest_registered: true,
        project_updated,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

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
        for dir in [&d, &p, &s.join("qc"), &s.join("derived")] {
            fs::create_dir_all(dir).unwrap();
        }
        let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x40\0\0\0\x40\x08\x02\0\0\0\0\0\0\0\0\0\0\0IEND\xAE\x42\x60\x82";
        let h5 = b"HDF5_MOCK_VELOCITY_PAYLOAD";
        fs::write(s.join("qc/coherence.png"), png).unwrap();
        fs::write(s.join("derived/geo_velocity.h5"), h5).unwrap();
        fs::write(s.join("raw.slc"), b"RAW_SLC").unwrap();
        let (ifg, proj) = (IfgS::new(), ProjS::new());
        let cr = serde_json::from_value(
            json!({"name":"R","root_dir":p,"active_recipe_id":"sop03_hyp3_mintpy_sbas"}),
        )
        .unwrap();
        insar_project::create_project(&proj, &d, &cr).unwrap();
        let m_ok: PullbackManifest = serde_json::from_str(&format!(r#"{{"schema_version":1,"run_id":"t","files":[{{"rel_path":"qc/coherence.png","byte_size":{},"sha256":"{}","is_quicklook_png":true,"allow_derived_h5":false}},{{"rel_path":"derived/geo_velocity.h5","byte_size":{},"sha256":"{}","is_quicklook_png":false,"allow_derived_h5":true}}]}}"#, png.len(), sha(png), h5.len(), sha(h5))).unwrap();
        let mk = |eng: &str, run: &str, pn: &str| -> (InsarStackJobSpec, MintpyBridgeOutput) {
            let sp = serde_json::from_str(&format!(r#"{{"target_profile_id":"h1","project_id":"p1","run_id":"{run}","engine":"{eng}","sensor":"sentinel-1","aoi_bbox_snwe":[30.0,31.0,100.0,101.0],"zone_r_slc_dir":"/r","zone_r_dem_path":"/d","zone_w_run_dir":"/s","slurm_partition":"g","cpus_per_task":8,"mem_gb":32,"gpus":0,"walltime_hours":4,"max_pullback_bytes":1048576}}"#)).unwrap();
            let br = serde_json::from_str(&format!(r#"{{"engine":"{eng}","local_qc_dir":"{}","local_manifest_path":"{}","mintpy_load_processor":"{pn}","recommended_mintpy_cfg":"mintpy.load.unwFile=derived/geo_velocity.h5","pulled_files":[],"pulled_quicklooks":[],"total_pulled_bytes":128,"qc_metrics":{{}},"qc_warnings":[]}}"#, s.join("qc").display(), s.join("m.json").display())).unwrap();
            (sp, br)
        };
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
                None,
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
                    && r.qc_summary_path.is_file()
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
        }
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
}
