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

pub(crate) fn paths_overlap(a: &str, b: &str) -> bool {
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
        if rel.is_empty() || rel.contains('/') {
            return Err(AdapterError::SecurityRejected(
                "upload path must name a direct file under scripts/ (no nested subdirs)".into(),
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

pub(crate) fn run_probe(tx: &dyn Tx, argv: &[&str], c: &Flag) -> Res<RemoteCommandOutput> {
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

pub(crate) fn build_isce_stack_env_exports(
    detected_binaries: &BTreeMap<String, String>,
    conda_env_dir: Option<&str>,
) -> Res<String> {
    let mut isce_stack: Option<String> = None;
    let mut py_paths: Vec<String> = Vec::new();
    let mut push_py = |p: String| {
        if !py_paths.contains(&p) {
            py_paths.push(p);
        }
    };
    for key in ["stackSentinel.py", "create_cmds.py", "stackStripMap.py"] {
        if let Some(bin_path) = detected_binaries.get(key) {
            if bin_path.starts_with('/') && vpath(bin_path, "detected_binary").is_ok() {
                if let Some(bin_dir) = posix_dirname(bin_path) {
                    let is_stack_subdir = ["/topsStack", "/alosStack", "/stripmapStack"]
                        .iter()
                        .any(|sfx| bin_dir.ends_with(sfx));
                    if is_stack_subdir {
                        if let Some(parent) = posix_dirname(bin_dir) {
                            if isce_stack.is_none() {
                                isce_stack = Some(parent.to_owned());
                            }
                            push_py(parent.to_owned());
                        }
                    }
                    push_py(bin_dir.to_owned());
                }
            }
        }
    }
    if let Some(env_dir) = conda_env_dir {
        vpath(env_dir, "conda_env_dir")
            .map_err(|e| AdapterError::SecurityRejected(e.to_string()))?;
        let share_isce2 = format!("{}/share/isce2", env_dir.trim_end_matches('/'));
        if isce_stack.is_none() {
            isce_stack = Some(share_isce2.clone());
        }
        push_py(share_isce2);
    }
    let mut out = String::new();
    if let Some(stack_root) = isce_stack {
        out.push_str(&format!("export ISCE_STACK={}\n", sq(&stack_root)));
    }
    if !py_paths.is_empty() {
        out.push_str(&format!(
            "export PYTHONPATH={}\"${{PYTHONPATH:+:$PYTHONPATH}}\"\n",
            sq(&py_paths.join(":"))
        ));
    }
    Ok(out)
}

pub(crate) fn render_sbatch_preamble(
    s: &Spec,
    pre: &Pre,
    conda_env_dir: Option<&str>,
    extra_env: &str,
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
         {path_export}\n{extra_env}\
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
    dolphin_export: Option<(&str, u32, u32)>,
    mintpy_dir: Option<&str>,
) -> String {
    render_post_qc_script_with_nisar_qc(s, engine_tag, work_dir, dolphin_export, mintpy_dir, None)
}

pub(crate) fn render_post_qc_script_with_nisar_qc(
    s: &Spec,
    engine_tag: &str,
    work_dir: &str,
    dolphin_export: Option<(&str, u32, u32)>,
    mintpy_dir: Option<&str>,
    nisar_gunw_freq: Option<&str>,
) -> String {
    let run_id_json = serde_json::to_string(&s.run_id).unwrap_or_else(|_| "\"\"".into());
    let engine_json = serde_json::to_string(engine_tag).unwrap_or_else(|_| "\"\"".into());
    let sensor_json = serde_json::to_string(&s.sensor).unwrap_or_else(|_| "\"\"".into());
    let zw_json = serde_json::to_string(&s.zone_w_run_dir).unwrap_or_else(|_| "\"\"".into());
    let work_json = serde_json::to_string(work_dir).unwrap_or_else(|_| "\"\"".into());
    let slc_dir_json = serde_json::to_string(&s.zone_r_slc_dir).unwrap_or_else(|_| "\"\"".into());
    let dem_json = serde_json::to_string(&s.zone_r_dem_path).unwrap_or_else(|_| "\"\"".into());
    let mintpy_json = match mintpy_dir {
        Some(d) => serde_json::to_string(d).unwrap_or_else(|_| "None".into()),
        None => "None".into(),
    };
    let nisar_freq_json = match nisar_gunw_freq {
        Some(f) => serde_json::to_string(f).unwrap_or_else(|_| "\"A\"".into()),
        None => "None".into(),
    };
    let (pol_json, rg_looks, az_looks) = match dolphin_export {
        Some((pol, rg, az)) => (
            serde_json::to_string(pol).unwrap_or_else(|_| "\"HH\"".into()),
            rg,
            az,
        ),
        None => ("None".into(), 1, 1),
    };
    format!(
        r#"#!/usr/bin/env python3
"""EOStage deterministic post-run QC packager."""
import argparse
import hashlib
import json
import math
import os
import re
import shutil
import struct
import subprocess
import sys
from pathlib import Path

RUN_ID = {run_id_json}
ENGINE = {engine_json}
SENSOR = {sensor_json}
ZONE_W = Path({zw_json})
WORK_DIR = Path({work_json})
ZONE_R_SLC_DIR = Path({slc_dir_json})
ZONE_R_DEM = Path({dem_json})
QC_DIR = ZONE_W / "qc"
MINTPY_DIR = Path({mintpy_json}) if {mintpy_json} is not None else None
DOLPHIN_POL = {pol_json}
DOLPHIN_RG_LOOKS = {rg_looks}
DOLPHIN_AZ_LOOKS = {az_looks}
NISAR_GUNW_FREQ = {nisar_freq_json}
EARTHSCOPE_IONO_UNCERTAINTY_WARN_RAD = 1.5
MAX_PULLBACK_BYTES = {max_bytes}
MIN_PNG_BYTES = 45
MAX_QUICKLOOK_PNG_BYTES = 512 * 1024
MAX_QUICKLOOK_PNG_DIM = 2048
MAX_DERIVED_H5_BYTES = 128 * 1024 * 1024
WGS84_A = 6378137.0
WGS84_F = 1.0 / 298.257223563
WGS84_E2 = 2.0 * WGS84_F - WGS84_F * WGS84_F
WGS84_B = WGS84_A * (1.0 - WGS84_F)
ALLOWED_EXTS = {{".json", ".txt", ".cfg", ".yaml", ".yml", ".png", ".tif", ".tiff", ".vrt", ".csv", ".log"}}
DENYLIST_EXTS = {{"slc", "rslc", "cslc", "zip", "safe", "tar", "gz", "tgz", "bz2", "xz", "nc", "raw", "bin", "img"}}
DERIVED_H5_ALLOWLIST = {{
    "velocity.h5",
    "geo_velocity.h5",
    "temporalcoherence.h5",
    "geo_temporalcoherence.h5",
}}
WINDOWS_RESERVED_STEMS = {{
    "con", "prn", "aux", "nul",
    "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8", "com9",
    "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
}}
VALID_REL_RE = re.compile(r"^[A-Za-z0-9._/-]+$")


class BridgeExportError(RuntimeError):
    """Fail-closed error for Dolphin->MintPy geometry or DEM export."""


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def is_valid_pullback_rel_path(rel: str) -> bool:
    if not rel or rel.startswith("/") or rel.endswith("/") or not VALID_REL_RE.fullmatch(rel):
        return False
    segs = rel.split("/")
    for seg in segs:
        if not seg or seg in (".", "..") or seg.startswith("-") or seg.endswith("."):
            return False
        stem = seg.split(".", 1)[0].lower()
        if stem in WINDOWS_RESERVED_STEMS:
            return False
    tokens = segs[-1].split(".")
    if len(tokens) < 2:
        return False
    for tok in tokens[1:]:
        if tok.lower() in DENYLIST_EXTS:
            return False
    for tok in tokens[1:-1]:
        if tok.lower() in ("h5", "he5", "hdf5"):
            return False
    return True


def is_valid_quicklook_png(path: Path, size: int) -> bool:
    if size < MIN_PNG_BYTES or size > MAX_QUICKLOOK_PNG_BYTES:
        return False
    try:
        data = path.read_bytes()
    except OSError:
        return False
    if len(data) != size or data[:8] != b"\x89PNG\r\n\x1a\n":
        return False
    if data[8:12] != b"\x00\x00\x00\x0d" or data[12:16] != b"IHDR":
        return False
    w, h = struct.unpack(">II", data[16:24])
    if not (1 <= w <= MAX_QUICKLOOK_PNG_DIM and 1 <= h <= MAX_QUICKLOOK_PNG_DIM):
        return False
    if data[-12:-8] != b"\x00\x00\x00\x00" or data[-8:-4] != b"IEND":
        return False
    return True


def _unlink_if_exists(path: Path) -> None:
    if path.is_symlink() or path.exists():
        path.unlink()


def normalize_heading_deg(deg: float) -> float:
    val = ((float(deg) + 180.0) % 360.0) - 180.0
    return 180.0 if val == -180.0 else val


def wgs84_geocentric_radius(lat_rad: float) -> float:
    c = math.cos(lat_rad)
    s = math.sin(lat_rad)
    num = (WGS84_A * WGS84_A * c) ** 2 + (WGS84_B * WGS84_B * s) ** 2
    den = (WGS84_A * c) ** 2 + (WGS84_B * s) ** 2
    return math.sqrt(num / den)


def ecef_state_to_geometry(pos_xyz, vel_xyz) -> dict:
    x, y, z = float(pos_xyz[0]), float(pos_xyz[1]), float(pos_xyz[2])
    vx, vy, vz = float(vel_xyz[0]), float(vel_xyz[1]), float(vel_xyz[2])
    p = math.hypot(x, y)
    if p < 1e-6 and abs(z) < 1e-6:
        raise BridgeExportError("Invalid zero ECEF orbit position vector")
    lon = math.atan2(y, x)
    lat = math.atan2(z, p * (1.0 - WGS84_E2)) if p > 1e-6 else math.copysign(math.pi / 2.0, z)
    height = 0.0
    for _ in range(8):
        sin_lat = math.sin(lat)
        cos_lat = math.cos(lat)
        n_val = WGS84_A / math.sqrt(1.0 - WGS84_E2 * sin_lat * sin_lat)
        if abs(cos_lat) > 1e-10:
            height = p / cos_lat - n_val
        else:
            height = abs(z) / max(abs(sin_lat), 1e-10) - n_val * (1.0 - WGS84_E2)
        if p > 1e-6:
            lat = math.atan2(z, p * (1.0 - WGS84_E2 * n_val / (n_val + height)))
    sin_lon, cos_lon = math.sin(lon), math.cos(lon)
    sin_lat, cos_lat = math.sin(lat), math.cos(lat)
    v_east = -sin_lon * vx + cos_lon * vy
    v_north = -sin_lat * cos_lon * vx - sin_lat * sin_lon * vy + cos_lat * vz
    if math.hypot(v_east, v_north) < 1e-6:
        raise BridgeExportError("Invalid zero horizontal ENU orbit velocity vector")
    return {{
        "heading_deg": normalize_heading_deg(math.degrees(math.atan2(v_east, v_north))),
        "spacecraft_height_m": height,
        "earth_radius_at_nadir_m": wgs84_geocentric_radius(lat),
    }}


def _decode_scalar(val):
    if isinstance(val, bytes):
        return val.decode("utf-8", errors="replace").strip()
    if hasattr(val, "item"):
        try:
            item = val.item()
            return item.decode("utf-8", errors="replace").strip() if isinstance(item, bytes) else item
        except Exception:
            pass
    if isinstance(val, (list, tuple)) and len(val) == 1:
        return _decode_scalar(val[0])
    return val


def _parse_float(val) -> float | None:
    if val is None:
        return None
    val = _decode_scalar(val)
    try:
        f = float(val)
        return f if math.isfinite(f) else None
    except (TypeError, ValueError):
        return None


def _normalize_orbit_dir(raw) -> str | None:
    if raw is None:
        return None
    s = str(_decode_scalar(raw)).strip().upper()
    if s.startswith("ASC"):
        return "ASCENDING"
    if s.startswith("DESC"):
        return "DESCENDING"
    return None


def _normalize_look_dir(raw) -> str | None:
    if raw is None:
        return None
    s = str(_decode_scalar(raw)).strip().lower()
    if s in ("right", "r"):
        return "right"
    if s in ("left", "l"):
        return "left"
    return None


def _extract_first_float(obj) -> float | None:
    if obj is None:
        return None
    if hasattr(obj, "flat"):
        try:
            if len(obj.flat) > 0:
                return _parse_float(obj.flat[0])
        except Exception:
            pass
    if isinstance(obj, (list, tuple)):
        while isinstance(obj, (list, tuple)) and len(obj) > 0:
            obj = obj[0]
        return _parse_float(obj)
    return _parse_float(obj)


def _read_h5_dataset(h5f, path: str):
    if path in h5f:
        ds = h5f[path]
        return ds[()] if hasattr(ds, "__getitem__") else ds
    return None


def extract_geometry_from_hdf5(h5_path: Path) -> dict:
    import h5py
    geom = {{}}
    with h5py.File(str(h5_path), "r") as h5f:
        for orb_group in (
            "/metadata/orbit",
            "/science/LSAR/GSLC/metadata/orbit",
            "/science/SSAR/GSLC/metadata/orbit",
            "/science/LSAR/RSLC/metadata/orbit",
            "/science/SSAR/RSLC/metadata/orbit",
        ):
            if orb_group in h5f:
                grp = h5f[orb_group]
                if "position" in grp and "velocity" in grp:
                    pos = grp["position"][()]
                    vel = grp["velocity"][()]
                    if len(pos) > 0 and len(vel) > 0:
                        mid = min(len(pos), len(vel)) // 2
                        geom.update(ecef_state_to_geometry(pos[mid], vel[mid]))
                        break
        if "heading_deg" not in geom:
            for p in (
                "/identification/heading",
                "/metadata/orbit/heading",
                "/science/LSAR/GSLC/metadata/radarGrid/heading",
                "/science/SSAR/GSLC/metadata/radarGrid/heading",
            ):
                val = _parse_float(_read_h5_dataset(h5f, p))
                if val is not None:
                    geom["heading_deg"] = normalize_heading_deg(val)
                    break
        if "heading_deg" not in geom:
            for attr_key in ("heading", "HEADING"):
                if attr_key in h5f.attrs:
                    val = _parse_float(h5f.attrs[attr_key])
                    if val is not None:
                        geom["heading_deg"] = normalize_heading_deg(val)
                        break
        if "spacecraft_height_m" not in geom:
            for p in (
                "/metadata/orbit/spacecraftHeight",
                "/metadata/orbit/spacecraft_height",
                "/identification/spacecraftHeight",
            ):
                val = _parse_float(_read_h5_dataset(h5f, p))
                if val is not None:
                    geom["spacecraft_height_m"] = val
                    break
        for p in (
            "/metadata/radarGrid/slantRange",
            "/science/LSAR/GSLC/metadata/radarGrid/slantRange",
            "/science/SSAR/GSLC/metadata/radarGrid/slantRange",
            "/metadata/processing_information/input_burst_metadata/starting_range",
            "/metadata/orbit/slantRangeNear",
            "/identification/slantRangeNear",
            "/metadata/radarGrid/starting_range",
            "/metadata/radarGrid/range_start",
        ):
            raw = _read_h5_dataset(h5f, p)
            val = _extract_first_float(raw)
            if val is not None:
                geom["slant_range_near_m"] = val
                break
        for p in (
            "/identification/orbitPassDirection",
            "/science/LSAR/identification/orbitPassDirection",
            "/science/SSAR/identification/orbitPassDirection",
        ):
            od = _normalize_orbit_dir(_read_h5_dataset(h5f, p))
            if od is not None:
                geom["orbit_direction"] = od
                break
        for p in (
            "/identification/lookDirection",
            "/science/LSAR/identification/lookDirection",
            "/science/SSAR/identification/lookDirection",
            "/metadata/processing_information/input_burst_metadata/look_direction",
        ):
            ld = _normalize_look_dir(_read_h5_dataset(h5f, p))
            if ld is not None:
                geom["look_direction"] = ld
                break
    return geom


def extract_geometry_from_json(json_path: Path) -> dict:
    raw = json.loads(json_path.read_text(encoding="utf-8"))
    if not isinstance(raw, dict):
        raise BridgeExportError(f"Geometry JSON must be an object: {{json_path}}")
    geom = {{}}
    if "position_ecef_m" in raw and "velocity_ecef_mps" in raw:
        geom.update(ecef_state_to_geometry(raw["position_ecef_m"], raw["velocity_ecef_mps"]))
    for key in ("heading_deg", "heading", "HEADING"):
        if key in raw:
            val = _parse_float(raw[key])
            if val is not None:
                geom["heading_deg"] = normalize_heading_deg(val)
                break
    for key in ("spacecraft_height_m", "spacecraft_height", "SPACECRAFT_HEIGHT"):
        if key in raw:
            val = _parse_float(raw[key])
            if val is not None:
                geom["spacecraft_height_m"] = val
                break
    for key in ("slant_range_near_m", "slant_range_near", "starting_range", "range_start", "SLANT_RANGE_NEAR"):
        if key in raw:
            val = _parse_float(raw[key])
            if val is not None:
                geom["slant_range_near_m"] = val
                break
    for key in ("earth_radius_at_nadir_m", "earth_radius_m", "EARTH_RADIUS"):
        if key in raw:
            val = _parse_float(raw[key])
            if val is not None:
                geom["earth_radius_at_nadir_m"] = val
                break
    for key in ("orbit_direction", "orbitPassDirection", "ORBIT_DIRECTION"):
        if key in raw:
            od = _normalize_orbit_dir(raw[key])
            if od is not None:
                geom["orbit_direction"] = od
                break
    for key in ("look_direction", "lookDirection", "LOOK_DIRECTION"):
        if key in raw:
            ld = _normalize_look_dir(raw[key])
            if ld is not None:
                geom["look_direction"] = ld
                break
    return geom


def _find_source_h5_files(slc_dir: Path) -> list[Path]:
    found = []
    slc_list = ZONE_W / "scripts" / "slc_files.txt"
    if slc_list.is_file():
        for line in slc_list.read_text(encoding="utf-8").splitlines():
            p = Path(line.strip())
            if p.is_file() and p.suffix.lower() in (".h5", ".he5", ".hdf5"):
                found.append(p)
    if not found and slc_dir.is_dir():
        for pattern in ("*.h5", "*/*.h5", "*/*/*.h5", "*.he5", "*.hdf5"):
            for p in sorted(slc_dir.glob(pattern)):
                if p.is_file() and p not in found:
                    found.append(p)
    return found


def resolve_acquisition_geometry(args: argparse.Namespace, slc_dir: Path) -> dict:
    geom = {{}}
    sources = []
    diagnostics = []

    h5_files = _find_source_h5_files(slc_dir)
    if h5_files:
        try:
            for h5_path in h5_files:
                extracted = extract_geometry_from_hdf5(h5_path)
                if extracted:
                    geom.update(extracted)
                    sources.append(f"hdf5:{{h5_path.name}}")
                    if all(k in geom for k in ("heading_deg", "spacecraft_height_m", "slant_range_near_m")):
                        break
        except ImportError:
            diagnostics.append("h5py unavailable to inspect source HDF5 files")
        except BridgeExportError:
            raise
        except Exception as exc:
            diagnostics.append(f"HDF5 metadata read error: {{exc}}")
    else:
        diagnostics.append(f"no source HDF5 files found in {{slc_dir}}")

    json_candidates = []
    if args.geometry_json:
        json_candidates.append(Path(args.geometry_json))
    else:
        json_candidates.extend([
            slc_dir / "acquisition_geometry.json",
            WORK_DIR / "acquisition_geometry.json",
        ])
    for jp in json_candidates:
        if jp.is_file():
            extracted = extract_geometry_from_json(jp)
            geom.update(extracted)
            sources.append(f"json:{{jp.name}}")
            break
        elif args.geometry_json:
            raise BridgeExportError(f"Specified geometry JSON not found: {{jp}}")

    env_heading = _parse_float(os.environ.get("EOSTAGE_ACQ_HEADING_DEG"))
    env_height = _parse_float(os.environ.get("EOSTAGE_ACQ_SPACECRAFT_HEIGHT_M"))
    env_slant = _parse_float(os.environ.get("EOSTAGE_ACQ_SLANT_RANGE_NEAR_M"))
    env_radius = _parse_float(os.environ.get("EOSTAGE_ACQ_EARTH_RADIUS_M"))
    env_look = _normalize_look_dir(os.environ.get("EOSTAGE_ACQ_LOOK_DIRECTION"))

    heading_override = args.heading_deg if args.heading_deg is not None else env_heading
    height_override = args.spacecraft_height_m if args.spacecraft_height_m is not None else env_height
    slant_override = args.slant_range_near_m if args.slant_range_near_m is not None else env_slant
    radius_override = args.earth_radius_m if args.earth_radius_m is not None else env_radius
    look_override = _normalize_look_dir(args.look_direction) if args.look_direction is not None else env_look

    if heading_override is not None:
        geom["heading_deg"] = normalize_heading_deg(heading_override)
        sources.append("override:heading_deg")
    if height_override is not None:
        geom["spacecraft_height_m"] = float(height_override)
        sources.append("override:spacecraft_height_m")
    if slant_override is not None:
        geom["slant_range_near_m"] = float(slant_override)
        sources.append("override:slant_range_near_m")
    if radius_override is not None:
        geom["earth_radius_at_nadir_m"] = float(radius_override)
    if look_override is not None:
        geom["look_direction"] = look_override

    missing = [k for k in ("heading_deg", "spacecraft_height_m", "slant_range_near_m") if k not in geom]
    if missing:
        detail = "; ".join(diagnostics) if diagnostics else "no verified geometry source"
        raise BridgeExportError(
            f"Missing required acquisition geometry fields {{missing}} (refusing hardcoded fallback; {{detail}})"
        )

    heading_deg = float(geom["heading_deg"])
    sat_height = float(geom["spacecraft_height_m"])
    slant_near = float(geom["slant_range_near_m"])
    earth_radius = float(geom.get("earth_radius_at_nadir_m", 6371000.0))

    if not (-180.0 <= heading_deg <= 180.0) or not math.isfinite(heading_deg):
        raise BridgeExportError(f"Invalid heading_deg: {{heading_deg}}")
    if not (100000.0 < sat_height < 2000000.0) or not math.isfinite(sat_height):
        raise BridgeExportError(f"Invalid spacecraft_height_m: {{sat_height}}")
    if not (100000.0 < slant_near < 3000000.0) or not math.isfinite(slant_near):
        raise BridgeExportError(f"Invalid slant_range_near_m: {{slant_near}}")
    if not (6300000.0 < earth_radius < 6450000.0) or not math.isfinite(earth_radius):
        raise BridgeExportError(f"Invalid earth_radius_at_nadir_m: {{earth_radius}}")

    derived_dir = "ASCENDING" if abs(heading_deg) < 90.0 else "DESCENDING"
    if "orbit_direction" in geom and geom["orbit_direction"] != derived_dir:
        raise BridgeExportError(
            f"Orbit direction mismatch: metadata orbitPassDirection={{geom['orbit_direction']}} "
            f"contradicts heading={{heading_deg:.3f}} deg ({{derived_dir}})"
        )

    result = {{
        "heading_deg": heading_deg,
        "orbit_direction": derived_dir,
        "spacecraft_height_m": sat_height,
        "earth_radius_at_nadir_m": earth_radius,
        "slant_range_near_m": slant_near,
        "sources": sources,
    }}
    if "look_direction" in geom:
        result["look_direction"] = geom["look_direction"]
    return result


def build_utm_dem_for_hyp3(first_unw: Path, dst_dem: Path, dem_src: Path) -> str:
    _unlink_if_exists(dst_dem)
    if not dem_src.is_file():
        raise BridgeExportError(f"Zone-R DEM file missing or unreadable: {{dem_src}}")

    errors = []
    if shutil.which("gdalwarp") and shutil.which("gdalinfo"):
        info = subprocess.run(
            ["gdalinfo", "-json", str(first_unw)],
            capture_output=True,
            text=True,
            check=False,
        )
        if info.returncode != 0:
            errors.append(f"gdalinfo failed on {{first_unw.name}}: {{info.stderr.strip()}}")
        else:
            try:
                meta = json.loads(info.stdout)
                w, h = meta["size"]
                ul = meta["cornerCoordinates"]["upperLeft"]
                lr = meta["cornerCoordinates"]["lowerRight"]
                wkt = meta.get("coordinateSystem", {{}}).get("wkt", "")
                if not wkt or w <= 0 or h <= 0:
                    raise ValueError("missing CRS WKT or invalid interferogram dimensions")
                warp = subprocess.run(
                    [
                        "gdalwarp", "-overwrite", "-r", "bilinear",
                        "-t_srs", wkt,
                        "-te", str(ul[0]), str(lr[1]), str(lr[0]), str(ul[1]),
                        "-ts", str(w), str(h),
                        "-of", "GTiff", str(dem_src), str(dst_dem),
                    ],
                    capture_output=True,
                    text=True,
                    check=False,
                )
                if warp.returncode != 0 or not dst_dem.is_file() or dst_dem.stat().st_size == 0:
                    _unlink_if_exists(dst_dem)
                    errors.append(f"gdalwarp failed (rc={{warp.returncode}}): {{warp.stderr.strip()}}")
                else:
                    ver = subprocess.run(
                        ["gdalinfo", "-json", "-stats", str(dst_dem)],
                        capture_output=True,
                        text=True,
                        check=False,
                    )
                    if ver.returncode != 0:
                        _unlink_if_exists(dst_dem)
                        errors.append(f"gdalinfo verification failed on output DEM: {{ver.stderr.strip()}}")
                    else:
                        out_meta = json.loads(ver.stdout)
                        out_w, out_h = out_meta.get("size", [0, 0])
                        out_wkt = out_meta.get("coordinateSystem", {{}}).get("wkt", "")
                        bands = out_meta.get("bands", [])
                        if out_w != w or out_h != h:
                            _unlink_if_exists(dst_dem)
                            errors.append(f"DEM dimension mismatch: got {{out_w}}x{{out_h}}, expected {{w}}x{{h}}")
                        elif not out_wkt:
                            _unlink_if_exists(dst_dem)
                            errors.append("output DEM missing CRS WKT")
                        elif bands:
                            b0 = bands[0]
                            md = b0.get("metadata", {{}}).get("", {{}})
                            vp = _parse_float(md.get("STATISTICS_VALID_PERCENT"))
                            mn = _parse_float(b0.get("minimum", b0.get("computedMin")))
                            mx = _parse_float(b0.get("maximum", b0.get("computedMax")))
                            if vp is not None and vp <= 0.0:
                                _unlink_if_exists(dst_dem)
                                errors.append("output DEM contains 0% valid elevation pixels")
                            elif (mn is None or mx is None) and ("minimum" in b0 or "computedMin" in b0):
                                _unlink_if_exists(dst_dem)
                                errors.append("output DEM contains non-finite elevation statistics")
                            else:
                                return "gdalwarp_resampled"
                        else:
                            return "gdalwarp_resampled"
            except Exception as exc:
                _unlink_if_exists(dst_dem)
                errors.append(f"gdalwarp pipeline error: {{exc}}")
    else:
        errors.append("gdalwarp/gdalinfo not found in PATH")

    try:
        import numpy as np
        import rasterio
        from rasterio.warp import Resampling, reproject

        with rasterio.open(first_unw) as ref:
            if ref.crs is None or ref.width <= 0 or ref.height <= 0:
                raise BridgeExportError(f"Reference interferogram missing CRS or valid shape: {{first_unw}}")
            dst_crs = ref.crs
            dst_transform = ref.transform
            dst_height = ref.height
            dst_width = ref.width

        with rasterio.open(dem_src) as src:
            if src.crs is None or src.width <= 0 or src.height <= 0:
                raise BridgeExportError(f"Input DEM missing CRS or valid shape: {{dem_src}}")
            dst_arr = np.full((dst_height, dst_width), np.nan, dtype=np.float32)
            reproject(
                source=rasterio.band(src, 1),
                destination=dst_arr,
                src_transform=src.transform,
                src_crs=src.crs,
                dst_transform=dst_transform,
                dst_crs=dst_crs,
                resampling=Resampling.bilinear,
                dst_nodata=np.nan,
            )
            if not bool(np.isfinite(dst_arr).any()):
                raise BridgeExportError("Reprojected DEM contains no finite elevation values")
            prof = {{
                "driver": "GTiff",
                "dtype": "float32",
                "count": 1,
                "width": dst_width,
                "height": dst_height,
                "crs": dst_crs,
                "transform": dst_transform,
                "nodata": float("nan"),
            }}
            with rasterio.open(dst_dem, "w", **prof) as out:
                out.write(dst_arr, 1)

        with rasterio.open(dst_dem) as chk:
            if chk.width != dst_width or chk.height != dst_height or chk.crs != dst_crs:
                _unlink_if_exists(dst_dem)
                raise BridgeExportError("Reprojected DEM failed grid/CRS verification")
        return "rasterio_reprojected"
    except ImportError:
        errors.append("rasterio unavailable")
    except Exception as exc:
        _unlink_if_exists(dst_dem)
        errors.append(f"rasterio reprojection failed: {{exc}}")

    _unlink_if_exists(dst_dem)
    raise BridgeExportError(
        f"Failed to export verified grid-matched DEM from {{dem_src}} (refusing zero-elevation fallback): "
        + "; ".join(errors)
    )


def replace_symlink(src: Path, dst: Path) -> None:
    _unlink_if_exists(dst)
    os.symlink(src, dst)


def export_dolphin_pairs(args: argparse.Namespace) -> tuple[int, str, list[str], dict | None]:
    export_dir = WORK_DIR / "mintpy_export"
    export_dir.mkdir(parents=True, exist_ok=True)
    unw_files = sorted(WORK_DIR.glob("unwrapped/*.unw.tif"))
    cor_candidates = sorted(WORK_DIR.glob("interferograms/**/*.cor.tif"))
    cor_by_stem = {{re.sub(r"(?:\.int)?\.cor\.tif$", "", p.name): p for p in cor_candidates}}
    similarity_files = [
        p.relative_to(WORK_DIR).as_posix()
        for p in sorted(WORK_DIR.glob("interferograms/**/similarity_*.tif"))
    ]
    if not unw_files:
        return 0, "not_applicable", similarity_files, None

    slc_dir = Path(args.slc_dir)
    dem_src = Path(args.dem_path)
    geom = resolve_acquisition_geometry(args, slc_dir)
    pol = DOLPHIN_POL or "HH"
    hyp3_pol = "VV" if pol in ("VV", "VH") else "HH"
    pol_mode = "1SDV" if hyp3_pol == "VV" else "1SDH"
    paired = 0
    dem_mode = "not_applicable"
    first_dem_path = None
    for idx, unw in enumerate(unw_files, start=1):
        stem = re.sub(r"\.unw\.tif$", "", unw.name)
        m = re.match(r"^(\d{{8}})_(\d{{8}})$", stem)
        d1, d2 = (m.group(1), m.group(2)) if m else ("19700101", "19700102")
        hash4 = f"{{idx & 0xFFFF:04X}}"
        job_id = f"S1AA_{{d1}}T000000_{{d2}}T000000_{{hyp3_pol}}O001_INT20_G_ueF_{{hash4}}"
        dem_dst = export_dir / f"{{job_id}}_dem.tif"
        if first_dem_path is None:
            dem_mode = build_utm_dem_for_hyp3(unw, dem_dst, dem_src)
            first_dem_path = dem_dst
        else:
            replace_symlink(first_dem_path, dem_dst)
        replace_symlink(unw, export_dir / f"{{job_id}}_unw_phase.tif")
        cor_src = cor_by_stem.get(stem)
        if cor_src is not None:
            replace_symlink(cor_src, export_dir / f"{{job_id}}_corr.tif")
            paired += 1
        look_line = f"Look direction: {{geom['look_direction']}}\n" if "look_direction" in geom else ""
        sidecar = (
            f"Reference Granule: S1A_IW_SLC__{{pol_mode}}_{{d1}}T000000_{{d1}}T000030_000001_000001_{{hash4}}\n"
            f"Secondary Granule: S1A_IW_SLC__{{pol_mode}}_{{d2}}T000000_{{d2}}T000030_000001_000001_{{hash4}}\n"
            "Reference Orbit Number: 1\n"
            "Secondary Orbit Number: 2\n"
            f"Azimuth looks: {{DOLPHIN_AZ_LOOKS}}\n"
            f"Range looks: {{DOLPHIN_RG_LOOKS}}\n"
            "Unwrapping type: snaphu_mcf\n"
            "UTC time: 0.000000\n"
            "Baseline: 0.000\n"
            f"Heading: {{geom['heading_deg']:.6f}}\n"
            f"Spacecraft height: {{geom['spacecraft_height_m']:.3f}}\n"
            f"Earth radius at nadir: {{geom['earth_radius_at_nadir_m']:.3f}}\n"
            f"Slant range near: {{geom['slant_range_near_m']:.3f}}\n"
            f"{{look_line}}"
        )
        (export_dir / f"{{job_id}}.txt").write_text(sidecar, encoding="utf-8")
    return paired, dem_mode, similarity_files, geom


def _read_masked_gunw_array(ds, np, cc_zero=None):
    arr = np.array(ds[()], dtype=float, copy=True)
    fv = None
    if hasattr(ds, "attrs") and "_FillValue" in ds.attrs:
        fv = ds.attrs["_FillValue"]
    if fv is not None:
        try:
            if hasattr(fv, "flat"):
                fv = fv.flat[0]
            elif isinstance(fv, (list, tuple)) and fv:
                fv = fv[0]
            fv_f = float(fv)
            if np.isfinite(fv_f):
                arr[arr == fv_f] = np.nan
        except Exception:
            pass
    arr[~np.isfinite(arr) | (np.abs(arr) > 1e10)] = np.nan
    if cc_zero is not None and getattr(cc_zero, "shape", None) == getattr(arr, "shape", None):
        arr[cc_zero] = np.nan
    return arr


def inspect_nisar_gunw_qc(freq: str) -> dict:
    result = {{
        "nisar_gunw_h5_count": 0,
        "nisar_h5py_available": False,
        "nisar_frequency": freq,
        "nisar_gunw_layers_present": {{}},
        "median_ionosphere_uncertainty_rad": None,
        "earthscope_iono_uncertainty_warning": False,
        "range_banding_score": None,
        "range_banding_detected": False,
    }}
    candidates = []
    seen_files = set()
    for base_dir in (WORK_DIR, ZONE_W / "outputs"):
        if not base_dir.is_dir():
            continue
        for p in sorted(base_dir.rglob("*.h5")):
            if not p.is_file() or p.is_symlink() or p.name.lower() in DERIVED_H5_ALLOWLIST:
                continue
            key = str(p.resolve())
            if key not in seen_files:
                seen_files.add(key)
                candidates.append(p)
    if not candidates:
        return result
    try:
        import h5py
        import numpy as np
    except Exception:
        return result
    result["nisar_h5py_available"] = True
    layer_names = (
        "unwrappedPhase",
        "coherenceMagnitude",
        "connectedComponents",
        "ionospherePhaseScreen",
        "ionospherePhaseScreenUncertainty",
    )
    layers_found = {{k: False for k in layer_names}}
    unc_medians = []
    banding_scores = []
    freq_group = f"frequency{{freq}}"
    gunw_count = 0
    for h5_path in candidates:
        try:
            with h5py.File(h5_path, "r") as h5:
                bands = [
                    b for b in ("LSAR", "SSAR")
                    if f"science/{{b}}/GUNW" in h5 or f"/science/{{b}}/GUNW" in h5
                ]
                if not bands:
                    continue
                gunw_count += 1
                seen_groups = set()
                search_groups = []
                for band in bands:
                    ui_path = f"science/{{band}}/GUNW/grids/{{freq_group}}/unwrappedInterferogram"
                    if ui_path not in h5:
                        continue
                    ui_grp = h5[ui_path]
                    added_pol = False
                    if hasattr(ui_grp, "keys"):
                        for pol in sorted(ui_grp.keys()):
                            sub = ui_grp[pol]
                            if hasattr(sub, "keys"):
                                gkey = f"{{ui_path}}/{{pol}}"
                                if gkey not in seen_groups:
                                    seen_groups.add(gkey)
                                    search_groups.append(sub)
                                    added_pol = True
                    if not added_pol and ui_path not in seen_groups:
                        seen_groups.add(ui_path)
                        search_groups.append(ui_grp)
                for grp in search_groups:
                    cc_zero = None
                    if "connectedComponents" in grp:
                        layers_found["connectedComponents"] = True
                        try:
                            cc_arr = np.asarray(grp["connectedComponents"][()], dtype=float)
                            cc_zero = cc_arr == 0.0
                        except Exception:
                            cc_zero = None
                    for lname in layer_names:
                        if lname not in grp:
                            continue
                        layers_found[lname] = True
                        if lname == "ionospherePhaseScreenUncertainty":
                            arr = _read_masked_gunw_array(grp[lname], np, cc_zero)
                            valid = arr[np.isfinite(arr) & (arr > 0.0) & (arr < 1e6)]
                            if valid.size > 0:
                                unc_medians.append(float(np.median(valid)))
                        elif lname in ("ionospherePhaseScreen", "unwrappedPhase"):
                            arr = _read_masked_gunw_array(grp[lname], np, cc_zero)
                            if arr.ndim == 2 and arr.shape[0] >= 4 and arr.shape[1] >= 4:
                                col_med = np.nanmedian(arr, axis=0)
                                row_med = np.nanmedian(arr, axis=1)
                                col_std = float(np.nanstd(col_med))
                                row_std = float(np.nanstd(row_med))
                                if np.isfinite(col_std) and np.isfinite(row_std) and (col_std > 1e-6 or row_std > 1e-6):
                                    score = max(
                                        col_std / max(row_std, 1e-3),
                                        row_std / max(col_std, 1e-3),
                                    )
                                    banding_scores.append(score)
        except Exception:
            continue
    result["nisar_gunw_h5_count"] = gunw_count
    result["nisar_gunw_layers_present"] = layers_found
    if unc_medians:
        med_unc = float(np.median(unc_medians))
        result["median_ionosphere_uncertainty_rad"] = round(med_unc, 6)
        result["earthscope_iono_uncertainty_warning"] = bool(
            med_unc > EARTHSCOPE_IONO_UNCERTAINTY_WARN_RAD
        )
    if banding_scores:
        score = float(np.max(banding_scores))
        result["range_banding_score"] = round(score, 6)
        result["range_banding_detected"] = bool(score > 2.5)
    return result


def parse_cli_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description="EOStage deterministic post-run QC packager.")
    parser.add_argument(
        "--slc-dir",
        default=os.environ.get("SLC_RO_DIR") or os.environ.get("ZONE_R_SLC_DIR") or str(ZONE_R_SLC_DIR),
    )
    parser.add_argument(
        "--dem-path",
        default=os.environ.get("ZONE_R_DEM_PATH") or str(ZONE_R_DEM),
    )
    parser.add_argument("--heading-deg", type=float, default=None)
    parser.add_argument("--spacecraft-height-m", type=float, default=None)
    parser.add_argument("--slant-range-near-m", type=float, default=None)
    parser.add_argument("--earth-radius-m", type=float, default=None)
    parser.add_argument("--look-direction", default=None)
    parser.add_argument("--geometry-json", default=os.environ.get("EOSTAGE_ACQ_GEOMETRY_JSON"))
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> None:
    args = parse_cli_args(argv)
    QC_DIR.mkdir(parents=True, exist_ok=True)
    unw_count = len(list(WORK_DIR.rglob("*.unw"))) + len(list(WORK_DIR.rglob("*.unw.tif")))
    cor_count = len(list(WORK_DIR.rglob("*.cor"))) + len(list(WORK_DIR.rglob("*.cor.tif")))
    acq_geom = None
    if DOLPHIN_POL is not None:
        try:
            paired_hyp3, dem_export_mode, similarity_files, acq_geom = export_dolphin_pairs(args)
        except BridgeExportError as exc:
            err_metrics = {{
                "schema_version": 1,
                "run_id": RUN_ID,
                "engine": ENGINE,
                "sensor": SENSOR,
                "unw_count": unw_count,
                "cor_count": cor_count,
                "paired_hyp3_count": 0,
                "dem_export_mode": "failed",
                "status": "error",
                "failure_reason": str(exc),
            }}
            (QC_DIR / "qc_metrics.json").write_text(
                json.dumps(err_metrics, indent=2, sort_keys=True) + "\n",
                encoding="utf-8",
            )
            sys.stderr.write(f"ERROR: EOStage Dolphin->MintPy bridge failed: {{exc}}\n")
            sys.exit(1)
    else:
        paired_hyp3, dem_export_mode, similarity_files = 0, "not_applicable", []
    mintpy_velocity = False
    zone_w_resolved = ZONE_W.resolve()
    qc_dir_resolved = QC_DIR.resolve()
    if (
        MINTPY_DIR is not None
        and not MINTPY_DIR.is_symlink()
        and MINTPY_DIR.is_dir()
        and MINTPY_DIR.resolve().is_relative_to(zone_w_resolved)
        and not QC_DIR.is_symlink()
    ):
        copied_lower = set()
        for name in (
            "geo/geo_velocity.h5",
            "geo_velocity.h5",
            "velocity.h5",
            "geo/geo_temporalCoherence.h5",
            "geo_temporalCoherence.h5",
            "temporalCoherence.h5",
            "geo/geo_velocity.tif",
            "velocity.png",
        ):
            src = MINTPY_DIR / name
            # Reject symlinks anywhere along MINTPY_DIR -> src (including intermediate dirs like geo/).
            cur = src
            has_symlink = False
            while True:
                if cur.is_symlink():
                    has_symlink = True
                    break
                if cur == MINTPY_DIR or cur.parent == cur:
                    break
                cur = cur.parent
            if has_symlink or not src.is_file():
                continue
            try:
                src_resolved = src.resolve(strict=True)
            except OSError:
                continue
            if not src_resolved.is_relative_to(zone_w_resolved):
                continue
            lname = src.name.lower()
            if lname in copied_lower:
                continue
            size = src.stat().st_size
            allowed_copy = (
                lname in DERIVED_H5_ALLOWLIST
                and size <= min(MAX_DERIVED_H5_BYTES, MAX_PULLBACK_BYTES)
            ) or (
                lname not in DERIVED_H5_ALLOWLIST
                and src.suffix.lower() in ALLOWED_EXTS
                and size <= MAX_PULLBACK_BYTES
            )
            if not allowed_copy:
                continue
            dst = QC_DIR / src.name
            if dst.is_symlink() or dst.parent.resolve() != qc_dir_resolved:
                continue
            tmp_dst = QC_DIR / f".{{src.name}}.{{os.getpid()}}.tmp"
            if tmp_dst.is_symlink():
                continue
            try:
                shutil.copy2(src, tmp_dst)
                os.replace(tmp_dst, dst)
            except Exception:
                try:
                    if tmp_dst.exists() or tmp_dst.is_symlink():
                        tmp_dst.unlink()
                except OSError:
                    pass
                raise
            copied_lower.add(lname)
            if "velocity" in lname:
                mintpy_velocity = True

    skipped_oversized_pngs = []
    for path in sorted(QC_DIR.rglob("*")):
        if not path.is_file() or path.is_symlink():
            continue
        rel = path.relative_to(QC_DIR).as_posix()
        if path.suffix.lower() == ".png" and not is_valid_quicklook_png(path, path.stat().st_size):
            skipped_oversized_pngs.append(rel)

    metrics = {{
        "schema_version": 1,
        "run_id": RUN_ID,
        "engine": ENGINE,
        "sensor": SENSOR,
        "unw_count": unw_count,
        "cor_count": cor_count,
        "paired_hyp3_count": paired_hyp3,
        "dem_export_mode": dem_export_mode,
        "similarity_count": len(similarity_files),
        "similarity_files": similarity_files,
        "mintpy_velocity_present": mintpy_velocity,
        "skipped_oversized_pngs": skipped_oversized_pngs,
        "status": "ok",
    }}
    if acq_geom is not None:
        metrics["acquisition_geometry"] = acq_geom
    if NISAR_GUNW_FREQ is not None:
        metrics.update(inspect_nisar_gunw_qc(NISAR_GUNW_FREQ))
    metrics_path = QC_DIR / "qc_metrics.json"
    metrics_path.write_text(json.dumps(metrics, indent=2, sort_keys=True) + "\n", encoding="utf-8")

    entries = []
    total_bytes = 0
    for path in sorted(QC_DIR.rglob("*")):
        if not path.is_file() or path.is_symlink():
            continue
        rel = path.relative_to(QC_DIR).as_posix()
        if rel in ("{manifest_name}", ".{manifest_name}.tmp"):
            continue
        if not is_valid_pullback_rel_path(rel):
            continue
        size = path.stat().st_size
        lower_name = path.name.lower()
        ext = path.suffix.lower()
        if lower_name in DERIVED_H5_ALLOWLIST:
            if size > MAX_DERIVED_H5_BYTES or total_bytes + size > MAX_PULLBACK_BYTES:
                continue
            is_png = False
            allow_h5 = True
        elif ext == ".png":
            if not is_valid_quicklook_png(path, size) or total_bytes + size > MAX_PULLBACK_BYTES:
                continue
            is_png = True
            allow_h5 = False
        elif ext in ALLOWED_EXTS:
            if total_bytes + size > MAX_PULLBACK_BYTES:
                continue
            is_png = False
            allow_h5 = False
        else:
            continue
        total_bytes += size
        entries.append({{
            "rel_path": rel,
            "byte_size": size,
            "sha256": sha256_file(path),
            "is_quicklook_png": is_png,
            "allow_derived_h5": allow_h5,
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

    #[test]
    fn r2_p2_1_verify_engine_plan_digest_rejects_nested_scripts_subdirectory() {
        let spec = spec_with(Tops, "S1", "{}");
        let nested = GeneratedScriptFile::new(
            "/gpfs/scratch/proj_insar/run_01/scripts/sub/a.sbatch".into(),
            "#!/usr/bin/env bash\necho hi\n".into(),
            0o750,
        );
        let plan = Plan {
            engine: Tops,
            plan_digest_sha256: compute_engine_plan_digest(
                &spec,
                &nested.remote_abs_path,
                std::slice::from_ref(&nested),
            )
            .unwrap(),
            entry_sbatch_path: nested.remote_abs_path.clone(),
            files_to_upload: vec![nested],
            slurm_submit_argv: vec![],
            stage_chain_count: 1,
            estimated_disk_gb: 1.0,
            empirical_guardrails_applied: vec![],
            warnings: vec![],
        };
        assert_sec(verify_engine_plan_digest(&spec, &plan));
    }

    #[cfg(unix)]
    #[test]
    fn r2_p1_2_post_qc_script_copies_geo_velocity_and_geo_temporal_coherence() {
        let root = std::env::temp_dir().join(format!("eostage_r2_p1_2_geo_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let zw = root.join("run_geo");
        let work = zw.join("work");
        let mintpy = work.join("mintpy");
        let qc = zw.join("qc");
        fs::create_dir_all(mintpy.join("geo")).unwrap();
        fs::create_dir_all(&qc).unwrap();

        fs::write(mintpy.join("geo/geo_velocity.h5"), b"mock_geo_vel_h5").unwrap();
        fs::write(
            mintpy.join("geo/geo_temporalCoherence.h5"),
            b"mock_geo_tcoh_h5",
        )
        .unwrap();
        // Also place a root-level duplicate to verify geo/ takes precedence without error.
        fs::write(mintpy.join("geo_velocity.h5"), b"root_dup_vel_h5").unwrap();

        let mut spec = spec_with(Tops, "S1", "{}");
        spec.zone_w_run_dir = zw.to_string_lossy().into_owned();
        let script_src = render_post_qc_script(
            &spec,
            "isce2_tops_stack",
            &work.to_string_lossy(),
            None,
            Some(&mintpy.to_string_lossy()),
        );
        assert!(script_src.contains("\"geo/geo_velocity.h5\""));
        assert!(script_src.contains("\"geo/geo_temporalCoherence.h5\""));
        let script_path = root.join("post_qc_geo.py");
        fs::write(&script_path, &script_src).unwrap();

        let out = std::process::Command::new("python3")
            .arg(&script_path)
            .output()
            .expect("python3 should run post-QC script");
        assert!(
            out.status.success(),
            "post_qc_geo.py failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );

        assert_eq!(
            fs::read(qc.join("geo_velocity.h5")).unwrap(),
            b"mock_geo_vel_h5"
        );
        assert_eq!(
            fs::read(qc.join("geo_temporalCoherence.h5")).unwrap(),
            b"mock_geo_tcoh_h5"
        );
        let manifest: PullbackManifest =
            serde_json::from_str(&fs::read_to_string(qc.join(PULLBACK_MANIFEST_REL_PATH)).unwrap())
                .unwrap();
        let names: Vec<&str> = manifest.files.iter().map(|f| f.rel_path.as_str()).collect();
        assert!(names.contains(&"geo_velocity.h5"));
        assert!(names.contains(&"geo_temporalCoherence.h5"));
        let validator = PullbackValidator::new(PullbackPolicy::default());
        validator.validate_manifest(&manifest).expect(
            "geo_velocity.h5 and geo_temporalCoherence.h5 manifest must pass PullbackValidator",
        );
        for entry in &manifest.files {
            validator
                .verify_pulled_file_under_root(&qc, entry)
                .expect("every geo manifest entry must pass PullbackValidator file verification");
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn r2_p1_2_post_qc_script_enforces_pullback_validator_contract_parity() {
        let root = std::env::temp_dir().join(format!("eostage_r2_p1_2_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let zw = root.join("run_01");
        let work = zw.join("work");
        let mintpy = work.join("mintpy");
        let qc = zw.join("qc");
        fs::create_dir_all(mintpy.join("geo")).unwrap();
        fs::create_dir_all(&qc).unwrap();

        // Build a minimal valid 45-byte 1x1 PNG (sig + IHDR(13) + IEND(0)).
        let mut valid_png = Vec::new();
        valid_png.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
        valid_png.extend_from_slice(&13u32.to_be_bytes());
        valid_png.extend_from_slice(b"IHDR");
        valid_png.extend_from_slice(&1u32.to_be_bytes());
        valid_png.extend_from_slice(&1u32.to_be_bytes());
        valid_png.extend_from_slice(&[8, 2, 0, 0, 0]);
        valid_png.extend_from_slice(&[0, 0, 0, 0]); // IHDR CRC placeholder
        valid_png.extend_from_slice(&0u32.to_be_bytes());
        valid_png.extend_from_slice(b"IEND");
        valid_png.extend_from_slice(&[0xAE, 0x42, 0x60, 0x82]);
        assert_eq!(valid_png.len(), 45);
        fs::write(mintpy.join("velocity.png"), &valid_png).unwrap();
        fs::write(mintpy.join("velocity.h5"), b"mock_vel_h5").unwrap();
        fs::write(mintpy.join("temporalCoherence.h5"), b"mock_tcoh_h5").unwrap();
        fs::write(mintpy.join("geo/geo_velocity.tif"), b"II*\0mock_tif").unwrap();

        // Plant invalid/oversized PNG + unsafe/denylisted filenames directly in qc/.
        let mut bad_dim_png = valid_png.clone();
        bad_dim_png[16..20].copy_from_slice(&4096u32.to_be_bytes());
        fs::write(qc.join("huge_plot.png"), &bad_dim_png).unwrap();
        fs::write(qc.join("con.txt"), b"reserved").unwrap();
        fs::write(qc.join("-dash.log"), b"leading_dash").unwrap();
        fs::write(qc.join("raw.slc.txt"), b"compound_deny").unwrap();
        fs::write(qc.join("nested.h5.txt"), b"mid_h5").unwrap();
        fs::write(qc.join("bad space.txt"), b"space").unwrap();

        let mut spec = spec_with(Tops, "S1", "{}");
        spec.zone_w_run_dir = zw.to_string_lossy().into_owned();
        let script_src = render_post_qc_script(
            &spec,
            "isce2_tops_stack",
            &work.to_string_lossy(),
            None,
            Some(&mintpy.to_string_lossy()),
        );
        let script_path = root.join("eostage_post_qc.py");
        fs::write(&script_path, &script_src).unwrap();

        let out = std::process::Command::new("python3")
            .arg(&script_path)
            .output()
            .expect("python3 must run eostage_post_qc.py");
        assert!(
            out.status.success(),
            "post_qc failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );

        let metrics: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(qc.join("qc_metrics.json")).unwrap()).unwrap();
        assert_eq!(
            metrics["skipped_oversized_pngs"],
            serde_json::json!(["huge_plot.png"])
        );

        let manifest: PullbackManifest =
            serde_json::from_str(&fs::read_to_string(qc.join(PULLBACK_MANIFEST_REL_PATH)).unwrap())
                .unwrap();
        let validator = PullbackValidator::new(PullbackPolicy::default());
        validator
            .validate_manifest(&manifest)
            .expect("generated manifest must pass PullbackValidator");
        for entry in &manifest.files {
            validator
                .verify_pulled_file_under_root(&qc, entry)
                .expect("every manifest entry must pass PullbackValidator file verification");
        }
        let names: Vec<&str> = manifest.files.iter().map(|f| f.rel_path.as_str()).collect();
        assert!(names.contains(&"velocity.png"));
        assert!(names.contains(&"geo_velocity.tif"));
        assert!(names.contains(&"velocity.h5"));
        assert!(names.contains(&"temporalCoherence.h5"));
        assert!(manifest
            .files
            .iter()
            .find(|f| f.rel_path == "velocity.h5")
            .is_some_and(|f| f.allow_derived_h5));
        for forbidden in [
            "huge_plot.png",
            "con.txt",
            "-dash.log",
            "raw.slc.txt",
            "nested.h5.txt",
            "bad space.txt",
        ] {
            assert!(
                !names.contains(&forbidden),
                "forbidden '{forbidden}' leaked into manifest"
            );
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn final_p1_1_post_qc_blocks_dir_symlink_escape_and_sets_mintpy_velocity_precisely() {
        use std::os::unix::fs::symlink;

        let root = std::env::temp_dir().join(format!("eostage_final_p1_1_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let outside = root.join("outside_secret");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("geo_velocity.h5"), b"secret_outside_vel").unwrap();

        // Case 1: mintpy/geo is a symlink escaping ZONE_W + only temporalCoherence.h5 is real.
        let zw1 = root.join("run_escape");
        let work1 = zw1.join("work");
        let mintpy1 = work1.join("mintpy");
        let qc1 = zw1.join("qc");
        fs::create_dir_all(&mintpy1).unwrap();
        fs::create_dir_all(&qc1).unwrap();
        symlink(&outside, mintpy1.join("geo")).unwrap();
        fs::write(mintpy1.join("temporalCoherence.h5"), b"real_tcoh").unwrap();
        // Also plant a symlink destination in qc/ to ensure dst symlink is refused.
        let victim = outside.join("victim.h5");
        fs::write(&victim, b"untouched").unwrap();
        symlink(&victim, qc1.join("velocity.h5")).unwrap();
        fs::write(mintpy1.join("velocity.h5"), b"attacker_overwrite").unwrap();

        let mut spec1 = spec_with(Tops, "S1", "{}");
        spec1.zone_w_run_dir = zw1.to_string_lossy().into_owned();
        let script1 = render_post_qc_script(
            &spec1,
            "isce2_tops_stack",
            &work1.to_string_lossy(),
            None,
            Some(&mintpy1.to_string_lossy()),
        );
        let script1_path = root.join("post_qc_escape.py");
        fs::write(&script1_path, &script1).unwrap();
        let out1 = std::process::Command::new("python3")
            .arg(&script1_path)
            .output()
            .expect("python3 should run post_qc_escape.py");
        assert!(
            out1.status.success(),
            "post_qc_escape.py failed: {}",
            String::from_utf8_lossy(&out1.stderr)
        );
        assert!(
            !qc1.join("geo_velocity.h5").exists(),
            "symlinked geo/ directory escape must NOT be copied into qc/"
        );
        assert_eq!(
            fs::read(&victim).unwrap(),
            b"untouched",
            "symlinked destination in qc/ must NOT be overwritten"
        );
        assert_eq!(
            fs::read(qc1.join("temporalCoherence.h5")).unwrap(),
            b"real_tcoh"
        );
        let m1: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(qc1.join("qc_metrics.json")).unwrap())
                .unwrap();
        assert_eq!(
            m1["mintpy_velocity_present"],
            serde_json::json!(false),
            "mintpy_velocity_present must stay false when only temporalCoherence.h5 was copied"
        );

        // Case 2: real geo/geo_velocity.h5 copies atomically (no leftover .tmp) and sets mintpy_velocity=true.
        let zw2 = root.join("run_ok");
        let work2 = zw2.join("work");
        let mintpy2 = work2.join("mintpy");
        let qc2 = zw2.join("qc");
        fs::create_dir_all(mintpy2.join("geo")).unwrap();
        fs::create_dir_all(&qc2).unwrap();
        fs::write(mintpy2.join("geo/geo_velocity.h5"), b"valid_geo_vel").unwrap();

        let mut spec2 = spec_with(Tops, "S1", "{}");
        spec2.zone_w_run_dir = zw2.to_string_lossy().into_owned();
        let script2 = render_post_qc_script(
            &spec2,
            "isce2_tops_stack",
            &work2.to_string_lossy(),
            None,
            Some(&mintpy2.to_string_lossy()),
        );
        let script2_path = root.join("post_qc_ok.py");
        fs::write(&script2_path, &script2).unwrap();
        let out2 = std::process::Command::new("python3")
            .arg(&script2_path)
            .output()
            .expect("python3 should run post_qc_ok.py");
        assert!(
            out2.status.success(),
            "post_qc_ok.py failed: {}",
            String::from_utf8_lossy(&out2.stderr)
        );
        assert_eq!(
            fs::read(qc2.join("geo_velocity.h5")).unwrap(),
            b"valid_geo_vel"
        );
        let leftover_tmp = fs::read_dir(&qc2)
            .unwrap()
            .filter_map(|e| e.ok())
            .any(|e| e.file_name().to_string_lossy().ends_with(".tmp"));
        assert!(!leftover_tmp, "no .tmp file should remain in qc/");
        let m2: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(qc2.join("qc_metrics.json")).unwrap())
                .unwrap();
        assert_eq!(m2["mintpy_velocity_present"], serde_json::json!(true));

        let _ = fs::remove_dir_all(&root);
    }
}
