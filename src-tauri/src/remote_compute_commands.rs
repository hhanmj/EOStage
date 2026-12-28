//! Tauri IPC commands and non-secret SSH profile / SLURM runtime state.

use std::collections::BTreeMap;
use std::fmt::Display;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use insar_agent::adapters::adapter_for_engine;
use insar_agent::compute_target::{ComputeJobState, ComputeTargetKind};
use insar_agent::insar_engine_adapter::{
    AdapterPreflightReport, GeneratedEnginePlan, InsarRemoteEngineKind, InsarStackJobSpec,
    SubmittedJobHandle,
};
use insar_agent::pullback_validator::PullbackManifest;
use insar_agent::remote_job_ledger::{
    now_epoch_ms, RemoteJobLedger, RemoteJobRecord, REMOTE_JOB_LEDGER_FILENAME,
};
use insar_agent::remote_transport::{
    ControlMasterConfig, OpenSshTransport, RemoteTransportExecutor, SshAuthConfig,
    SshConnectionProfile, SshHostKeyPolicy,
};
use insar_agent::slurm_controller::{
    SharedRemoteJobLedger, SharedTokenLocks, SlurmCancelReceipt, SlurmJobController,
    SlurmReconcileResult,
};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, State};

use crate::application::{resolve_app_data_dir, ApplicationServiceState as AppS};
use crate::ifg_manifest::IfgManifestRuntimeState as IfgS;
use crate::insar_assistant_tools::InsarEventEmitter;
use crate::insar_project::{InsarProjectRuntimeState as ProjS, InsarSopRecipeId};
use crate::remote_pullback_bridge::{
    is_safe_id, land_validated_pullback, validate_project_root_dir, RemotePullbackLandReceipt,
};
use crate::ShellError;

type RcS = RemoteComputeRuntimeState;
type Res<T> = Result<T, ShellError>;
pub const REMOTE_PROFILES_FILENAME: &str = "remote_compute_profiles.v1.json";
const RECONCILE_PER_PROFILE_TIMEOUT_SECS: u64 = 8;
const RECONCILE_CONNECT_TIMEOUT_CAP_SECS: u64 = 5;

static STAGING_NONCE: AtomicU64 = AtomicU64::new(1);

pub(crate) fn rc_err(code: &str, detail: impl Into<String>) -> ShellError {
    let mut err = ShellError::with_code(code, "remote_compute.error");
    err.context = Some(detail.into());
    err
}
pub(crate) fn map_e<E: Display>(code: &'static str) -> impl Fn(E) -> ShellError {
    move |e| rc_err(code, e.to_string())
}
pub(crate) fn pb_io(e: impl Display) -> ShellError {
    rc_err("REMOTE_PULLBACK_IO", e.to_string())
}
fn prof_io(e: impl Display) -> ShellError {
    rc_err("REMOTE_PROFILE_IO", e.to_string())
}
fn d_port() -> u16 {
    22
}
fn d_to() -> u64 {
    20
}

/// RAII guard that ensures `RemoteTransportExecutor::close()` is invoked on every
/// normal or error exit so SSH ControlMaster sockets (`/tmp/eo-*`) and mux processes
/// never leak.
pub(crate) struct TransportCloseGuard(pub Arc<dyn RemoteTransportExecutor>);

impl Drop for TransportCloseGuard {
    fn drop(&mut self) {
        let _ = self.0.close();
    }
}

/// RAII guard that removes a unique pullback staging directory on both success and failure.
struct StagingDirGuard(PathBuf);

impl Drop for StagingDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Validates an absolute remote POSIX directory path (Zone R / Zone W root).
pub(crate) fn validate_remote_posix_path(raw: &str, label: &str) -> Res<()> {
    let t = raw.trim();
    if t.is_empty() || t.len() > 512 || !t.starts_with('/') {
        return Err(rc_err(
            "REMOTE_PROFILE_INVALID",
            format!("{label} must be a non-empty absolute POSIX path"),
        ));
    }
    if t.split('/').any(|seg| seg == "..") {
        return Err(rc_err(
            "REMOTE_PROFILE_INVALID",
            format!("{label} must not contain parent traversal segments"),
        ));
    }
    if t.chars().any(|c| {
        c.is_control()
            || c.is_whitespace()
            || matches!(
                c,
                ';' | '|' | '&' | '$' | '`' | '>' | '<' | '\'' | '"' | '\\'
            )
    }) {
        return Err(rc_err(
            "REMOTE_PROFILE_INVALID",
            format!("{label} contains forbidden characters"),
        ));
    }
    Ok(())
}

/// Validates a SLURM partition or account name (`[A-Za-z0-9_.-]+`, no leading `-`).
pub(crate) fn validate_slurm_identifier(raw: &str, label: &str) -> Res<()> {
    let t = raw.trim();
    if t.is_empty()
        || t.len() > 128
        || t.starts_with('-')
        || !t
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
    {
        return Err(rc_err(
            "REMOTE_PROFILE_INVALID",
            format!("{label} must match [A-Za-z0-9_.-]+ and must not start with '-'"),
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoteSshProfileRecord {
    pub profile_id: String,
    pub display_name: String,
    pub host: String,
    #[serde(default = "d_port")]
    pub port: u16,
    pub user: String,
    pub auth: SshAuthConfig,
    #[serde(default)]
    pub host_key_policy: SshHostKeyPolicy,
    pub known_hosts_file: Option<PathBuf>,
    pub proxy_jump: Option<String>,
    pub default_zone_r_root: Option<String>,
    pub default_zone_w_root: Option<String>,
    pub default_partition: Option<String>,
    pub default_account: Option<String>,
    #[serde(default = "d_to")]
    pub connect_timeout_secs: u64,
}

impl RemoteSshProfileRecord {
    pub fn validate(&self) -> Res<()> {
        if let SshAuthConfig::IdentityFile { identity_file, .. } = &self.auth {
            let r = identity_file.to_string_lossy();
            if r.trim().is_empty()
                || r.contains("-----BEGIN")
                || r.contains('\n')
                || r.contains('\r')
                || r.contains("..")
            {
                return Err(rc_err("REMOTE_PROFILE_SECRET_REJECTED", "Path only"));
            }
        }
        self.to_connection_profile()
            .validate()
            .map_err(|e| rc_err("REMOTE_PROFILE_INVALID", e.to_string()))?;
        if let Some(root) = self
            .default_zone_r_root
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            validate_remote_posix_path(root, "default_zone_r_root")?;
        }
        if let Some(root) = self
            .default_zone_w_root
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            validate_remote_posix_path(root, "default_zone_w_root")?;
        }
        if let Some(part) = self
            .default_partition
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            validate_slurm_identifier(part, "default_partition")?;
        }
        if let Some(acct) = self
            .default_account
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            validate_slurm_identifier(acct, "default_account")?;
        }
        Ok(())
    }

    pub fn to_connection_profile(&self) -> SshConnectionProfile {
        SshConnectionProfile {
            profile_id: self.profile_id.clone(),
            display_name: self.display_name.clone(),
            host: self.host.clone(),
            port: self.port,
            user: self.user.clone(),
            auth: self.auth.clone(),
            host_key_policy: self.host_key_policy,
            known_hosts_file: self.known_hosts_file.clone(),
            control_master: ControlMasterConfig::default(),
            connect_timeout_secs: self.connect_timeout_secs,
            proxy_jump: self.proxy_jump.clone(),
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProfileStore {
    schema_version: u32,
    profiles: Vec<RemoteSshProfileRecord>,
}

#[derive(Clone, Default)]
pub struct RemoteComputeRuntimeState {
    io_lock: Arc<Mutex<()>>,
    cancel_flags: Arc<Mutex<Vec<Arc<AtomicBool>>>>,
    ledgers: Arc<Mutex<BTreeMap<PathBuf, SharedRemoteJobLedger>>>,
    in_flight_tokens: SharedTokenLocks,
}

impl RemoteComputeRuntimeState {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn register_cancel_flag(&self) -> Arc<AtomicBool> {
        let f = Arc::new(AtomicBool::new(false));
        let mut g = self.cancel_flags.lock().unwrap_or_else(|e| e.into_inner());
        g.retain(|x| Arc::strong_count(x) > 1);
        g.push(Arc::clone(&f));
        f
    }
    pub fn cancel_all_local_ssh(&self) {
        for f in self
            .cancel_flags
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
        {
            f.store(true, Ordering::Release);
        }
    }
    pub fn ledger_path(d: &Path) -> PathBuf {
        d.join(REMOTE_JOB_LEDGER_FILENAME)
    }

    pub(crate) fn shared_ledger(&self, d: &Path) -> Res<SharedRemoteJobLedger> {
        let path = Self::ledger_path(d);
        let mut guard = self.ledgers.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = guard.get(&path) {
            return Ok(Arc::clone(existing));
        }
        let opened = RemoteJobLedger::open(&path).map_err(map_e("REMOTE_LEDGER_IO"))?;
        let shared = Arc::new(Mutex::new(opened));
        guard.insert(path, Arc::clone(&shared));
        Ok(shared)
    }

    pub(crate) fn shared_token_locks(&self) -> SharedTokenLocks {
        Arc::clone(&self.in_flight_tokens)
    }
}

fn with_profiles<T>(
    rc: &RcS,
    d: &Path,
    f: impl FnOnce(&mut Vec<RemoteSshProfileRecord>) -> Res<(bool, T)>,
) -> Res<T> {
    let _g = rc.io_lock.lock().unwrap_or_else(|e| e.into_inner());
    let path = d.join(REMOTE_PROFILES_FILENAME);
    if fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(rc_err("REMOTE_PROFILE_SYMLINK", "Symlink rejected"));
    }
    let mut store: ProfileStore = if path.exists() {
        serde_json::from_str(&fs::read_to_string(&path).map_err(prof_io)?).map_err(prof_io)?
    } else {
        ProfileStore {
            schema_version: 1,
            profiles: Vec::new(),
        }
    };
    let (dirty, out) = f(&mut store.profiles)?;
    if dirty {
        fs::create_dir_all(d).map_err(prof_io)?;
        let tmp = d.join(format!(
            ".{REMOTE_PROFILES_FILENAME}.tmp.{}",
            std::process::id()
        ));
        fs::write(&tmp, serde_json::to_vec_pretty(&store).map_err(prof_io)?).map_err(prof_io)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        }
        fs::rename(&tmp, &path).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            prof_io(e)
        })?;
    }
    Ok(out)
}

pub fn list_profiles(rc: &RcS, d: &Path) -> Res<Vec<RemoteSshProfileRecord>> {
    with_profiles(rc, d, |l| Ok((false, l.clone())))
}
pub fn get_profile(rc: &RcS, d: &Path, id: &str) -> Res<RemoteSshProfileRecord> {
    list_profiles(rc, d)?
        .into_iter()
        .find(|p| p.profile_id == id)
        .ok_or_else(|| rc_err("REMOTE_PROFILE_NOT_FOUND", format!("Unknown `{id}`")))
}

pub fn delete_profile_in_dir(rc: &RcS, d: &Path, profile_id: &str, force: bool) -> Res<bool> {
    if !force {
        let ledger = rc.shared_ledger(d)?;
        let has_active = ledger
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .has_active_jobs_for_profile(profile_id);
        if has_active {
            return Err(rc_err(
                "ERR_PROFILE_HAS_ACTIVE_JOBS",
                format!(
                    "Profile `{profile_id}` still has active SLURM jobs; cancel them first or pass force=true"
                ),
            ));
        }
    }
    with_profiles(rc, d, |l| {
        let n = l.len();
        l.retain(|p| p.profile_id != profile_id);
        Ok((l.len() != n, l.len() != n))
    })
}

pub(crate) fn open_tx(p: &RemoteSshProfileRecord) -> Res<Arc<dyn RemoteTransportExecutor>> {
    if let SshAuthConfig::IdentityFile { identity_file, .. } = &p.auth {
        if !identity_file.exists() {
            return Err(rc_err(
                "ERR_SSH_KEY_NOT_FOUND",
                format!(
                    "SSH identity file does not exist: {}",
                    identity_file.display()
                ),
            ));
        }
    }
    let tx = OpenSshTransport::new(p.to_connection_profile(), ComputeTargetKind::SlurmHpc)
        .map_err(map_e("REMOTE_SSH_INIT"))?;
    Ok(Arc::new(tx))
}

fn open_tx_short_timeout(p: &RemoteSshProfileRecord) -> Res<Arc<dyn RemoteTransportExecutor>> {
    if let SshAuthConfig::IdentityFile { identity_file, .. } = &p.auth {
        if !identity_file.exists() {
            return Err(rc_err(
                "ERR_SSH_KEY_NOT_FOUND",
                format!(
                    "SSH identity file does not exist: {}",
                    identity_file.display()
                ),
            ));
        }
    }
    let mut conn = p.to_connection_profile();
    conn.connect_timeout_secs = conn
        .connect_timeout_secs
        .clamp(1, RECONCILE_CONNECT_TIMEOUT_CAP_SECS);
    let tx = OpenSshTransport::new(conn, ComputeTargetKind::SlurmHpc)
        .map_err(map_e("REMOTE_SSH_INIT"))?;
    Ok(Arc::new(tx))
}

pub(crate) fn verify_token_profile_binding(
    rc: &RcS,
    d: &Path,
    profile_id: &str,
    token: &str,
) -> Res<()> {
    let ledger = rc.shared_ledger(d)?;
    let guard = ledger.lock().unwrap_or_else(|e| e.into_inner());
    let rec = guard.get(token).ok_or_else(|| {
        rc_err(
            "ERR_JOB_NOT_FOUND",
            format!("No ledger record found for submission `{token}`"),
        )
    })?;
    if rec.profile_id != profile_id {
        return Err(rc_err(
            "ERR_PROFILE_MISMATCH",
            format!(
                "Submission `{token}` belongs to profile `{}`, not selected profile `{profile_id}`",
                rec.profile_id
            ),
        ));
    }
    Ok(())
}

pub(crate) fn open_shared_ctrl(
    rc: &RcS,
    d: &Path,
    p: &RemoteSshProfileRecord,
    tx: Arc<dyn RemoteTransportExecutor>,
) -> Res<SlurmJobController> {
    SlurmJobController::with_shared_state(
        tx,
        rc.shared_ledger(d)?,
        rc.shared_token_locks(),
        p.user.clone(),
    )
    .map_err(map_e("REMOTE_SLURM_INIT"))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemotePreflightResponse {
    pub preflight: AdapterPreflightReport,
    pub plan: GeneratedEnginePlan,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemotePullbackIpcRequest {
    pub spec: InsarStackJobSpec,
    pub handle: SubmittedJobHandle,
    pub project_root: PathBuf,
    pub recipe_id: Option<InsarSopRecipeId>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteJobListResponse {
    pub jobs: Vec<RemoteJobRecord>,
    #[serde(default)]
    pub reconcile_warnings: Vec<String>,
}

pub fn preflight_with_transport(
    spec: &InsarStackJobSpec,
    tx: &dyn RemoteTransportExecutor,
    c: &Arc<AtomicBool>,
) -> Res<RemotePreflightResponse> {
    let a =
        adapter_for_engine(spec.engine).ok_or_else(|| rc_err("REMOTE_ENGINE_UNSUPPORTED", "e"))?;
    let preflight = a
        .preflight(spec, tx, c)
        .map_err(map_e("REMOTE_PREFLIGHT_FAILED"))?;
    let plan = a
        .plan_and_generate_scripts(spec, &preflight)
        .map_err(map_e("REMOTE_PLAN_FAILED"))?;
    Ok(RemotePreflightResponse { preflight, plan })
}

#[allow(clippy::too_many_arguments)]
pub fn submit_with_shared_ledger(
    rc: &RcS,
    d: &Path,
    u: String,
    spec: &InsarStackJobSpec,
    plan: &GeneratedEnginePlan,
    expected_plan_digest_sha256: Option<&str>,
    tx: Arc<dyn RemoteTransportExecutor>,
    c: &Arc<AtomicBool>,
) -> Res<SubmittedJobHandle> {
    if let Some(expected) = expected_plan_digest_sha256
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if plan.plan_digest_sha256.trim() != expected {
            return Err(rc_err(
                "ERR_PLAN_DIGEST_MISMATCH",
                "Computed SLURM plan digest does not match the approved plan digest",
            ));
        }
    }
    let a =
        adapter_for_engine(spec.engine).ok_or_else(|| rc_err("REMOTE_ENGINE_UNSUPPORTED", "e"))?;
    let ctrl = SlurmJobController::with_shared_state(
        Arc::clone(&tx),
        rc.shared_ledger(d)?,
        rc.shared_token_locks(),
        u,
    )
    .map_err(map_e("REMOTE_SLURM_INIT"))?;
    a.submit(spec, plan, tx.as_ref(), &ctrl, c)
        .map_err(map_e("REMOTE_SUBMIT_FAILED"))
}

pub fn verify_pullback_job_in_ledger(
    rc: &RcS,
    d: &Path,
    profile_id: &str,
    job_id: &str,
    run_id: &str,
    fallback_engine: InsarRemoteEngineKind,
) -> Res<(String, SubmittedJobHandle)> {
    let ledger = rc.shared_ledger(d)?;
    let guard = ledger.lock().unwrap_or_else(|e| e.into_inner());
    let rec = match guard.find_for_pullback(profile_id, job_id, run_id) {
        Some(r) => r,
        None => {
            if let Some(other) = guard.list_all().into_iter().find(|r| {
                r.run_id == run_id
                    && (r.slurm_job_id.as_deref() == Some(job_id)
                        || r.client_submission_token == job_id)
            }) {
                return Err(rc_err(
                    "ERR_PROFILE_MISMATCH",
                    format!(
                        "Job `{job_id}` (run `{run_id}`) belongs to profile `{}`, not selected profile `{profile_id}`",
                        other.profile_id
                    ),
                ));
            }
            return Err(rc_err(
                "ERR_JOB_NOT_FOUND",
                format!(
                    "No ledger record found for profile `{profile_id}`, job `{job_id}`, run `{run_id}`"
                ),
            ));
        }
    };
    if rec.state != ComputeJobState::Succeeded {
        return Err(rc_err(
            "ERR_JOB_NOT_SUCCEEDED",
            format!(
                "Remote job `{job_id}` is in state `{:?}`; only succeeded jobs may be pulled back",
                rec.state
            ),
        ));
    }
    let real_slurm_id = rec
        .slurm_job_id
        .clone()
        .unwrap_or_else(|| job_id.to_owned());
    let handle = SubmittedJobHandle {
        engine: fallback_engine,
        project_id: rec.project_id.clone(),
        run_id: rec.run_id.clone(),
        plan_digest_sha256: rec.plan_digest_sha256.clone(),
        client_submission_token: rec.client_submission_token.clone(),
        slurm_job_id: real_slurm_id,
        slurm_job_name: rec.slurm_job_name.clone(),
        dependent_job_ids: rec.dependent_job_ids.clone(),
        zone_w_run_dir: rec.zone_w_run_dir.clone(),
        reused_existing_job: false,
    };
    Ok((rec.client_submission_token.clone(), handle))
}

#[allow(clippy::too_many_arguments)]
fn pullback_with_transport_inner(
    rc: &RcS,
    d: &Path,
    profile_id: &str,
    r: RemotePullbackIpcRequest,
    ifg: &IfgS,
    proj: &ProjS,
    emit: Option<&InsarEventEmitter>,
    make_tx: impl FnOnce() -> Res<Arc<dyn RemoteTransportExecutor>>,
    c: &Arc<AtomicBool>,
) -> Res<RemotePullbackLandReceipt> {
    let rid = r.spec.run_id.trim();
    if !is_safe_id(rid) {
        return Err(rc_err("REMOTE_PULLBACK_INVALID_TOKEN", "Invalid run_id"));
    }
    let canon_project_root = validate_project_root_dir(&r.project_root, true)?;
    let lookup_job_id = if !r.handle.slurm_job_id.trim().is_empty() {
        r.handle.slurm_job_id.trim()
    } else {
        r.handle.client_submission_token.trim()
    };
    let (ledger_token, verified_handle) =
        verify_pullback_job_in_ledger(rc, d, profile_id, lookup_job_id, rid, r.spec.engine)?;

    let nonce = STAGING_NONCE.fetch_add(1, Ordering::Relaxed);
    let stg = d
        .join("remote_pullback_staging")
        .join(format!("{rid}_{}_{nonce}", std::process::id()));
    fs::create_dir_all(&stg).map_err(pb_io)?;
    let _staging_guard = StagingDirGuard(stg.clone());

    let a = adapter_for_engine(r.spec.engine)
        .ok_or_else(|| rc_err("REMOTE_ENGINE_UNSUPPORTED", "e"))?;
    let tx = make_tx()?;
    let _tx_guard = TransportCloseGuard(Arc::clone(&tx));
    let out = a
        .collect_mintpy_compatible_outputs(&verified_handle, &r.spec, tx.as_ref(), &stg, c)
        .map_err(|e| {
            let msg = e.to_string();
            let code = if msg.to_ascii_lowercase().contains("quota")
                || msg.to_ascii_lowercase().contains("exceed")
            {
                "ERR_PULLBACK_QUOTA_EXCEEDED"
            } else {
                "REMOTE_PULLBACK_TRANSFER_FAILED"
            };
            rc_err(code, msg)
        })?;
    let m: PullbackManifest =
        serde_json::from_str(&fs::read_to_string(&out.local_manifest_path).map_err(pb_io)?)
            .map_err(pb_io)?;
    let rec_recipe = r.recipe_id.unwrap_or(InsarSopRecipeId::Sop03Hyp3MintpySbas);
    let res = land_validated_pullback(
        d,
        ifg,
        proj,
        emit,
        &r.spec,
        &verified_handle.slurm_job_id,
        &canon_project_root,
        &out.local_qc_dir,
        &m,
        &out,
        rec_recipe,
    )?;

    let ledger = rc.shared_ledger(d)?;
    let _ = ledger
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .update_record_and_save(&ledger_token, |rec| {
            rec.updated_at_epoch_ms = now_epoch_ms();
            rec.last_reason = Some("pulled_back".to_owned());
        });

    Ok(res)
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn pullback_with_transport(
    rc: &RcS,
    d: &Path,
    profile_id: &str,
    r: RemotePullbackIpcRequest,
    ifg: &IfgS,
    proj: &ProjS,
    emit: Option<&InsarEventEmitter>,
    tx: Arc<dyn RemoteTransportExecutor>,
    c: &Arc<AtomicBool>,
) -> Res<RemotePullbackLandReceipt> {
    pullback_with_transport_inner(rc, d, profile_id, r, ifg, proj, emit, || Ok(tx), c)
}

#[allow(clippy::too_many_arguments)]
pub fn pullback_with_profile(
    rc: &RcS,
    d: &Path,
    p: &RemoteSshProfileRecord,
    r: RemotePullbackIpcRequest,
    ifg: &IfgS,
    proj: &ProjS,
    emit: Option<&InsarEventEmitter>,
    c: &Arc<AtomicBool>,
) -> Res<RemotePullbackLandReceipt> {
    pullback_with_transport_inner(rc, d, &p.profile_id, r, ifg, proj, emit, || open_tx(p), c)
}

pub fn reconcile_active_jobs_with_transport(
    ledger: SharedRemoteJobLedger,
    tokens: SharedTokenLocks,
    pid: &str,
    u: String,
    tx: Arc<dyn RemoteTransportExecutor>,
    c: &Arc<AtomicBool>,
) -> Res<(Vec<RemoteJobRecord>, Vec<String>)> {
    let toks: Vec<_> = ledger
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .list_active()
        .into_iter()
        .filter(|r| r.profile_id == pid)
        .map(|r| r.client_submission_token.clone())
        .collect();
    let mut warnings = Vec::new();
    let ctrl = SlurmJobController::with_shared_state(tx, ledger, tokens, u)
        .map_err(map_e("REMOTE_SLURM_INIT"))?
        .with_cmd_timeout(Duration::from_secs(RECONCILE_PER_PROFILE_TIMEOUT_SECS));
    for t in &toks {
        if let Err(err) = ctrl.poll_and_reconcile(t, c) {
            warnings.push(format!("profile `{pid}` job `{t}` reconcile failed: {err}"));
        }
    }
    let updated = toks
        .into_iter()
        .filter_map(|t| ctrl.get_record(&t))
        .collect();
    Ok((updated, warnings))
}

async fn bg<T: Send + 'static>(f: impl FnOnce() -> Res<T> + Send + 'static) -> Res<T> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(map_e("REMOTE_TASK_JOIN"))?
}

#[tauri::command]
pub async fn remote_compute_profile_list(
    window: tauri::WebviewWindow,
    rc: State<'_, RcS>,
) -> Res<Vec<RemoteSshProfileRecord>> {
    crate::commands::validate_application_window(&window)?;
    let app_handle = window.app_handle().clone();
    let rc_state = rc.inner().clone();
    bg(move || {
        let d = resolve_app_data_dir(&app_handle.state::<AppS>());
        list_profiles(&rc_state, &d)
    })
    .await
}

#[tauri::command]
pub async fn remote_compute_profile_upsert(
    window: tauri::WebviewWindow,
    rc: State<'_, RcS>,
    profile: RemoteSshProfileRecord,
) -> Res<RemoteSshProfileRecord> {
    crate::commands::validate_application_window(&window)?;
    profile.validate()?;
    let app_handle = window.app_handle().clone();
    let rc_state = rc.inner().clone();
    bg(move || {
        let d = resolve_app_data_dir(&app_handle.state::<AppS>());
        with_profiles(&rc_state, &d, |l| {
            l.retain(|p| p.profile_id != profile.profile_id);
            l.push(profile.clone());
            l.sort_by(|x, y| x.profile_id.cmp(&y.profile_id));
            Ok((true, profile))
        })
    })
    .await
}

#[tauri::command]
pub async fn remote_compute_profile_delete(
    window: tauri::WebviewWindow,
    rc: State<'_, RcS>,
    profile_id: String,
    force: Option<bool>,
) -> Res<bool> {
    crate::commands::validate_application_window(&window)?;
    let app_handle = window.app_handle().clone();
    let rc_state = rc.inner().clone();
    let force_delete = force.unwrap_or(false);
    bg(move || {
        let d = resolve_app_data_dir(&app_handle.state::<AppS>());
        delete_profile_in_dir(&rc_state, &d, &profile_id, force_delete)
    })
    .await
}

#[tauri::command]
pub async fn remote_compute_preflight(
    window: tauri::WebviewWindow,
    rc: State<'_, RcS>,
    spec: InsarStackJobSpec,
) -> Res<RemotePreflightResponse> {
    crate::commands::validate_application_window(&window)?;
    let app_handle = window.app_handle().clone();
    let rc_state = rc.inner().clone();
    bg(move || {
        let d = resolve_app_data_dir(&app_handle.state::<AppS>());
        let p = get_profile(&rc_state, &d, &spec.target_profile_id)?;
        let c = rc_state.register_cancel_flag();
        let tx = open_tx(&p)?;
        let _guard = TransportCloseGuard(Arc::clone(&tx));
        preflight_with_transport(&spec, tx.as_ref(), &c)
    })
    .await
}

#[tauri::command]
pub async fn remote_compute_submit(
    window: tauri::WebviewWindow,
    rc: State<'_, RcS>,
    spec: InsarStackJobSpec,
    plan: GeneratedEnginePlan,
    expected_plan_digest_sha256: Option<String>,
) -> Res<SubmittedJobHandle> {
    crate::commands::validate_application_window(&window)?;
    let app_handle = window.app_handle().clone();
    let rc_state = rc.inner().clone();
    bg(move || {
        let d = resolve_app_data_dir(&app_handle.state::<AppS>());
        let p = get_profile(&rc_state, &d, &spec.target_profile_id)?;
        let c = rc_state.register_cancel_flag();
        let tx = open_tx(&p)?;
        let _guard = TransportCloseGuard(Arc::clone(&tx));
        submit_with_shared_ledger(
            &rc_state,
            &d,
            p.user.clone(),
            &spec,
            &plan,
            expected_plan_digest_sha256.as_deref(),
            tx,
            &c,
        )
    })
    .await
}

#[tauri::command]
pub async fn remote_compute_poll(
    window: tauri::WebviewWindow,
    rc: State<'_, RcS>,
    profile_id: String,
    client_submission_token: String,
) -> Res<SlurmReconcileResult> {
    crate::commands::validate_application_window(&window)?;
    let app_handle = window.app_handle().clone();
    let rc_state = rc.inner().clone();
    bg(move || {
        let d = resolve_app_data_dir(&app_handle.state::<AppS>());
        let p = get_profile(&rc_state, &d, &profile_id)?;
        verify_token_profile_binding(&rc_state, &d, &p.profile_id, &client_submission_token)?;
        let c = rc_state.register_cancel_flag();
        let tx = open_tx(&p)?;
        let _guard = TransportCloseGuard(Arc::clone(&tx));
        open_shared_ctrl(&rc_state, &d, &p, tx)?
            .poll_and_reconcile(&client_submission_token, &c)
            .map_err(map_e("REMOTE_POLL_FAILED"))
    })
    .await
}

#[tauri::command]
pub async fn remote_compute_cancel(
    window: tauri::WebviewWindow,
    rc: State<'_, RcS>,
    profile_id: String,
    client_submission_token: String,
) -> Res<SlurmCancelReceipt> {
    crate::commands::validate_application_window(&window)?;
    let app_handle = window.app_handle().clone();
    let rc_state = rc.inner().clone();
    bg(move || {
        let d = resolve_app_data_dir(&app_handle.state::<AppS>());
        let p = get_profile(&rc_state, &d, &profile_id)?;
        verify_token_profile_binding(&rc_state, &d, &p.profile_id, &client_submission_token)?;
        let c = rc_state.register_cancel_flag();
        let tx = open_tx(&p)?;
        let _guard = TransportCloseGuard(Arc::clone(&tx));
        open_shared_ctrl(&rc_state, &d, &p, tx)?
            .cancel(&client_submission_token, &c)
            .map_err(map_e("REMOTE_CANCEL_FAILED"))
    })
    .await
}

#[tauri::command]
pub async fn remote_compute_pullback(
    window: tauri::WebviewWindow,
    app: AppHandle,
    rc: State<'_, RcS>,
    ifg: State<'_, IfgS>,
    proj: State<'_, ProjS>,
    request: RemotePullbackIpcRequest,
) -> Res<RemotePullbackLandReceipt> {
    crate::commands::validate_application_window(&window)?;
    let app_handle = window.app_handle().clone();
    let rc_state = rc.inner().clone();
    let (ic, pc) = (ifg.inner().clone(), proj.inner().clone());
    let emit: InsarEventEmitter = Arc::new(move |ev, pl| crate::emit_host_event(&app, ev, pl));
    bg(move || {
        let d = resolve_app_data_dir(&app_handle.state::<AppS>());
        let p = get_profile(&rc_state, &d, &request.spec.target_profile_id)?;
        let c = rc_state.register_cancel_flag();
        pullback_with_profile(&rc_state, &d, &p, request, &ic, &pc, Some(&emit), &c)
    })
    .await
}

#[tauri::command]
pub async fn remote_compute_list_jobs(
    window: tauri::WebviewWindow,
    rc: State<'_, RcS>,
    reconcile_active: Option<bool>,
    profile_id: Option<String>,
) -> Res<RemoteJobListResponse> {
    crate::commands::validate_application_window(&window)?;
    let app_handle = window.app_handle().clone();
    let rc_state = rc.inner().clone();
    bg(move || {
        let d = resolve_app_data_dir(&app_handle.state::<AppS>());
        let profiles = list_profiles(&rc_state, &d)?;
        let c = rc_state.register_cancel_flag();
        let shared_ledger = rc_state.shared_ledger(&d)?;
        let mut reconcile_warnings = Vec::new();
        if reconcile_active.unwrap_or(false) {
            for p in profiles
                .into_iter()
                .filter(|p| profile_id.as_deref().is_none_or(|id| id == p.profile_id))
            {
                let has_active = shared_ledger
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .has_active_jobs_for_profile(&p.profile_id);
                if !has_active {
                    continue;
                }
                match open_tx_short_timeout(&p) {
                    Ok(tx) => {
                        let _guard = TransportCloseGuard(Arc::clone(&tx));
                        match reconcile_active_jobs_with_transport(
                            Arc::clone(&shared_ledger),
                            rc_state.shared_token_locks(),
                            &p.profile_id,
                            p.user.clone(),
                            tx,
                            &c,
                        ) {
                            Ok((_, warnings)) => reconcile_warnings.extend(warnings),
                            Err(err) => reconcile_warnings.push(format!(
                                "profile `{}` reconcile error: {}",
                                p.profile_id,
                                err.context.unwrap_or(err.code)
                            )),
                        }
                    }
                    Err(err) => reconcile_warnings.push(format!(
                        "profile `{}` SSH init failed: {}",
                        p.profile_id,
                        err.context.unwrap_or(err.code)
                    )),
                }
            }
        }
        let jobs = shared_ledger
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .list_all()
            .into_iter()
            .filter(|x| profile_id.as_deref().is_none_or(|id| id == x.profile_id))
            .cloned()
            .collect();
        Ok(RemoteJobListResponse {
            jobs,
            reconcile_warnings,
        })
    })
    .await
}

pub fn engine_kind_from_str(raw: &str) -> Res<InsarRemoteEngineKind> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "isce2" | "isce2_tops_stack" => Ok(InsarRemoteEngineKind::Isce2TopsStack),
        "isce2_alos" | "isce2_alos_stack" => Ok(InsarRemoteEngineKind::Isce2AlosStack),
        "gamma" | "gamma_commercial" => Ok(InsarRemoteEngineKind::GammaCommercial),
        "isce3" | "isce3_compass_nisar" => Ok(InsarRemoteEngineKind::Isce3CompassNisar),
        "dolphin" | "opera_dolphin" => Ok(InsarRemoteEngineKind::OperaDolphin),
        o => Err(rc_err(
            "REMOTE_ENGINE_UNSUPPORTED",
            format!("Unsupported `{o}`"),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use insar_agent::compute_target::ComputeJobState;
    use insar_agent::remote_transport::{MockSshTransport, RemoteCommandOutput};

    #[test]
    fn profile_rejects_secret_fields_inline_pem_and_injection() {
        for k in ["password", "private_key", "passphrase"] {
            let s = format!(
                r#"{{"profile_id":"h1","display_name":"H","host":"hpc.edu","user":"u","auth":{{"mode":"ssh_agent"}},"{k}":"x"}}"#
            );
            assert!(serde_json::from_str::<RemoteSshProfileRecord>(&s).is_err());
        }
        let mut pem: RemoteSshProfileRecord = serde_json::from_str(
            r#"{"profile_id":"h1","display_name":"H","host":"hpc.edu","user":"u","auth":{"mode":"ssh_agent"}}"#,
        )
        .unwrap();
        pem.auth = SshAuthConfig::IdentityFile {
            identity_file: PathBuf::from("-----BEGIN OPENSSH PRIVATE KEY-----\nA"),
            identities_only: true,
        };
        assert_eq!(
            pem.validate().unwrap_err().code,
            "REMOTE_PROFILE_SECRET_REJECTED"
        );

        let mut bad_host: RemoteSshProfileRecord = serde_json::from_str(
            r#"{"profile_id":"h1","display_name":"H","host":"127.0.0.1","user":"u","auth":{"mode":"ssh_agent"}}"#,
        )
        .unwrap();
        assert_eq!(
            bad_host.validate().unwrap_err().code,
            "REMOTE_PROFILE_INVALID"
        );
        bad_host.host = "hpc.edu".to_owned();
        bad_host.default_zone_r_root = Some("/data;rm -rf /".to_owned());
        assert_eq!(
            bad_host.validate().unwrap_err().code,
            "REMOTE_PROFILE_INVALID"
        );
        bad_host.default_zone_r_root = Some("/data/slc".to_owned());
        bad_host.default_partition = Some("--export=ALL".to_owned());
        assert_eq!(
            bad_host.validate().unwrap_err().code,
            "REMOTE_PROFILE_INVALID"
        );
        bad_host.default_partition = Some("gpu-a100".to_owned());
        bad_host.default_account = Some("geo_team.01".to_owned());
        assert!(bad_host.validate().is_ok());
    }

    #[test]
    fn profile_delete_blocks_when_active_jobs_exist_and_allows_force() {
        let tmp = std::env::temp_dir().join(format!("eostage_rc_del_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let rc = RcS::new();
        let profile: RemoteSshProfileRecord = serde_json::from_str(
            r#"{"profile_id":"hpc1","display_name":"HPC","host":"hpc.edu","user":"u","auth":{"mode":"ssh_agent"}}"#,
        )
        .unwrap();
        with_profiles(&rc, &tmp, |l| {
            l.push(profile.clone());
            Ok((true, ()))
        })
        .unwrap();

        let tok = RemoteJobLedger::compute_submission_token("proj1", "run1", "deadbeef");
        let rec: RemoteJobRecord = serde_json::from_str(&format!(
            r#"{{"client_submission_token":"{tok}","project_id":"proj1","run_id":"run1","profile_id":"hpc1","plan_digest_sha256":"deadbeef","slurm_job_name":"eostage_{}","slurm_job_id":"424242","dependent_job_ids":[],"zone_w_run_dir":"/scratch/u/run1","state":"running","created_at_epoch_ms":1000,"updated_at_epoch_ms":1000,"reconnect_history":[]}}"#,
            &tok[..12]
        ))
        .unwrap();
        rc.shared_ledger(&tmp)
            .unwrap()
            .lock()
            .unwrap()
            .upsert_and_save(rec)
            .unwrap();

        assert_eq!(
            delete_profile_in_dir(&rc, &tmp, "hpc1", false)
                .unwrap_err()
                .code,
            "ERR_PROFILE_HAS_ACTIVE_JOBS"
        );
        assert!(delete_profile_in_dir(&rc, &tmp, "hpc1", true).unwrap());
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn pullback_requires_succeeded_ledger_record() {
        let tmp = std::env::temp_dir().join(format!("eostage_rc_pb_chk_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let rc = RcS::new();
        assert_eq!(
            verify_pullback_job_in_ledger(
                &rc,
                &tmp,
                "hpc1",
                "999999",
                "run1",
                InsarRemoteEngineKind::Isce2TopsStack
            )
            .unwrap_err()
            .code,
            "ERR_JOB_NOT_FOUND"
        );
        let tok = RemoteJobLedger::compute_submission_token("proj1", "run1", "deadbeef");
        let mut rec: RemoteJobRecord = serde_json::from_str(&format!(
            r#"{{"client_submission_token":"{tok}","project_id":"proj1","run_id":"run1","profile_id":"hpc1","plan_digest_sha256":"deadbeef","slurm_job_name":"eostage_{}","slurm_job_id":"424242","dependent_job_ids":[],"zone_w_run_dir":"/scratch/u/run1","state":"running","created_at_epoch_ms":1000,"updated_at_epoch_ms":1000,"reconnect_history":[]}}"#,
            &tok[..12]
        ))
        .unwrap();
        rc.shared_ledger(&tmp)
            .unwrap()
            .lock()
            .unwrap()
            .upsert_and_save(rec.clone())
            .unwrap();
        assert_eq!(
            verify_pullback_job_in_ledger(
                &rc,
                &tmp,
                "hpc1",
                "424242",
                "run1",
                InsarRemoteEngineKind::Isce2TopsStack
            )
            .unwrap_err()
            .code,
            "ERR_JOB_NOT_SUCCEEDED"
        );
        rec.state = ComputeJobState::Succeeded;
        rc.shared_ledger(&tmp)
            .unwrap()
            .lock()
            .unwrap()
            .upsert_and_save(rec)
            .unwrap();
        let (returned_tok, handle) = verify_pullback_job_in_ledger(
            &rc,
            &tmp,
            "hpc1",
            "424242",
            "run1",
            InsarRemoteEngineKind::Isce2TopsStack,
        )
        .unwrap();
        assert_eq!(returned_tok, tok);
        assert_eq!(handle.slurm_job_id, "424242");
        assert_eq!(handle.zone_w_run_dir, "/scratch/u/run1");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn restart_reconcile_recovers_inflight_slurm_job() {
        let tmp = std::env::temp_dir().join(format!("eostage_rc_rec_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let rc = RcS::new();
        let tok = RemoteJobLedger::compute_submission_token("proj1", "run1", "deadbeef");
        let rec: RemoteJobRecord = serde_json::from_str(&format!(
            r#"{{"client_submission_token":"{tok}","project_id":"proj1","run_id":"run1","profile_id":"hpc1","plan_digest_sha256":"deadbeef","slurm_job_name":"eostage_{}","slurm_job_id":"424242","dependent_job_ids":[],"zone_w_run_dir":"/scratch/u/run1","state":"queued","created_at_epoch_ms":1000,"updated_at_epoch_ms":1000,"reconnect_history":[]}}"#,
            &tok[..12]
        ))
        .unwrap();
        rc.shared_ledger(&tmp)
            .unwrap()
            .lock()
            .unwrap()
            .upsert_and_save(rec)
            .unwrap();
        let mock = Arc::new(MockSshTransport::new("hpc1", ComputeTargetKind::SlurmHpc));
        mock.push_exec_result(Ok(RemoteCommandOutput {
            exit_code: 0,
            stdout: "424242|RUNNING|None\n".into(),
            stderr: String::new(),
            duration_ms: 5,
            transport_used: ComputeTargetKind::SlurmHpc,
        }));
        let (reconciled, warnings) = reconcile_active_jobs_with_transport(
            rc.shared_ledger(&tmp).unwrap(),
            rc.shared_token_locks(),
            "hpc1",
            "u".into(),
            mock,
            &Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        assert!(warnings.is_empty());
        assert_eq!(reconciled.len(), 1);
        assert_eq!(reconciled[0].state, ComputeJobState::Running);
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn pullback_with_transport_lands_manifest_and_cleans_staging_dir() {
        use sha2::{Digest, Sha256};

        let sha256_hex = |bytes: &[u8]| -> String {
            let mut h = Sha256::new();
            h.update(bytes);
            format!("{:x}", h.finalize())
        };

        let tmp = std::env::temp_dir().join(format!("eostage_rc_pb_e2e_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let app_data = tmp.join("app_data");
        let project_root = tmp.join("project");
        fs::create_dir_all(&app_data).unwrap();
        fs::create_dir_all(&project_root).unwrap();

        let rc = RcS::new();
        let ifg = IfgS::new();
        let proj = ProjS::new();
        let created = crate::insar_project::create_project(
            &proj,
            &app_data,
            &crate::insar_project::InsarProjectCreateRequest {
                name: "Pullback E2E".to_owned(),
                root_dir: project_root.to_string_lossy().to_string(),
                active_recipe_id: Some(InsarSopRecipeId::Sop03Hyp3MintpySbas),
                active_l2_engine: Some(crate::insar_project::InsarL2EngineKind::RemoteSshSlurm),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                aoi_summary: None,
            },
        )
        .unwrap();

        let zone_w = "/gpfs/scratch/u/run_pb_e2e";
        let tok = RemoteJobLedger::compute_submission_token(
            &created.project_id,
            "run_pb_e2e",
            "deadbeef",
        );
        let rec: RemoteJobRecord = serde_json::from_str(&format!(
            r#"{{"client_submission_token":"{tok}","project_id":"{}","run_id":"run_pb_e2e","profile_id":"hpc1","plan_digest_sha256":"deadbeef","slurm_job_name":"eostage_{}","slurm_job_id":"777001","dependent_job_ids":[],"zone_w_run_dir":"{zone_w}","state":"succeeded","created_at_epoch_ms":1000,"updated_at_epoch_ms":1000,"reconnect_history":[]}}"#,
            created.project_id,
            &tok[..12]
        ))
        .unwrap();
        rc.shared_ledger(&app_data)
            .unwrap()
            .lock()
            .unwrap()
            .upsert_and_save(rec)
            .unwrap();

        let qc_metrics_bytes = br#"{"schema_version":1,"run_id":"run_pb_e2e","engine":"isce2_tops_stack","sensor":"sentinel-1","unw_count":2,"cor_count":2,"mintpy_velocity_ready":true}"#;
        let vel_bytes = b"MOCK_GEO_VELOCITY_H5_PAYLOAD";
        let manifest_json = serde_json::json!({
            "schema_version": 1,
            "run_id": "run_pb_e2e",
            "files": [
                {
                    "rel_path": "qc_metrics.json",
                    "byte_size": qc_metrics_bytes.len(),
                    "sha256": sha256_hex(qc_metrics_bytes),
                    "is_quicklook_png": false,
                    "allow_derived_h5": false
                },
                {
                    "rel_path": "geo_velocity.h5",
                    "byte_size": vel_bytes.len(),
                    "sha256": sha256_hex(vel_bytes),
                    "is_quicklook_png": false,
                    "allow_derived_h5": true
                }
            ]
        });

        let mock = Arc::new(MockSshTransport::new("hpc1", ComputeTargetKind::SlurmHpc));
        mock.seed_remote_file(
            format!("{zone_w}/qc/pullback_manifest.v1.json"),
            serde_json::to_vec(&manifest_json).unwrap(),
        );
        mock.seed_remote_file(
            format!("{zone_w}/qc/qc_metrics.json"),
            qc_metrics_bytes.to_vec(),
        );
        mock.seed_remote_file(format!("{zone_w}/qc/geo_velocity.h5"), vel_bytes.to_vec());

        let spec: InsarStackJobSpec = serde_json::from_value(serde_json::json!({
            "engine": "isce2_tops_stack",
            "project_id": created.project_id,
            "run_id": "run_pb_e2e",
            "sensor": "sentinel-1",
            "aoi_bbox_snwe": [24.8, 25.2, 121.3, 121.7],
            "target_profile_id": "hpc1",
            "zone_r_slc_dir": "/gpfs/raw/slc",
            "zone_r_dem_path": "/gpfs/raw/dem.wgs84",
            "zone_w_run_dir": zone_w,
            "slurm_partition": "cpu",
            "slurm_account": null,
            "cpus_per_task": 8,
            "mem_gb": 32,
            "gpus": 0,
            "walltime_hours": 4,
            "max_pullback_bytes": 268435456,
            "engine_params": {}
        }))
        .unwrap();
        let handle = SubmittedJobHandle {
            engine: spec.engine,
            project_id: spec.project_id.clone(),
            run_id: spec.run_id.clone(),
            client_submission_token: tok,
            slurm_job_id: "777001".to_owned(),
            slurm_job_name: "eostage_pb".to_owned(),
            dependent_job_ids: vec![],
            plan_digest_sha256: "deadbeef".to_owned(),
            zone_w_run_dir: zone_w.to_owned(),
            reused_existing_job: false,
        };
        let req = RemotePullbackIpcRequest {
            spec,
            handle,
            project_root: project_root.clone(),
            recipe_id: Some(InsarSopRecipeId::Sop03Hyp3MintpySbas),
        };

        let receipt = pullback_with_transport(
            &rc,
            &app_data,
            "hpc1",
            req,
            &ifg,
            &proj,
            None,
            mock,
            &Arc::new(AtomicBool::new(false)),
        )
        .expect("pullback_with_transport must land qc/manifest.json and geo_velocity.h5");

        assert!(receipt.project_updated);
        assert!(receipt.manifest_registered);
        assert!(receipt.qc_summary_path.is_file());
        let vel_landed = receipt
            .direct_velocity_h5_path
            .as_ref()
            .expect("geo_velocity.h5 must be landed");
        assert!(vel_landed.is_file());
        assert_eq!(fs::read(vel_landed).unwrap(), vel_bytes);

        // Verify StagingDirGuard cleaned up the temporary staging subdirectory.
        let staging_root = app_data.join("remote_pullback_staging");
        if staging_root.is_dir() {
            assert_eq!(
                fs::read_dir(&staging_root).unwrap().count(),
                0,
                "StagingDirGuard must remove temporary staging directory"
            );
        }
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn rejects_cross_profile_poll_cancel_and_pullback_without_mutating_ledger() {
        let tmp = std::env::temp_dir().join(format!("eostage_rc_prof_bind_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let rc = RcS::new();
        let profile_b: RemoteSshProfileRecord = serde_json::from_str(
            r#"{"profile_id":"profile-b","display_name":"Cluster B","host":"hpc-b.edu","user":"ub","auth":{"mode":"ssh_agent"}}"#, 
        )
        .unwrap();
        let tok = RemoteJobLedger::compute_submission_token("proj1", "run1", "deadbeef");
        let rec: RemoteJobRecord = serde_json::from_str(&format!(
            r#"{{"client_submission_token":"{tok}","project_id":"proj1","run_id":"run1","profile_id":"profile-a","plan_digest_sha256":"deadbeef","slurm_job_name":"eostage_{}","slurm_job_id":"555001","dependent_job_ids":[],"zone_w_run_dir":"/scratch/ua/run1","state":"running","created_at_epoch_ms":1000,"updated_at_epoch_ms":1000,"reconnect_history":[]}}"#,
            &tok[..12]
        ))
        .unwrap();
        rc.shared_ledger(&tmp)
            .unwrap()
            .lock()
            .unwrap()
            .upsert_and_save(rec.clone())
            .unwrap();

        // Pre-transport binding rejects profile-b targeting profile-a's token.
        assert_eq!(
            verify_token_profile_binding(&rc, &tmp, "profile-b", &tok)
                .unwrap_err()
                .code,
            "ERR_PROFILE_MISMATCH"
        );
        assert!(verify_token_profile_binding(&rc, &tmp, "profile-a", &tok).is_ok());

        // Controller-level defense-in-depth also rejects poll and cancel on profile-b.
        let mock_b = Arc::new(MockSshTransport::new(
            "profile-b",
            ComputeTargetKind::SlurmHpc,
        ));
        let ctrl_b = open_shared_ctrl(&rc, &tmp, &profile_b, mock_b.clone()).unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        assert!(ctrl_b.poll_and_reconcile(&tok, &cancel).is_err());
        assert!(ctrl_b.cancel(&tok, &cancel).is_err());
        assert!(mock_b.recorded_calls().is_empty());

        // Pullback lookup also rejects profile-b targeting profile-a's submission.
        assert_eq!(
            verify_pullback_job_in_ledger(
                &rc,
                &tmp,
                "profile-b",
                "555001",
                "run1",
                InsarRemoteEngineKind::Isce2TopsStack
            )
            .unwrap_err()
            .code,
            "ERR_PROFILE_MISMATCH"
        );

        // Verify profile-a's ledger record was never mutated.
        let after = rc
            .shared_ledger(&tmp)
            .unwrap()
            .lock()
            .unwrap()
            .get(&tok)
            .cloned()
            .expect("profile-a record must still exist");
        assert_eq!(after.profile_id, "profile-a");
        assert_eq!(after.state, ComputeJobState::Running);
        assert_eq!(after.updated_at_epoch_ms, 1000);
        let _ = fs::remove_dir_all(&tmp);
    }
}
