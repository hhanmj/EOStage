//! Pluggable remote InSAR engine adapter boundary (`InsarEngineAdapter`),
//! canonical plan-digest verification, and shared SLURM/pullback helpers.

use std::collections::{BTreeMap, BTreeSet};
use std::io::ErrorKind;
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
    TransportError, PYTHON_PKG_VERSION_PROBE_SCRIPT,
};
use crate::slurm_controller::{
    SlurmCancelReceipt, SlurmControllerError, SlurmJobController as Ctrl, SlurmReconcileResult,
    SlurmSubmitRequest,
};

pub const PREFLIGHT_TIMEOUT: Duration = Duration::from_secs(30);
pub const PULLBACK_MANIFEST_REL_PATH: &str = "pullback_manifest.v1.json";
const MAX_PULLBACK_MANIFEST_BYTES: u64 = 4 * 1024 * 1024;
pub const MIN_ZONE_W_FREE_GB: f64 = 10.0;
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

pub(crate) fn canonicalize_f64(v: f64) -> f64 {
    if v == 0.0 {
        0.0
    } else {
        v
    }
}

fn canonicalize_json(v: &serde_json::Value) -> serde_json::Value {
    match v {
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                serde_json::Value::Number(i.into())
            } else if let Some(u) = n.as_u64() {
                serde_json::Value::Number(u.into())
            } else if let Some(f) = n.as_f64() {
                let f = canonicalize_f64(f);
                if f.is_finite()
                    && f.fract() == 0.0
                    && f >= (i64::MIN as f64)
                    && f <= (i64::MAX as f64)
                {
                    serde_json::Value::Number((f as i64).into())
                } else {
                    serde_json::Number::from_f64(f)
                        .map_or(serde_json::Value::Null, serde_json::Value::Number)
                }
            } else {
                v.clone()
            }
        }
        serde_json::Value::Array(arr) => {
            serde_json::Value::Array(arr.iter().map(canonicalize_json).collect())
        }
        serde_json::Value::Object(map) => {
            let sorted: BTreeMap<&String, serde_json::Value> = map
                .iter()
                .map(|(k, val)| (k, canonicalize_json(val)))
                .collect();
            let mut out = serde_json::Map::with_capacity(sorted.len());
            for (k, val) in sorted {
                out.insert(k.clone(), val);
            }
            serde_json::Value::Object(out)
        }
        _ => v.clone(),
    }
}

pub(crate) fn posix_dirname(path: &str) -> Option<&str> {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    let (parent, _) = trimmed.rsplit_once('/')?;
    if parent.is_empty() {
        Some("/")
    } else {
        Some(parent)
    }
}

fn paths_overlap(a: &str, b: &str) -> bool {
    let na = a.trim_end_matches('/');
    let nb = b.trim_end_matches('/');
    if na.is_empty() || nb.is_empty() {
        return true;
    }
    na == nb || na.starts_with(&format!("{nb}/")) || nb.starts_with(&format!("{na}/"))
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
        for (label, zr) in [
            ("zone_r_slc_dir", Some(self.zone_r_slc_dir.as_str())),
            ("zone_r_dem_path", Some(self.zone_r_dem_path.as_str())),
            ("zone_r_aux_dir", self.zone_r_aux_dir.as_deref()),
            ("zone_r_orbit_dir", self.zone_r_orbit_dir.as_deref()),
        ] {
            if let Some(zr) = zr {
                if paths_overlap(&self.zone_w_run_dir, zr) {
                    return Err(sec(&format!("zone_w_run_dir overlaps {label}")));
                }
            }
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
        let [s, n, w, e] = self.aoi_bbox_snwe.map(canonicalize_f64);
        format!("{s:.6} {n:.6} {w:.6} {e:.6}")
    }

    pub fn formatted_bbox_wsen(&self) -> String {
        let [s, n, w, e] = self.aoi_bbox_snwe.map(canonicalize_f64);
        format!("{w:.6} {s:.6} {e:.6} {n:.6}")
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
        if self.engine_id() != s.engine {
            return Err(AdapterError::InvalidSpec("adapter engine mismatch".into()));
        }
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

pub fn compute_engine_plan_digest(
    s: &Spec,
    entry_sbatch_path: &str,
    files: &[GeneratedScriptFile],
) -> Res<String> {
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
    let norm_params = if s.engine_params.is_null() {
        serde_json::json!({})
    } else {
        canonicalize_json(&s.engine_params)
    };
    let val = serde_json::json!({
        "schema": "eostage.insar_engine_plan.v2",
        "target_profile_id": &s.target_profile_id,
        "project_id": &s.project_id,
        "run_id": &s.run_id,
        "engine": s.engine,
        "sensor": &s.sensor,
        "bbox_snwe": s.formatted_bbox_snwe(),
        "zone_r_slc_dir": &s.zone_r_slc_dir,
        "zone_r_dem_path": &s.zone_r_dem_path,
        "zone_r_aux_dir": &s.zone_r_aux_dir,
        "zone_r_orbit_dir": &s.zone_r_orbit_dir,
        "zone_w_run_dir": &s.zone_w_run_dir,
        "slurm_partition": &s.slurm_partition,
        "slurm_account": &s.slurm_account,
        "cpus_per_task": s.cpus_per_task,
        "mem_gb": s.mem_gb,
        "gpus": s.gpus,
        "walltime_hours": s.walltime_hours,
        "engine_params": norm_params,
        "run_remote_mintpy": s.run_remote_mintpy,
        "max_pullback_bytes": s.max_pullback_bytes,
        "entry_sbatch_path": entry_sbatch_path,
        "files": rows,
    });
    Ok(sha256_hex(
        &serde_json::to_vec(&val).map_err(|e| AdapterError::Serde(e.to_string()))?,
    ))
}

pub fn verify_engine_plan_digest(s: &Spec, p: &Plan) -> Res<()> {
    s.validate_common()?;
    if p.engine != s.engine {
        return Err(AdapterError::InvalidSpec("engine mismatch".into()));
    }
    if p.files_to_upload.is_empty() {
        return Err(AdapterError::SecurityRejected(
            "plan files_to_upload must not be empty".into(),
        ));
    }
    vpath(&p.entry_sbatch_path, "entry_sbatch_path")
        .map_err(|e| AdapterError::SecurityRejected(e.to_string()))?;
    let scripts_prefix = format!("{}/scripts/", s.zone_w_run_dir.trim_end_matches('/'));
    let mut seen_paths = BTreeSet::new();
    let mut entry_matched_exec = false;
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
        vpath(&f.remote_abs_path, "remote_abs_path")
            .map_err(|e| AdapterError::SecurityRejected(e.to_string()))?;
        let Some(rel) = f.remote_abs_path.strip_prefix(&scripts_prefix) else {
            return Err(AdapterError::SecurityRejected(format!(
                "upload path '{}' escapes '{}'",
                f.remote_abs_path, scripts_prefix
            )));
        };
        if rel.is_empty() {
            return Err(AdapterError::SecurityRejected(
                "upload path must name a file under scripts/".into(),
            ));
        }
        if !seen_paths.insert(f.remote_abs_path.as_str()) {
            return Err(AdapterError::SecurityRejected(format!(
                "duplicate upload path '{}'",
                f.remote_abs_path
            )));
        }
        chk(&f.sha256, sha256_hex(f.content.as_bytes()))?;
        if f.remote_abs_path == p.entry_sbatch_path {
            if (f.posix_mode & 0o100) == 0 {
                return Err(AdapterError::SecurityRejected(
                    "entry_sbatch_path must be owner-executable".into(),
                ));
            }
            entry_matched_exec = true;
        }
    }
    if !entry_matched_exec {
        return Err(AdapterError::SecurityRejected(
            "entry_sbatch_path must match an executable file in files_to_upload".into(),
        ));
    }
    chk(
        &p.plan_digest_sha256,
        compute_engine_plan_digest(s, &p.entry_sbatch_path, &p.files_to_upload)?,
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

pub(crate) fn probe_python_pkg(tx: &dyn Tx, pkg: &str, c: &Flag) -> Res<Option<String>> {
    probe_line(
        tx,
        &["python3", "-c", PYTHON_PKG_VERSION_PROBE_SCRIPT, pkg],
        c,
    )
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
    let mut all_r_readable = true;
    let mut any_r_writable = false;
    for (label, path_opt) in [
        ("Zone-R SLC dir", Some(s.zone_r_slc_dir.as_str())),
        ("Zone-R DEM", Some(s.zone_r_dem_path.as_str())),
        ("Zone-R aux dir", s.zone_r_aux_dir.as_deref()),
        ("Zone-R orbit dir", s.zone_r_orbit_dir.as_deref()),
    ] {
        let Some(p) = path_opt else { continue };
        let r = run_probe(tx, &["test", "-r", p], c)?.exit_code == 0;
        let w = run_probe(tx, &["test", "-w", p], c)?.exit_code == 0;
        if !r {
            all_r_readable = false;
            blockers.push(format!("{label} '{p}' not readable"));
        } else if w {
            any_r_writable = true;
            warnings.push(format!("{label} '{p}' is writable; scripts enforce RO"));
        }
    }

    let mut ancestor: Option<&str> = None;
    let mut cur: Option<&str> = Some(s.zone_w_run_dir.as_str());
    for _ in 0..32 {
        let Some(cand) = cur else { break };
        if run_probe(tx, &["test", "-d", cand], c)?.exit_code == 0 {
            ancestor = Some(cand);
            break;
        }
        cur = posix_dirname(cand);
    }
    let zone_w_free_gb = if let Some(anc) = ancestor {
        if run_probe(tx, &["test", "-w", anc], c)?.exit_code != 0 {
            blockers.push(format!("Zone-W ancestor '{anc}' is not writable"));
        }
        let df = run_probe(tx, &["df", "-Pk", "--", anc], c)?;
        let kb = df
            .stdout
            .lines()
            .skip(1)
            .find_map(|l| l.split_whitespace().nth(3)?.parse::<f64>().ok());
        let gb = kb.map_or(0.0, |v| v / (1024.0 * 1024.0));
        if df.exit_code != 0 || kb.is_none() || gb < MIN_ZONE_W_FREE_GB {
            blockers.push(format!(
                "Zone-W free space below {MIN_ZONE_W_FREE_GB:.0} GiB minimum ({gb:.1} GiB on '{anc}')"
            ));
        }
        gb
    } else {
        blockers.push(format!(
            "No existing ancestor directory found for Zone-W '{}'",
            s.zone_w_run_dir
        ));
        0.0
    };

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
        zone_r_readonly_verified: all_r_readable && !any_r_writable,
        zone_w_free_gb,
        license_status: LicenseProbeStatus::NotRequired,
        warnings,
        blockers,
    })
}

pub(crate) fn build_safe_path_export(
    detected_binaries: &BTreeMap<String, String>,
    conda_env_dir: Option<&str>,
) -> Res<String> {
    let mut dirs: Vec<String> = Vec::new();
    let mut push_unique = |d: String| {
        if !dirs.contains(&d) {
            dirs.push(d);
        }
    };
    if let Some(env_dir) = conda_env_dir {
        vpath(env_dir, "conda_env_dir")
            .map_err(|e| AdapterError::SecurityRejected(e.to_string()))?;
        push_unique(format!("{}/bin", env_dir.trim_end_matches('/')));
    }
    for val in detected_binaries.values() {
        if val.starts_with('/') && vpath(val, "detected_binary").is_ok() {
            if let Some(dir) = posix_dirname(val) {
                push_unique(dir.to_owned());
            }
        }
    }
    for sys in ["/usr/local/bin", "/usr/bin", "/bin"] {
        push_unique(sys.to_owned());
    }
    Ok(format!("export PATH={}", sq(&dirs.join(":"))))
}

pub(crate) fn render_sbatch_preamble(
    s: &Spec,
    pre: &Pre,
    conda_env_dir: Option<&str>,
    job_name: &str,
    log_prefix: &str,
) -> Res<String> {
    let path_export = build_safe_path_export(&pre.detected_binaries, conda_env_dir)?;
    let acc = s
        .slurm_account
        .as_deref()
        .map_or(String::new(), |a| format!("#SBATCH --account={a}\n"));
    let gpu = if s.gpus > 0 {
        format!("#SBATCH --gres=gpu:{}\n", s.gpus)
    } else {
        String::new()
    };
    let mut ro_checks = String::new();
    for (label, path_opt) in [
        ("Zone-R SLC dir", Some(s.zone_r_slc_dir.as_str())),
        ("Zone-R DEM path", Some(s.zone_r_dem_path.as_str())),
        ("Zone-R aux dir", s.zone_r_aux_dir.as_deref()),
        ("Zone-R orbit dir", s.zone_r_orbit_dir.as_deref()),
    ] {
        if let Some(p) = path_opt {
            ro_checks.push_str(&format!(
                "test -r {} || {{ echo '{} not readable' >&2; exit 2; }}\n",
                sq(p),
                label
            ));
        }
    }
    let (run_q, logs_q) = (sq(&s.run_id), sq(&format!("{}/logs", s.zone_w_run_dir)));
    Ok(format!(
        "#!/usr/bin/env bash\n#SBATCH --job-name={job_name}\n#SBATCH --partition={p}\n{acc}\
         #SBATCH --cpus-per-task={c}\n#SBATCH --mem={m}G\n{gpu}#SBATCH --time={w:02}:00:00\n\
         #SBATCH --export=NONE\n#SBATCH --output={zw}/logs/{log_prefix}_%j.out\n\
         #SBATCH --error={zw}/logs/{log_prefix}_%j.err\n\nset -euo pipefail\n\
         {path_export}\n\
         export PROJ_NETWORK=OFF\nexport NO_PROXY='*'\nexport CPL_VSIL_CURL_ALLOWED_EXTENSIONS=NONE\n\
         EOSTAGE_RUN_ID={run_q}\nEOSTAGE_LOGS_DIR={logs_q}\n\
         eostage_write_exit_sentinel() {{\n  local rc=$?; local jid=\"${{SLURM_JOB_ID:-unknown}}\"\n\
           [[ \"$jid\" =~ ^[0-9]+(_[0-9]+)?$ ]] || jid='unknown'\n\
           printf '{{\"job_id\":\"%s\",\"slurm_job_id\":\"%s\",\"exit_code\":%d}}\\n' \"$EOSTAGE_RUN_ID\" \"$jid\" \"$rc\" > \"${{EOSTAGE_LOGS_DIR}}/${{jid}}.exit_status.json\"\n\
         }}\ntrap eostage_write_exit_sentinel EXIT\n{ro_checks}",
        p = s.slurm_partition,
        c = s.cpus_per_task,
        m = s.mem_gb,
        w = s.walltime_hours,
        zw = s.zone_w_run_dir,
    ))
}

pub(crate) fn render_post_qc_script(
    s: &Spec,
    engine_tag: &str,
    work_dir: &str,
    export_dolphin_hyp3: bool,
    mintpy_dir: Option<&str>,
) -> String {
    let run_id_json = serde_json::to_string(&s.run_id).unwrap_or_else(|_| "\"\"".into());
    let engine_json = serde_json::to_string(engine_tag).unwrap_or_else(|_| "\"\"".into());
    let sensor_json = serde_json::to_string(&s.sensor).unwrap_or_else(|_| "\"\"".into());
    let zw_json = serde_json::to_string(&s.zone_w_run_dir).unwrap_or_else(|_| "\"\"".into());
    let work_json = serde_json::to_string(work_dir).unwrap_or_else(|_| "\"\"".into());
    let mintpy_json = match mintpy_dir {
        Some(d) => serde_json::to_string(d).unwrap_or_else(|_| "None".into()),
        None => "None".into(),
    };
    let export_flag = if export_dolphin_hyp3 { "True" } else { "False" };
    format!(
        r#"#!/usr/bin/env python3
"""EOStage deterministic post-run QC packager."""
import hashlib
import json
import os
import shutil
from pathlib import Path

RUN_ID = {run_id_json}
ENGINE = {engine_json}
SENSOR = {sensor_json}
ZONE_W = Path({zw_json})
WORK_DIR = Path({work_json})
QC_DIR = ZONE_W / "qc"
MINTPY_DIR = Path({mintpy_json}) if {mintpy_json} is not None else None
EXPORT_DOLPHIN_HYP3 = {export_flag}
MAX_PULLBACK_BYTES = {max_bytes}
ALLOWED_EXTS = {{".json", ".txt", ".csv", ".log", ".png"}}


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def export_dolphin_pairs() -> int:
    export_dir = WORK_DIR / "mintpy_export"
    export_dir.mkdir(parents=True, exist_ok=True)
    unw_files = sorted(WORK_DIR.glob("unwrapped/*.unw.tif"))
    cor_candidates = sorted(WORK_DIR.glob("interferograms/**/*.cor.tif"))
    cor_by_stem = {{p.name.replace(".cor.tif", ""): p for p in cor_candidates}}
    paired = 0
    for unw in unw_files:
        stem = unw.name.replace(".unw.tif", "")
        dst_unw = export_dir / unw.name
        if not dst_unw.exists():
            os.symlink(unw, dst_unw)
        cor_src = cor_by_stem.get(stem)
        if cor_src is not None:
            dst_cor = export_dir / f"{{stem}}.cor.tif"
            if not dst_cor.exists():
                os.symlink(cor_src, dst_cor)
            paired += 1
    return paired


def main() -> None:
    QC_DIR.mkdir(parents=True, exist_ok=True)
    unw_count = len(list(WORK_DIR.rglob("*.unw"))) + len(list(WORK_DIR.rglob("*.unw.tif")))
    cor_count = len(list(WORK_DIR.rglob("*.cor"))) + len(list(WORK_DIR.rglob("*.cor.tif")))
    paired_hyp3 = export_dolphin_pairs() if EXPORT_DOLPHIN_HYP3 else 0
    mintpy_velocity = False
    if MINTPY_DIR is not None and MINTPY_DIR.is_dir():
        for name in ("velocity.h5", "geo/geo_velocity.tif", "velocity.png"):
            src = MINTPY_DIR / name
            if src.is_file():
                if name.endswith(".tif") or name.endswith(".h5"):
                    mintpy_velocity = True
                if src.suffix.lower() in ALLOWED_EXTS and src.stat().st_size <= MAX_PULLBACK_BYTES:
                    shutil.copy2(src, QC_DIR / src.name)
    metrics = {{
        "schema_version": 1,
        "run_id": RUN_ID,
        "engine": ENGINE,
        "sensor": SENSOR,
        "unw_count": unw_count,
        "cor_count": cor_count,
        "paired_hyp3_count": paired_hyp3,
        "mintpy_velocity_present": mintpy_velocity,
        "status": "ok",
    }}
    metrics_path = QC_DIR / "qc_metrics.json"
    metrics_path.write_text(json.dumps(metrics, indent=2, sort_keys=True) + "\n", encoding="utf-8")

    entries = []
    total_bytes = 0
    for path in sorted(QC_DIR.rglob("*")):
        if not path.is_file() or path.is_symlink():
            continue
        rel = path.relative_to(QC_DIR).as_posix()
        if rel == "{manifest_name}":
            continue
        if path.suffix.lower() not in ALLOWED_EXTS:
            continue
        size = path.stat().st_size
        if total_bytes + size > MAX_PULLBACK_BYTES:
            continue
        total_bytes += size
        entries.append({{
            "rel_path": rel,
            "byte_size": size,
            "sha256": sha256_file(path),
            "is_quicklook_png": path.suffix.lower() == ".png",
            "allow_derived_h5": False,
        }})
    manifest = {{"schema_version": 1, "run_id": RUN_ID, "files": entries}}
    tmp = QC_DIR / ".{manifest_name}.tmp"
    tmp.write_text(json.dumps(manifest, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    tmp.replace(QC_DIR / "{manifest_name}")


if __name__ == "__main__":
    main()
"#,
        max_bytes = s.max_pullback_bytes,
        manifest_name = PULLBACK_MANIFEST_REL_PATH,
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
    let plan_digest_sha256 = compute_engine_plan_digest(s, &entry, &files)?;
    let plan = Plan {
        engine: s.engine,
        plan_digest_sha256,
        entry_sbatch_path: entry,
        files_to_upload: files,
        slurm_submit_argv,
        stage_chain_count,
        estimated_disk_gb,
        empirical_guardrails_applied,
        warnings,
    };
    verify_engine_plan_digest(s, &plan)?;
    Ok(plan)
}

fn ensure_dir_no_symlinks(root: &Path, segments: &[&str]) -> Res<PathBuf> {
    let io = |e: std::io::Error| AdapterError::Io(e.to_string());
    let sec = |m: String| AdapterError::SecurityRejected(m);
    match fs::symlink_metadata(root) {
        Ok(m) => {
            if m.file_type().is_symlink() || !m.is_dir() {
                return Err(sec(format!(
                    "local root '{}' must be a real directory",
                    root.display()
                )));
            }
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {
            fs::create_dir_all(root).map_err(io)?;
        }
        Err(e) => return Err(io(e)),
    }
    let mut cur = root.to_path_buf();
    for seg in segments {
        if seg.is_empty() || *seg == "." || *seg == ".." || seg.contains(['/', '\\', '\0']) {
            return Err(sec(format!("unsafe local path segment '{seg}'")));
        }
        cur = cur.join(seg);
        match fs::symlink_metadata(&cur) {
            Ok(m) => {
                if m.file_type().is_symlink() || !m.is_dir() {
                    return Err(sec(format!(
                        "symlink or non-directory ancestor rejected: '{}'",
                        cur.display()
                    )));
                }
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {
                fs::create_dir(&cur).map_err(io)?;
                let m = fs::symlink_metadata(&cur).map_err(io)?;
                if m.file_type().is_symlink() || !m.is_dir() {
                    return Err(sec(format!("ancestor became symlink: '{}'", cur.display())));
                }
            }
            Err(e) => return Err(io(e)),
        }
    }
    Ok(cur)
}

pub(crate) fn finalize_mintpy_bridge(
    expected_engine: InsarRemoteEngineKind,
    h: &Hdl,
    s: &Spec,
    tx: &dyn Tx,
    local_dir: &Path,
    c: &Flag,
    cfg: (&str, String, Vec<String>),
) -> Res<Bridge> {
    s.validate_common()?;
    if h.engine != expected_engine
        || h.engine != s.engine
        || !is_id(&h.project_id)
        || !is_id(&h.run_id)
        || vpath(&h.zone_w_run_dir, "handle.zone_w_run_dir").is_err()
        || h.project_id != s.project_id
        || h.run_id != s.run_id
        || h.zone_w_run_dir != s.zone_w_run_dir
    {
        return Err(AdapterError::SecurityRejected(
            "SubmittedJobHandle failed validation or does not match spec/adapter".into(),
        ));
    }
    let (proc_name, recommended_mintpy_cfg, qc_warnings) = cfg;
    let io = |e: std::io::Error| AdapterError::Io(e.to_string());
    let se = |e: serde_json::Error| AdapterError::Serde(e.to_string());
    let local_qc_dir = ensure_dir_no_symlinks(local_dir, &["03_Ifg_Stacks", &h.run_id, "qc"])?;
    let local_manifest_path = local_qc_dir.join(PULLBACK_MANIFEST_REL_PATH);
    if let Ok(m) = fs::symlink_metadata(&local_manifest_path) {
        if m.file_type().is_symlink() {
            return Err(AdapterError::SecurityRejected(
                "local manifest destination must not be a symlink".into(),
            ));
        }
    }
    let m_url = format!("{}/qc/{PULLBACK_MANIFEST_REL_PATH}", h.zone_w_run_dir);
    let cap = s.max_pullback_bytes.clamp(1, MAX_PULLBACK_MANIFEST_BYTES);
    tx.pull_artifact(&m_url, &local_manifest_path, cap, c)?;
    let manifest: PullbackManifest =
        match serde_json::from_str(&fs::read_to_string(&local_manifest_path).map_err(io)?) {
            Ok(m) => m,
            Err(e) => {
                let _ = fs::remove_file(&local_manifest_path);
                return Err(se(e));
            }
        };
    if manifest.run_id != s.run_id {
        let _ = fs::remove_file(&local_manifest_path);
        return Err(AdapterError::SecurityRejected(format!(
            "pullback manifest run_id '{}' does not match spec run_id '{}'",
            manifest.run_id, s.run_id
        )));
    }
    let val = PullbackValidator::new(PullbackPolicy {
        max_total_bytes: s.max_pullback_bytes,
        ..Default::default()
    });
    let total_pulled_bytes = match val.validate_manifest(&manifest) {
        Ok(b) => b,
        Err(e) => {
            let _ = fs::remove_file(&local_manifest_path);
            return Err(e.into());
        }
    };
    let (mut pulled_files, mut pulled_quicklooks, mut qc_metrics) =
        (Vec::new(), Vec::new(), serde_json::json!({}));
    for e in &manifest.files {
        let segs: Vec<&str> = e.rel_path.split('/').collect();
        let parent_dir = ensure_dir_no_symlinks(&local_qc_dir, &segs[..segs.len() - 1])?;
        let dest = parent_dir.join(segs[segs.len() - 1]);
        if let Ok(m) = fs::symlink_metadata(&dest) {
            if m.file_type().is_symlink() {
                return Err(AdapterError::SecurityRejected(format!(
                    "symlink rejected at '{}'",
                    dest.display()
                )));
            }
        }
        let r = format!("{}/qc/{}", h.zone_w_run_dir, e.rel_path);
        tx.pull_artifact(&r, &dest, e.byte_size.max(1), c)?;
        let verified = match val.verify_pulled_file_under_root(&local_qc_dir, e) {
            Ok(v) => v,
            Err(err) => {
                let _ = fs::remove_file(&dest);
                return Err(err.into());
            }
        };
        if verified.png_dimensions.is_some() {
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

    pub(crate) fn push_fail(m: &MockSshTransport) {
        m.push_exec_result(Ok(RemoteCommandOutput {
            exit_code: 1,
            stdout: String::new(),
            stderr: String::new(),
            duration_ms: 1,
            transport_used: ComputeTargetKind::SlurmHpc,
        }));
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
    use super::test_support::{assert_sec, push_fail, push_outs, setup_mock_ctrl, spec_with};
    use super::*;
    use InsarRemoteEngineKind::Isce2TopsStack as Tops;

    #[test]
    fn p0_1_digest_binds_entry_path_upload_bounds_and_bidirectional_zone_isolation() {
        let spec = spec_with(Tops, "S1", "{}");
        let p1 = "/gpfs/scratch/proj_insar/run_01/scripts/a.sbatch";
        let f1 = GeneratedScriptFile::new(p1.into(), "#!/usr/bin/env bash\necho a\n".into(), 0o750);
        let p2 = "/gpfs/scratch/proj_insar/run_01/scripts/b.cfg";
        let f2 = GeneratedScriptFile::new(p2.into(), "k=v\n".into(), 0o640);
        let d_ab = compute_engine_plan_digest(&spec, p1, &[f1.clone(), f2.clone()]).unwrap();
        let d_ba = compute_engine_plan_digest(&spec, p1, &[f2.clone(), f1.clone()]).unwrap();
        assert_eq!((d_ab.as_str(), d_ab.len()), (d_ba.as_str(), 64));

        // Tampering entry_sbatch_path must fail verification (both digest and allowlist).
        let mut plan = finalize_plan(
            &spec,
            p1.into(),
            vec![f1.clone(), f2.clone()],
            (1, 100.0, vec![], vec![]),
        )
        .unwrap();
        assert!(verify_engine_plan_digest(&spec, &plan).is_ok());
        let mut tampered_entry = plan.clone();
        tampered_entry.entry_sbatch_path = "/tmp/attacker.sbatch".into();
        assert_sec(verify_engine_plan_digest(&spec, &tampered_entry));

        // Non-executable entry_sbatch_path rejected.
        let mut non_exec_entry = plan.clone();
        non_exec_entry.entry_sbatch_path = p2.into();
        non_exec_entry.plan_digest_sha256 =
            compute_engine_plan_digest(&spec, p2, &non_exec_entry.files_to_upload).unwrap();
        assert_sec(verify_engine_plan_digest(&spec, &non_exec_entry));

        // Upload path escaping <zone_w>/scripts/ rejected even with recomputed digest.
        let evil =
            GeneratedScriptFile::new("/var/tmp/escaped.sbatch".into(), "pwn\n".into(), 0o750);
        let evil_plan = Plan {
            engine: Tops,
            plan_digest_sha256: compute_engine_plan_digest(
                &spec,
                &evil.remote_abs_path,
                std::slice::from_ref(&evil),
            )
            .unwrap(),
            entry_sbatch_path: evil.remote_abs_path.clone(),
            files_to_upload: vec![evil],
            slurm_submit_argv: vec![],
            stage_chain_count: 1,
            estimated_disk_gb: 1.0,
            empirical_guardrails_applied: vec![],
            warnings: vec![],
        };
        assert_sec(verify_engine_plan_digest(&spec, &evil_plan));

        // One-byte tamper rejected.
        let mm = |r: Res<()>| matches!(r, Err(AdapterError::PlanDigestMismatch { .. }));
        plan.files_to_upload[0].content.push(' ');
        assert!(mm(verify_engine_plan_digest(&spec, &plan)));
        plan.files_to_upload[0].sha256 = sha256_hex(plan.files_to_upload[0].content.as_bytes());
        assert!(mm(verify_engine_plan_digest(&spec, &plan)));

        // Bidirectional Zone-R / Zone-W overlap rejected for all 4 Zone-R paths.
        let mut rev_slc = spec_with(Tops, "S1", "{}");
        rev_slc.zone_r_slc_dir = "/gpfs/sar/work".into();
        rev_slc.zone_w_run_dir = "/gpfs/sar".into();
        assert_sec(rev_slc.validate_common());

        let mut rev_dem = spec_with(Tops, "S1", "{}");
        rev_dem.zone_w_run_dir = "/gpfs/dem".into();
        assert_sec(rev_dem.validate_common());

        let mut rev_aux = spec_with(Tops, "S1", "{}");
        rev_aux.zone_w_run_dir = "/gpfs/aux/cal/sub".into();
        assert_sec(rev_aux.validate_common());

        let mut rev_orb = spec_with(Tops, "S1", "{}");
        rev_orb.zone_w_run_dir = "/gpfs/aux".into();
        assert_sec(rev_orb.validate_common());
    }

    #[test]
    fn p2_2_digest_canonicalizes_negative_zero_and_null_vs_empty_params() {
        let p1 = "/gpfs/scratch/proj_insar/run_01/scripts/a.sbatch";
        let f1 = GeneratedScriptFile::new(p1.into(), "#!/usr/bin/env bash\n".into(), 0o750);
        let mut s1 = spec_with(Tops, "S1", "null");
        s1.aoi_bbox_snwe = [-0.0, 1.0, -0.0, 1.0];
        let mut s2 = spec_with(Tops, "S1", "{}");
        s2.aoi_bbox_snwe = [0.0, 1.0, 0.0, 1.0];
        assert_eq!(
            compute_engine_plan_digest(&s1, p1, std::slice::from_ref(&f1)).unwrap(),
            compute_engine_plan_digest(&s2, p1, &[f1]).unwrap()
        );
        assert_eq!(
            s1.formatted_bbox_snwe(),
            "0.000000 1.000000 0.000000 1.000000"
        );
        assert_eq!(
            posix_dirname("/gpfs/scratch/proj/run"),
            Some("/gpfs/scratch/proj")
        );
        assert_eq!(posix_dirname("/gpfs"), Some("/"));
        assert_eq!(posix_dirname("/"), None);
    }

    #[test]
    fn p0_2_and_p1_3_bridge_rejects_bad_handle_ancestor_symlink_tamper_and_supports_zero_byte() {
        let (dir, mock, _ctrl) = setup_mock_ctrl("bridge_sec");
        let c = Arc::new(AtomicBool::new(false));
        let spec = spec_with(Tops, "S1", "{}");
        let base_h = Hdl {
            engine: Tops,
            project_id: spec.project_id.clone(),
            run_id: spec.run_id.clone(),
            plan_digest_sha256: "a".repeat(64),
            client_submission_token: "tok".into(),
            slurm_job_id: "123".into(),
            slurm_job_name: "eo_run_01".into(),
            dependent_job_ids: vec![],
            zone_w_run_dir: spec.zone_w_run_dir.clone(),
            reused_existing_job: false,
        };

        // Bad handle run_id traversal rejected before any FS touch.
        let mut bad_h = base_h.clone();
        bad_h.run_id = "../../../../tmp/pwn".into();
        assert_sec(finalize_mintpy_bridge(
            Tops,
            &bad_h,
            &spec,
            mock.as_ref(),
            &dir,
            &c,
            ("isce", String::new(), vec![]),
        ));

        // 0-byte artifact succeeds cleanly with exact empty sha256.
        let empty = b"";
        let m_bytes = br#"{"ok":true}"#;
        let man = serde_json::json!({
            "schema_version": 1,
            "run_id": "run_01",
            "files": [
                {"rel_path": "qc_metrics.json", "byte_size": m_bytes.len(), "sha256": sha256_hex(m_bytes), "is_quicklook_png": false, "allow_derived_h5": false},
                {"rel_path": "warnings.log", "byte_size": 0, "sha256": sha256_hex(empty), "is_quicklook_png": false, "allow_derived_h5": false}
            ]
        });
        mock.seed_remote_file(
            format!("{}/qc/{PULLBACK_MANIFEST_REL_PATH}", spec.zone_w_run_dir),
            serde_json::to_vec(&man).unwrap(),
        );
        mock.seed_remote_file(
            format!("{}/qc/qc_metrics.json", spec.zone_w_run_dir),
            m_bytes.to_vec(),
        );
        mock.seed_remote_file(format!("{}/qc/warnings.log", spec.zone_w_run_dir), vec![]);
        let br = finalize_mintpy_bridge(
            Tops,
            &base_h,
            &spec,
            mock.as_ref(),
            &dir,
            &c,
            ("isce", "cfg".into(), vec![]),
        )
        .unwrap();
        assert_eq!(br.pulled_files.len(), 2);

        // Verification failure deletes dirty file from disk.
        let bad_man = serde_json::json!({
            "schema_version": 1,
            "run_id": "run_01",
            "files": [{"rel_path": "corrupt.log", "byte_size": 3, "sha256": "0".repeat(64), "is_quicklook_png": false, "allow_derived_h5": false}]
        });
        mock.seed_remote_file(
            format!("{}/qc/{PULLBACK_MANIFEST_REL_PATH}", spec.zone_w_run_dir),
            serde_json::to_vec(&bad_man).unwrap(),
        );
        mock.seed_remote_file(
            format!("{}/qc/corrupt.log", spec.zone_w_run_dir),
            b"abc".to_vec(),
        );
        assert!(finalize_mintpy_bridge(
            Tops,
            &base_h,
            &spec,
            mock.as_ref(),
            &dir,
            &c,
            ("isce", "cfg".into(), vec![]),
        )
        .is_err());
        assert!(!dir.join("03_Ifg_Stacks/run_01/qc/corrupt.log").exists());

        #[cfg(unix)]
        {
            let outside = dir.join("outside_victim");
            fs::create_dir_all(&outside).unwrap();
            let sub_link = dir.join("03_Ifg_Stacks/run_01/qc/sub");
            std::os::unix::fs::symlink(&outside, &sub_link).unwrap();
            let sym_man = serde_json::json!({
                "schema_version": 1,
                "run_id": "run_01",
                "files": [{"rel_path": "sub/escape.log", "byte_size": 3, "sha256": sha256_hex(b"pwn"), "is_quicklook_png": false, "allow_derived_h5": false}]
            });
            mock.seed_remote_file(
                format!("{}/qc/{PULLBACK_MANIFEST_REL_PATH}", spec.zone_w_run_dir),
                serde_json::to_vec(&sym_man).unwrap(),
            );
            mock.seed_remote_file(
                format!("{}/qc/sub/escape.log", spec.zone_w_run_dir),
                b"pwn".to_vec(),
            );
            assert_sec(finalize_mintpy_bridge(
                Tops,
                &base_h,
                &spec,
                mock.as_ref(),
                &dir,
                &c,
                ("isce", "cfg".into(), vec![]),
            ));
            assert!(!outside.join("escape.log").exists());
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn p1_2_preflight_walks_ancestors_blocks_unwritable_or_low_space_and_checks_aux_orbit() {
        let (_dir, mock, _ctrl) = setup_mock_ctrl("preflight_anc");
        let c = Arc::new(AtomicBool::new(false));
        let spec = spec_with(Tops, "S1", "{}");
        // 4 Zone-R paths (slc, dem, aux, orbit): readable (0), not writable (1)
        for _ in 0..4 {
            push_outs(&mock, &[""]);
            push_fail(&mock);
        }
        // Ancestor walk: /gpfs/scratch/proj_insar/run_01 missing, /gpfs/scratch/proj_insar missing, /gpfs/scratch exists!
        push_fail(&mock);
        push_fail(&mock);
        push_outs(&mock, &[""]);
        // test -w /gpfs/scratch fails (unwritable) + df returns 2 GiB (< 10 GiB)
        push_fail(&mock);
        let low_df = "FS 1024-blocks Used Available Cap Mounted\n/dev/gpfs 10000000 8000000 2097152 80% /gpfs\n";
        push_outs(&mock, &[low_df]);

        let pre = finalize_preflight(
            &spec,
            mock.as_ref(),
            &c,
            false,
            (Some("2.6.3".into()), BTreeMap::new(), vec![], vec![]),
        )
        .unwrap();
        assert!(!pre.passed);
        assert!(pre.blockers.iter().any(|b| b.contains("not writable")));
        assert!(pre.blockers.iter().any(|b| b.contains("below 10 GiB")));
    }

    #[test]
    fn spec_validation_blocks_injection_bad_bbox_and_unknown_fields() {
        let s = || spec_with(Tops, "S1", "{}");
        let (mut a, mut b, mut c) = (s(), s(), s());
        a.zone_r_slc_dir = "/gpfs/sar;rm -rf /".into();
        b.slurm_partition = "geo\n#SBATCH --nodelist=root".into();
        c.aoi_bbox_snwe = [40.0, 38.0, 36.0, 38.2];
        assert_sec(a.validate_common());
        assert_sec(b.validate_common());
        assert!(matches!(
            c.validate_common(),
            Err(AdapterError::InvalidSpec(_))
        ));
        let raw = r#"{"target_profile_id":"p","project_id":"p","run_id":"r","engine":"opera_dolphin","sensor":"NISAR","aoi_bbox_snwe":[0,1,0,1],"zone_r_slc_dir":"/a","zone_r_dem_path":"/b","zone_w_run_dir":"/c","slurm_partition":"cpu","cpus_per_task":4,"mem_gb":16,"walltime_hours":4,"unknown":1}"#;
        assert!(serde_json::from_str::<Spec>(raw).is_err());
    }
}
