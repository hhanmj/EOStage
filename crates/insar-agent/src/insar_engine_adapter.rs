//! Pluggable remote InSAR engine adapter boundary (`InsarEngineAdapter`),
//! canonical plan-digest verification, and shared SLURM/pullback helpers.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{atomic::AtomicBool, Arc};
use std::{fmt, fs, time::Duration};

use serde::{de::DeserializeOwned, Deserialize, Serialize};
use thiserror::Error;

use crate::compute_target::{
    is_valid_strict_identifier as is_id, shell_single_quote as sq,
    validate_abs_posix_path as vpath, SlurmTarget,
};
use crate::pullback_validator::{
    PullbackManifest, PullbackPolicy, PullbackValidationError, PullbackValidator,
    DEFAULT_MAX_PULLBACK_BYTES,
};
use crate::remote_transport::{
    sha256_hex, AllowedRemoteCommand as Cmd, RemoteCommandOutput, RemoteTransportExecutor as Tx,
    TransportError,
};
use crate::slurm_controller::{
    SlurmCancelReceipt, SlurmControllerError, SlurmJobController as Ctrl, SlurmReconcileResult,
    SlurmSubmitRequest,
};

pub const PREFLIGHT_TIMEOUT: Duration = Duration::from_secs(30);
pub const PULLBACK_MANIFEST_REL_PATH: &str = "pullback_manifest.v1.json";
const MAX_PULLBACK_MANIFEST_BYTES: u64 = 4 * 1024 * 1024;
type Flag = Arc<AtomicBool>;
type Res<T> = Result<T, AdapterError>;
type Spec = InsarStackJobSpec;
type Pre = AdapterPreflightReport;
type Plan = GeneratedEnginePlan;
type Hdl = SubmittedJobHandle;
type Bridge = MintpyBridgeOutput;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InsarRemoteEngineKind {
    Isce2TopsStack,
    Isce2AlosStack,
    GammaCommercial,
    Isce3CompassNisar,
    OperaDolphin,
}

impl fmt::Display for InsarRemoteEngineKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Isce2TopsStack => "isce2_tops_stack",
            Self::Isce2AlosStack => "isce2_alos_stack",
            Self::GammaCommercial => "gamma_commercial",
            Self::Isce3CompassNisar => "isce3_compass_nisar",
            Self::OperaDolphin => "opera_dolphin",
        })
    }
}

fn default_max_pullback_bytes() -> u64 {
    DEFAULT_MAX_PULLBACK_BYTES
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InsarStackJobSpec {
    pub target_profile_id: String,
    pub project_id: String,
    pub run_id: String,
    pub engine: InsarRemoteEngineKind,
    pub sensor: String,
    pub aoi_bbox_snwe: [f64; 4],
    pub zone_r_slc_dir: String,
    pub zone_r_dem_path: String,
    pub zone_r_aux_dir: Option<String>,
    pub zone_r_orbit_dir: Option<String>,
    pub zone_w_run_dir: String,
    pub slurm_partition: String,
    pub slurm_account: Option<String>,
    pub cpus_per_task: u32,
    pub mem_gb: u32,
    #[serde(default)]
    pub gpus: u32,
    pub walltime_hours: u32,
    #[serde(default)]
    pub engine_params: serde_json::Value,
    #[serde(default)]
    pub run_remote_mintpy: bool,
    #[serde(default = "default_max_pullback_bytes")]
    pub max_pullback_bytes: u64,
}

impl InsarStackJobSpec {
    pub fn validate_common(&self) -> Res<()> {
        let sec = |m: &str| AdapterError::SecurityRejected(m.into());
        let bad = |m: &str| AdapterError::InvalidSpec(m.into());
        let ids = [
            self.target_profile_id.as_str(),
            &self.project_id,
            &self.run_id,
            &self.sensor,
            &self.slurm_partition,
        ];
        if !ids.into_iter().all(is_id) || !self.slurm_account.as_deref().is_none_or(is_id) {
            return Err(sec("invalid identifier"));
        }
        let [s, n, w, e] = self.aoi_bbox_snwe;
        let ok = |v: f64, lo: f64, hi: f64| v.is_finite() && (lo..=hi).contains(&v);
        if !(ok(s, -90.0, 90.0)
            && ok(n, -90.0, 90.0)
            && ok(w, -180.0, 180.0)
            && ok(e, -180.0, 180.0)
            && s < n
            && w < e)
        {
            return Err(bad("invalid aoi_bbox_snwe"));
        }
        for p in [
            Some(self.zone_r_slc_dir.as_str()),
            Some(&self.zone_r_dem_path),
            Some(&self.zone_w_run_dir),
            self.zone_r_aux_dir.as_deref(),
            self.zone_r_orbit_dir.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            vpath(p, "path").map_err(|e| sec(&e.to_string()))?;
        }
        let zr = self.zone_r_slc_dir.trim_end_matches('/');
        let zw = self.zone_w_run_dir.trim_end_matches('/');
        if zw == zr || zw.starts_with(&format!("{zr}/")) {
            return Err(sec("zone_w overlaps zone_r"));
        }
        if self.cpus_per_task == 0
            || self.mem_gb == 0
            || !(1..=720).contains(&self.walltime_hours)
            || !(1..=DEFAULT_MAX_PULLBACK_BYTES).contains(&self.max_pullback_bytes)
        {
            return Err(bad("invalid resource bounds"));
        }
        Ok(())
    }

    pub fn formatted_bbox_snwe(&self) -> String {
        let [s, n, w, e] = self.aoi_bbox_snwe;
        format!("{s:.6} {n:.6} {w:.6} {e:.6}")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LicenseProbeStatus {
    NotRequired,
    ValidExternal,
    MissingOrExpired,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdapterPreflightReport {
    pub engine: InsarRemoteEngineKind,
    pub passed: bool,
    pub engine_version: Option<String>,
    #[serde(default)]
    pub detected_binaries: BTreeMap<String, String>,
    pub gpu_available: bool,
    pub gpu_model: Option<String>,
    pub zone_r_readonly_verified: bool,
    pub zone_w_free_gb: f64,
    pub license_status: LicenseProbeStatus,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default)]
    pub blockers: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GeneratedScriptFile {
    pub remote_abs_path: String,
    pub content: String,
    pub posix_mode: u32,
    pub sha256: String,
}

impl GeneratedScriptFile {
    pub fn new(remote_abs_path: String, content: String, posix_mode: u32) -> Self {
        let sha256 = sha256_hex(content.as_bytes());
        Self {
            remote_abs_path,
            content,
            posix_mode,
            sha256,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GeneratedEnginePlan {
    pub engine: InsarRemoteEngineKind,
    pub plan_digest_sha256: String,
    pub entry_sbatch_path: String,
    pub files_to_upload: Vec<GeneratedScriptFile>,
    pub slurm_submit_argv: Vec<String>,
    pub stage_chain_count: u32,
    pub estimated_disk_gb: f64,
    #[serde(default)]
    pub empirical_guardrails_applied: Vec<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubmittedJobHandle {
    pub engine: InsarRemoteEngineKind,
    pub project_id: String,
    pub run_id: String,
    pub plan_digest_sha256: String,
    pub client_submission_token: String,
    pub slurm_job_id: String,
    pub slurm_job_name: String,
    #[serde(default)]
    pub dependent_job_ids: Vec<String>,
    pub zone_w_run_dir: String,
    pub reused_existing_job: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MintpyBridgeOutput {
    pub engine: InsarRemoteEngineKind,
    pub local_qc_dir: PathBuf,
    pub local_manifest_path: PathBuf,
    pub mintpy_load_processor: String,
    pub recommended_mintpy_cfg: String,
    pub pulled_files: Vec<PathBuf>,
    pub pulled_quicklooks: Vec<PathBuf>,
    pub total_pulled_bytes: u64,
    pub qc_metrics: serde_json::Value,
    #[serde(default)]
    pub qc_warnings: Vec<String>,
}

#[derive(Debug, Error)]
pub enum AdapterError {
    #[error("invalid job spec: {0}")]
    InvalidSpec(String),
    #[error("invalid engine params: {0}")]
    InvalidEngineParams(String),
    #[error("preflight blocked: {0:?}")]
    PreflightBlocked(Vec<String>),
    #[error("plan digest mismatch (expected={expected}, actual={actual})")]
    PlanDigestMismatch { expected: String, actual: String },
    #[error("security rejected: {0}")]
    SecurityRejected(String),
    #[error("transport error: {0}")]
    Transport(#[from] TransportError),
    #[error("SLURM controller error: {0}")]
    Slurm(#[from] SlurmControllerError),
    #[error("pullback validation error: {0}")]
    Pullback(#[from] PullbackValidationError),
    #[error("I/O error: {0}")]
    Io(String),
    #[error("serialization error: {0}")]
    Serde(String),
}

pub trait InsarEngineAdapter: Send + Sync {
    fn engine_id(&self) -> InsarRemoteEngineKind;
    fn preflight(&self, s: &Spec, tx: &dyn Tx, c: &Flag) -> Res<Pre>;
    fn plan_and_generate_scripts(&self, s: &Spec, pre: &Pre) -> Res<Plan>;
    fn collect_mintpy_compatible_outputs(
        &self,
        h: &Hdl,
        s: &Spec,
        tx: &dyn Tx,
        d: &Path,
        c: &Flag,
    ) -> Res<Bridge>;

    fn submit(&self, s: &Spec, p: &Plan, tx: &dyn Tx, ctrl: &Ctrl, c: &Flag) -> Res<Hdl> {
        s.validate_common()?;
        verify_engine_plan_digest(s, p)?;
        tx.ensure_connected(c)?;
        let zw = &s.zone_w_run_dir;
        let mut argv: Vec<String> = ["mkdir", "-p", "--"].map(str::to_owned).into();
        argv.extend(["scripts", "logs", "work", "outputs", "qc"].map(|d| format!("{zw}/{d}")));
        let mk = tx.exec_allowlisted(Cmd::PrepareZoneWRunDir, &argv, PREFLIGHT_TIMEOUT, c)?;
        if mk.exit_code != 0 {
            return Err(TransportError::CommandFailed {
                exit_code: mk.exit_code,
                stderr: mk.stderr,
            }
            .into());
        }
        for f in &p.files_to_upload {
            let act = tx.upload_text_file(&f.remote_abs_path, &f.content, f.posix_mode, c)?;
            if !act.eq_ignore_ascii_case(&f.sha256) {
                return Err(AdapterError::PlanDigestMismatch {
                    expected: f.sha256.clone(),
                    actual: act,
                });
            }
        }
        let req = SlurmSubmitRequest {
            project_id: s.project_id.clone(),
            run_id: s.run_id.clone(),
            plan_digest_sha256: p.plan_digest_sha256.clone(),
            remote_batch_script_path: p.entry_sbatch_path.clone(),
            zone_w_run_dir: zw.clone(),
            dependent_job_ids: vec![],
            extra_sbatch_args: vec![],
        };
        let out = ctrl.submit_idempotent(&req, c)?;
        Ok(Hdl {
            engine: self.engine_id(),
            project_id: req.project_id,
            run_id: req.run_id,
            plan_digest_sha256: req.plan_digest_sha256,
            client_submission_token: out.client_submission_token,
            slurm_job_id: out.slurm_job_id,
            slurm_job_name: out.slurm_job_name,
            dependent_job_ids: vec![],
            zone_w_run_dir: req.zone_w_run_dir,
            reused_existing_job: out.reused_existing_job,
        })
    }

    fn poll_status(&self, h: &Hdl, ctrl: &Ctrl, c: &Flag) -> Res<SlurmReconcileResult> {
        Ok(ctrl.poll_and_reconcile(&h.client_submission_token, c)?)
    }

    fn cancel(&self, h: &Hdl, ctrl: &Ctrl, c: &Flag) -> Res<SlurmCancelReceipt> {
        Ok(ctrl.cancel(&h.client_submission_token, c)?)
    }
}

pub fn compute_engine_plan_digest(s: &Spec, files: &[GeneratedScriptFile]) -> Res<String> {
    let mut rows: Vec<_> = files
        .iter()
        .map(|f| {
            (
                &f.remote_abs_path,
                f.posix_mode,
                sha256_hex(f.content.as_bytes()),
            )
        })
        .collect();
    rows.sort();
    let val = serde_json::json!({"schema": "eostage.insar_engine_plan.v1", "spec": s, "bbox": s.formatted_bbox_snwe(), "files": rows});
    Ok(sha256_hex(
        &serde_json::to_vec(&val).map_err(|e| AdapterError::Serde(e.to_string()))?,
    ))
}

pub fn verify_engine_plan_digest(s: &Spec, p: &Plan) -> Res<()> {
    if p.engine != s.engine {
        return Err(AdapterError::InvalidSpec("engine mismatch".into()));
    }
    let chk = |exp: &str, act: String| -> Res<()> {
        if act.eq_ignore_ascii_case(exp) {
            Ok(())
        } else {
            Err(AdapterError::PlanDigestMismatch {
                expected: exp.into(),
                actual: act,
            })
        }
    };
    for f in &p.files_to_upload {
        chk(&f.sha256, sha256_hex(f.content.as_bytes()))?;
    }
    chk(
        &p.plan_digest_sha256,
        compute_engine_plan_digest(s, &p.files_to_upload)?,
    )
}

pub(crate) fn parse_params<T: Default + DeserializeOwned>(s: &Spec) -> Res<T> {
    if s.engine_params.is_null() {
        Ok(T::default())
    } else {
        serde_json::from_value(s.engine_params.clone())
            .map_err(|e| AdapterError::InvalidEngineParams(e.to_string()))
    }
}

fn run_probe(tx: &dyn Tx, argv: &[&str], c: &Flag) -> Res<RemoteCommandOutput> {
    let owned: Vec<String> = argv.iter().map(|s| (*s).to_owned()).collect();
    Ok(tx.exec_allowlisted(Cmd::PreflightProbe, &owned, PREFLIGHT_TIMEOUT, c)?)
}

pub(crate) fn probe_line(tx: &dyn Tx, argv: &[&str], c: &Flag) -> Res<Option<String>> {
    let out = run_probe(tx, argv, c)?;
    let pick = || {
        out.stdout
            .lines()
            .chain(out.stderr.lines())
            .map(str::trim)
            .find(|l| !l.is_empty())
            .map(str::to_owned)
    };
    Ok((out.exit_code == 0).then(pick).flatten())
}

pub(crate) fn probe_bins(
    tx: &dyn Tx,
    c: &Flag,
    bins: &[&str],
    det: &mut BTreeMap<String, String>,
) -> Res<()> {
    for b in bins {
        if let Some(p) = probe_line(tx, &["which", b], c)? {
            det.insert((*b).into(), p);
        }
    }
    Ok(())
}

pub(crate) type PreflightSeed = (
    Option<String>,
    BTreeMap<String, String>,
    Vec<String>,
    Vec<String>,
);

pub(crate) fn finalize_preflight(
    s: &Spec,
    tx: &dyn Tx,
    c: &Flag,
    gpu: bool,
    seed: PreflightSeed,
) -> Res<Pre> {
    let (engine_version, detected_binaries, mut warnings, mut blockers) = seed;
    let zr_r = run_probe(tx, &["test", "-r", &s.zone_r_slc_dir], c)?.exit_code == 0;
    let zr_w = run_probe(tx, &["test", "-w", &s.zone_r_slc_dir], c)?.exit_code == 0;
    if !zr_r {
        blockers.push(format!("Zone-R '{}' not readable", s.zone_r_slc_dir));
    } else if zr_w {
        warnings.push("Zone-R writable; scripts enforce RO".into());
    }
    if run_probe(tx, &["test", "-r", &s.zone_r_dem_path], c)?.exit_code != 0 {
        blockers.push(format!("Zone-R DEM '{}' not readable", s.zone_r_dem_path));
    }
    let zw = &s.zone_w_run_dir;
    let parent = Path::new(zw)
        .parent()
        .and_then(Path::to_str)
        .filter(|p| !p.is_empty() && *p != "/")
        .unwrap_or(zw);
    let df = run_probe(tx, &["df", "-Pk", "--", parent], c)?;
    let kb = df
        .stdout
        .lines()
        .skip(1)
        .find_map(|l| l.split_whitespace().nth(3)?.parse::<f64>().ok());
    let zone_w_free_gb = kb.map_or(0.0, |v| v / (1024.0 * 1024.0));
    if df.exit_code != 0 || zone_w_free_gb < 10.0 {
        warnings.push(format!("Zone-W free space low ({zone_w_free_gb:.1} GiB)"));
    }
    let gq = [
        "nvidia-smi",
        "--query-gpu=name,memory.total",
        "--format=csv,noheader",
    ];
    let gpu_model = if gpu { probe_line(tx, &gq, c)? } else { None };
    Ok(Pre {
        engine: s.engine,
        passed: blockers.is_empty(),
        engine_version,
        detected_binaries,
        gpu_available: gpu_model.is_some(),
        gpu_model,
        zone_r_readonly_verified: zr_r && !zr_w,
        zone_w_free_gb,
        license_status: LicenseProbeStatus::NotRequired,
        warnings,
        blockers,
    })
}

pub(crate) fn render_sbatch_preamble(s: &Spec, job_name: &str, log_prefix: &str) -> String {
    let acc = s
        .slurm_account
        .as_deref()
        .map_or(String::new(), |a| format!("#SBATCH --account={a}\n"));
    let gpu = if s.gpus > 0 {
        format!("#SBATCH --gres=gpu:{}\n", s.gpus)
    } else {
        String::new()
    };
    let (run_q, logs_q) = (sq(&s.run_id), sq(&format!("{}/logs", s.zone_w_run_dir)));
    format!(
        "#!/usr/bin/env bash\n#SBATCH --job-name={job_name}\n#SBATCH --partition={p}\n{acc}\
         #SBATCH --cpus-per-task={c}\n#SBATCH --mem={m}G\n{gpu}#SBATCH --time={w:02}:00:00\n\
         #SBATCH --export=NONE\n#SBATCH --output={zw}/logs/{log_prefix}_%j.out\n\
         #SBATCH --error={zw}/logs/{log_prefix}_%j.err\n\nset -euo pipefail\n\
         export PROJ_NETWORK=OFF\nexport NO_PROXY='*'\nexport CPL_VSIL_CURL_ALLOWED_EXTENSIONS=NONE\n\
         EOSTAGE_RUN_ID={run_q}\nEOSTAGE_LOGS_DIR={logs_q}\n\
         eostage_write_exit_sentinel() {{\n  local rc=$?; local jid=\"${{SLURM_JOB_ID:-unknown}}\"\n\
           [[ \"$jid\" =~ ^[0-9]+(_[0-9]+)?$ ]] || jid='unknown'\n\
           printf '{{\"job_id\":\"%s\",\"slurm_job_id\":\"%s\",\"exit_code\":%d}}\\n' \"$EOSTAGE_RUN_ID\" \"$jid\" \"$rc\" > \"${{EOSTAGE_LOGS_DIR}}/${{jid}}.exit_status.json\"\n\
         }}\ntrap eostage_write_exit_sentinel EXIT",
        p = s.slurm_partition, c = s.cpus_per_task, m = s.mem_gb, w = s.walltime_hours, zw = s.zone_w_run_dir,
    )
}

pub(crate) fn finalize_plan(
    s: &Spec,
    entry: String,
    files: Vec<GeneratedScriptFile>,
    meta: (u32, f64, Vec<String>, Vec<String>),
) -> Res<Plan> {
    let (stage_chain_count, estimated_disk_gb, empirical_guardrails_applied, warnings) = meta;
    let slurm_submit_argv = SlurmTarget::build_sbatch_argv(&entry)
        .map_err(|e| AdapterError::SecurityRejected(e.to_string()))?;
    let plan_digest_sha256 = compute_engine_plan_digest(s, &files)?;
    Ok(Plan {
        engine: s.engine,
        plan_digest_sha256,
        entry_sbatch_path: entry,
        files_to_upload: files,
        slurm_submit_argv,
        stage_chain_count,
        estimated_disk_gb,
        empirical_guardrails_applied,
        warnings,
    })
}

pub(crate) fn finalize_mintpy_bridge(
    h: &Hdl,
    s: &Spec,
    tx: &dyn Tx,
    local_dir: &Path,
    c: &Flag,
    cfg: (&str, String, Vec<String>),
) -> Res<Bridge> {
    s.validate_common()?;
    let (proc_name, recommended_mintpy_cfg, qc_warnings) = cfg;
    let io = |e: std::io::Error| AdapterError::Io(e.to_string());
    let se = |e: serde_json::Error| AdapterError::Serde(e.to_string());
    let local_qc_dir = local_dir.join("03_Ifg_Stacks").join(&h.run_id).join("qc");
    fs::create_dir_all(&local_qc_dir).map_err(io)?;
    let local_manifest_path = local_qc_dir.join(PULLBACK_MANIFEST_REL_PATH);
    let m_url = format!("{}/qc/{PULLBACK_MANIFEST_REL_PATH}", h.zone_w_run_dir);
    let cap = s.max_pullback_bytes.min(MAX_PULLBACK_MANIFEST_BYTES);
    tx.pull_artifact(&m_url, &local_manifest_path, cap, c)?;
    let manifest: PullbackManifest =
        serde_json::from_str(&fs::read_to_string(&local_manifest_path).map_err(io)?).map_err(se)?;
    let val = PullbackValidator::new(PullbackPolicy {
        max_total_bytes: s.max_pullback_bytes,
        ..Default::default()
    });
    let total_pulled_bytes = val.validate_manifest(&manifest)?;
    let (mut pulled_files, mut pulled_quicklooks, mut qc_metrics) =
        (Vec::new(), Vec::new(), serde_json::json!({}));
    for e in &manifest.files {
        let dest = e
            .rel_path
            .split('/')
            .fold(local_qc_dir.clone(), |a, g| a.join(g));
        let r = format!("{}/qc/{}", h.zone_w_run_dir, e.rel_path);
        tx.pull_artifact(&r, &dest, e.byte_size, c)?;
        if val
            .verify_pulled_file_under_root(&local_qc_dir, e)?
            .png_dimensions
            .is_some()
        {
            pulled_quicklooks.push(dest.clone());
        }
        if e.rel_path == "qc_metrics.json" {
            qc_metrics =
                serde_json::from_str(&fs::read_to_string(&dest).map_err(io)?).map_err(se)?;
        }
        pulled_files.push(dest);
    }
    Ok(Bridge {
        engine: h.engine,
        local_qc_dir,
        local_manifest_path,
        mintpy_load_processor: proc_name.into(),
        recommended_mintpy_cfg,
        pulled_files,
        pulled_quicklooks,
        total_pulled_bytes,
        qc_metrics,
        qc_warnings,
    })
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;
    use crate::compute_target::ComputeTargetKind;
    use crate::remote_job_ledger::{RemoteJobLedger, REMOTE_JOB_LEDGER_FILENAME};
    use crate::remote_transport::MockSshTransport;

    pub(crate) fn spec_with(engine: InsarRemoteEngineKind, sensor: &str, p: &str) -> Spec {
        let base = r#"{"target_profile_id":"hpc-01","project_id":"proj_insar","run_id":"run_01","engine":"isce2_tops_stack","sensor":"S1","aoi_bbox_snwe":[36.5,38.0,36.0,38.2],"zone_r_slc_dir":"/gpfs/sar/slc","zone_r_dem_path":"/gpfs/dem/cop30_wgs84.dem","zone_r_aux_dir":"/gpfs/aux/cal","zone_r_orbit_dir":"/gpfs/aux/poeorb","zone_w_run_dir":"/gpfs/scratch/proj_insar/run_01","slurm_partition":"geo-gpu","slurm_account":"insar_pi","cpus_per_task":16,"mem_gb":64,"gpus":1,"walltime_hours":24}"#;
        let mut s: Spec = serde_json::from_str(base).unwrap();
        (s.engine, s.sensor, s.engine_params) =
            (engine, sensor.into(), serde_json::from_str(p).unwrap());
        s
    }

    pub(crate) fn preflight_ok(e: InsarRemoteEngineKind, bins: &[(&str, &str)], gpu: bool) -> Pre {
        let mut r: Pre = serde_json::from_value(serde_json::json!({"engine": e, "passed": true, "engine_version": "1.0.0", "gpu_available": gpu, "gpu_model": gpu.then_some("NVIDIA A100, 81920 MiB"), "zone_r_readonly_verified": true, "zone_w_free_gb": 500.0, "license_status": "not_required"})).unwrap();
        r.detected_binaries = bins
            .iter()
            .map(|(k, v)| ((*k).into(), (*v).into()))
            .collect();
        r
    }

    pub(crate) fn setup_mock_ctrl(tag: &str) -> (PathBuf, Arc<MockSshTransport>, Ctrl) {
        let dir = std::env::temp_dir().join(format!("eostage_{tag}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mock = Arc::new(MockSshTransport::new("hpc-01", ComputeTargetKind::SlurmHpc));
        let ldg = RemoteJobLedger::open(dir.join(REMOTE_JOB_LEDGER_FILENAME)).unwrap();
        (
            dir,
            mock.clone(),
            Ctrl::new(mock, ldg, "insar_user").unwrap(),
        )
    }

    pub(crate) fn seed_pullback_qc(mock: &MockSshTransport, zw: &str, m: &[u8]) {
        let man = serde_json::json!({"schema_version": 1, "run_id": "run_01", "files": [{"rel_path": "qc_metrics.json", "byte_size": m.len(), "sha256": sha256_hex(m), "is_quicklook_png": false, "allow_derived_h5": false}]});
        mock.seed_remote_file(
            format!("{zw}/qc/{PULLBACK_MANIFEST_REL_PATH}"),
            serde_json::to_vec(&man).unwrap(),
        );
        mock.seed_remote_file(format!("{zw}/qc/qc_metrics.json"), m.to_vec());
    }

    pub(crate) fn push_outs(m: &MockSshTransport, xs: &[&str]) {
        for x in xs {
            m.push_exec_stdout(*x);
        }
    }

    pub(crate) fn assert_has(haystack: &str, needles: &[&str]) {
        for n in needles {
            assert!(haystack.contains(n), "missing '{n}'");
        }
    }

    pub(crate) fn assert_sec<T>(r: Res<T>) {
        assert!(matches!(r, Err(AdapterError::SecurityRejected(_))));
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::{assert_sec, spec_with};
    use super::*;
    use InsarRemoteEngineKind::Isce2TopsStack as Tops;

    #[test]
    fn plan_digest_is_deterministic_and_rejects_one_byte_tamper() {
        let spec = spec_with(Tops, "S1", "{}");
        let p1 = "/gpfs/scratch/proj_insar/run_01/scripts/a.sbatch";
        let f1 = GeneratedScriptFile::new(p1.into(), "#!/usr/bin/env bash\necho a\n".into(), 0o750);
        let p2 = "/gpfs/scratch/proj_insar/run_01/scripts/b.cfg";
        let f2 = GeneratedScriptFile::new(p2.into(), "k=v\n".into(), 0o640);
        let d_ab = compute_engine_plan_digest(&spec, &[f1.clone(), f2.clone()]).unwrap();
        let d_ba = compute_engine_plan_digest(&spec, &[f2.clone(), f1.clone()]).unwrap();
        assert_eq!((d_ab.as_str(), d_ab.len()), (d_ba.as_str(), 64));
        let meta = (1, 100.0, vec![], vec![]);
        let mut plan = finalize_plan(&spec, p1.into(), vec![f1, f2], meta).unwrap();
        assert!(verify_engine_plan_digest(&spec, &plan).is_ok());
        let mm = |r: Res<()>| matches!(r, Err(AdapterError::PlanDigestMismatch { .. }));
        plan.files_to_upload[0].content.push(' ');
        assert!(mm(verify_engine_plan_digest(&spec, &plan)));
        plan.files_to_upload[0].sha256 = sha256_hex(plan.files_to_upload[0].content.as_bytes());
        assert!(mm(verify_engine_plan_digest(&spec, &plan)));
        let mut altered = spec;
        altered.mem_gb = 65;
        assert_ne!(
            d_ab,
            compute_engine_plan_digest(&altered, &plan.files_to_upload).unwrap()
        );
    }

    #[test]
    fn spec_validation_blocks_injection_bad_bbox_overlap_and_unknown_fields() {
        let s = || spec_with(Tops, "S1", "{}");
        let (mut a, mut b, mut c, mut d) = (s(), s(), s(), s());
        a.zone_r_slc_dir = "/gpfs/sar;rm -rf /".into();
        b.slurm_partition = "geo\n#SBATCH --nodelist=root".into();
        c.aoi_bbox_snwe = [40.0, 38.0, 36.0, 38.2];
        d.zone_w_run_dir = "/gpfs/sar/slc/sub".into();
        assert_sec(a.validate_common());
        assert_sec(b.validate_common());
        assert_sec(d.validate_common());
        assert!(matches!(
            c.validate_common(),
            Err(AdapterError::InvalidSpec(_))
        ));
        let raw = r#"{"target_profile_id":"p","project_id":"p","run_id":"r","engine":"opera_dolphin","sensor":"NISAR","aoi_bbox_snwe":[0,1,0,1],"zone_r_slc_dir":"/a","zone_r_dem_path":"/b","zone_w_run_dir":"/c","slurm_partition":"cpu","cpus_per_task":4,"mem_gb":16,"walltime_hours":4,"unknown":1}"#;
        assert!(serde_json::from_str::<Spec>(raw).is_err());
    }
}
