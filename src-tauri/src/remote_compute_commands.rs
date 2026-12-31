//! Tauri IPC commands and non-secret SSH profile / SLURM runtime state.

use std::collections::BTreeMap;
use std::fmt::Display;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use insar_agent::adapters::adapter_for_engine;
use insar_agent::adapters::isce3::{
    parse_local_wsl2_exit_status, Isce3Adapter, LocalWsl2ExecutionRunner,
};
use insar_agent::compute_target::{ComputeJobState, ComputeTargetKind, LocalWsl2Target};
use insar_agent::insar_engine_adapter::{
    verify_engine_plan_digest, AdapterPreflightReport, GeneratedEnginePlan, InsarEngineAdapter,
    InsarRemoteEngineKind, InsarStackJobSpec, SubmittedJobHandle,
};
use insar_agent::pullback_validator::PullbackManifest;
use insar_agent::remote_job_ledger::{
    now_epoch_ms, RemoteJobLedger, RemoteJobRecord, REMOTE_JOB_LEDGER_FILENAME,
};
use insar_agent::remote_transport::{
    AllowedRemoteCommand, ControlMasterConfig, OpenSshTransport, RemoteTransportExecutor,
    SshAuthConfig, SshConnectionProfile, SshHostKeyPolicy,
};
use insar_agent::slurm_controller::{
    ReconcileSource, SharedRemoteJobLedger, SharedTokenLocks, SlurmCancelReceipt,
    SlurmJobController, SlurmReconcileResult,
};
use insar_agent::wsl2_transport::Wsl2LocalTransport;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, State};

use crate::application::{resolve_app_data_dir, ApplicationServiceState as AppS};
use crate::ifg_manifest::IfgManifestRuntimeState as IfgS;
use crate::insar_assistant_tools::InsarEventEmitter;
use crate::insar_project::{InsarProjectRuntimeState as ProjS, InsarSopRecipeId};
use crate::remote_pullback_bridge::{
    is_safe_id, land_validated_pullback, validate_project_root_dir, RemotePullbackLandReceipt,
};
use crate::wsl2_bootstrap::{
    cancel_run, launch_staged_wsl2_plan, preflight_wsl2, redact_secrets_for_error,
    validate_eostage_managed_distro_name, Wsl2BootstrapPreflightReport, Wsl2BootstrapRuntimeState,
    Wsl2CancelRequest, Wsl2PreflightRequest,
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
fn d_target_kind() -> ComputeTargetKind {
    ComputeTargetKind::SlurmHpc
}
fn d_ssh_auth() -> SshAuthConfig {
    SshAuthConfig::SshAgent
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
    #[serde(default = "d_target_kind")]
    pub target_kind: ComputeTargetKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wsl2_target: Option<LocalWsl2Target>,
    #[serde(default)]
    pub host: String,
    #[serde(default = "d_port")]
    pub port: u16,
    #[serde(default)]
    pub user: String,
    #[serde(default = "d_ssh_auth")]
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
    pub fn is_local_wsl2(&self) -> bool {
        self.target_kind == ComputeTargetKind::LocalWsl2
    }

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
        if self.is_local_wsl2() {
            if self.profile_id.trim().is_empty()
                || self.profile_id.len() > 64
                || self.profile_id.starts_with('-')
                || !self
                    .profile_id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
            {
                return Err(rc_err(
                    "REMOTE_PROFILE_INVALID",
                    "LocalWsl2 profile_id must match [A-Za-z0-9._-]{1,64} without leading '-'",
                ));
            }
            let target = self.wsl2_target.as_ref().ok_or_else(|| {
                rc_err(
                    "REMOTE_PROFILE_INVALID",
                    "LocalWsl2 profile requires wsl2_target configuration",
                )
            })?;
            target
                .validate()
                .map_err(|e| rc_err("REMOTE_PROFILE_INVALID", e.to_string()))?;
            validate_eostage_managed_distro_name(&target.distro_name)
                .map_err(|e| rc_err(e.code(), redact_secrets_for_error(&e.to_string())))?;
        } else {
            self.to_connection_profile()
                .validate()
                .map_err(|e| rc_err("REMOTE_PROFILE_INVALID", e.to_string()))?;
        }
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

    pub(crate) fn token_mutex(&self, token: &str) -> Arc<Mutex<()>> {
        let mut map = self
            .in_flight_tokens
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        map.entry(token.to_owned())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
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
    if p.is_local_wsl2() {
        let target = p.wsl2_target.as_ref().ok_or_else(|| {
            rc_err(
                "REMOTE_PROFILE_INVALID",
                "LocalWsl2 profile is missing wsl2_target",
            )
        })?;
        let tx = Wsl2LocalTransport::from_target(target).map_err(map_e("WSL2_TRANSPORT_INIT"))?;
        return Ok(Arc::new(tx));
    }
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
    if p.is_local_wsl2() {
        return open_tx(p);
    }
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
    if p.is_local_wsl2() || tx.target_kind() == ComputeTargetKind::LocalWsl2 {
        return Err(rc_err(
            "LOCAL_WSL2_REQUIRES_WSL2_RUNNER",
            "LocalWsl2 targets do not use SlurmJobController; use the LocalWsl2 execution runner",
        ));
    }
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
    if tx.target_kind() == ComputeTargetKind::LocalWsl2 {
        return Err(rc_err(
            "LOCAL_WSL2_REQUIRES_WSL2_RUNNER",
            "LocalWsl2 targets must use preflight_with_profile_and_transport, not SLURM preflight_with_transport",
        ));
    }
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

pub(crate) fn check_wsl2_bootstrap_preflight_report(
    report: &Wsl2BootstrapPreflightReport,
) -> Res<()> {
    if report.available {
        return Ok(());
    }
    let detail = if report.blockers.is_empty() {
        "LocalWsl2 bootstrap preflight blocked".to_owned()
    } else {
        report.blockers.join("; ")
    };
    let code = if detail.contains("WSL2_SANDBOX_UNAVAILABLE") {
        "WSL2_SANDBOX_UNAVAILABLE"
    } else if detail.contains("WSL2_INTEROP_NOT_HARDENED") {
        "WSL2_INTEROP_NOT_HARDENED"
    } else {
        "REMOTE_PREFLIGHT_FAILED"
    };
    Err(rc_err(code, redact_secrets_for_error(&detail)))
}

fn enforce_live_wsl2_bootstrap_preflight(distro_name: &str, c: &Arc<AtomicBool>) -> Res<()> {
    let report = preflight_wsl2(
        &Wsl2PreflightRequest {
            distro_name: Some(distro_name.to_owned()),
            allow_unconfined_fallback: false,
        },
        c,
    )
    .map_err(|e| rc_err(e.code(), redact_secrets_for_error(&e.to_string())))?;
    check_wsl2_bootstrap_preflight_report(&report)
}

pub fn preflight_with_profile_and_transport(
    profile: &RemoteSshProfileRecord,
    spec: &InsarStackJobSpec,
    tx: &dyn RemoteTransportExecutor,
    c: &Arc<AtomicBool>,
    enforce_live_bootstrap_gate: bool,
) -> Res<RemotePreflightResponse> {
    if profile.is_local_wsl2() {
        if spec.engine != InsarRemoteEngineKind::Isce3CompassNisar {
            return Err(rc_err(
                "REMOTE_ENGINE_UNSUPPORTED",
                "LocalWsl2 target currently supports Isce3CompassNisar engine workflows",
            ));
        }
        let target = profile.wsl2_target.as_ref().ok_or_else(|| {
            rc_err(
                "REMOTE_PROFILE_INVALID",
                "LocalWsl2 profile is missing wsl2_target",
            )
        })?;
        validate_eostage_managed_distro_name(&target.distro_name)
            .map_err(|e| rc_err(e.code(), redact_secrets_for_error(&e.to_string())))?;
        if enforce_live_bootstrap_gate && cfg!(target_os = "windows") {
            enforce_live_wsl2_bootstrap_preflight(&target.distro_name, c)?;
        }
        let ad = Isce3Adapter::new();
        let preflight = ad
            .preflight(spec, tx, c)
            .map_err(map_e("REMOTE_PREFLIGHT_FAILED"))?;
        let wsl2_plan = ad
            .plan_for_wsl2(spec, target, &preflight)
            .map_err(map_e("REMOTE_PLAN_FAILED"))?;
        return Ok(RemotePreflightResponse {
            preflight,
            plan: wsl2_plan.engine_plan,
        });
    }
    preflight_with_transport(spec, tx, c)
}

#[allow(clippy::too_many_arguments)]
pub fn stage_and_record_wsl2_job(
    rc: &RcS,
    d: &Path,
    profile: &RemoteSshProfileRecord,
    spec: &InsarStackJobSpec,
    plan: &GeneratedEnginePlan,
    expected_plan_digest_sha256: Option<&str>,
    tx: Arc<dyn RemoteTransportExecutor>,
    c: &Arc<AtomicBool>,
    launch_runtime: Option<&Wsl2BootstrapRuntimeState>,
) -> Res<SubmittedJobHandle> {
    if !profile.is_local_wsl2() {
        return Err(rc_err(
            "REMOTE_PROFILE_INVALID",
            "profile is not a LocalWsl2 target",
        ));
    }
    if spec.engine != InsarRemoteEngineKind::Isce3CompassNisar {
        return Err(rc_err(
            "REMOTE_ENGINE_UNSUPPORTED",
            "LocalWsl2 target currently supports Isce3CompassNisar engine workflows",
        ));
    }
    if let Some(expected) = expected_plan_digest_sha256
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if plan.plan_digest_sha256.trim() != expected {
            return Err(rc_err(
                "ERR_PLAN_DIGEST_MISMATCH",
                "Computed LocalWsl2 plan digest does not match the approved plan digest",
            ));
        }
    }
    verify_engine_plan_digest(spec, plan).map_err(map_e("REMOTE_SUBMIT_FAILED"))?;
    let target = profile.wsl2_target.as_ref().ok_or_else(|| {
        rc_err(
            "REMOTE_PROFILE_INVALID",
            "LocalWsl2 profile is missing wsl2_target",
        )
    })?;
    validate_eostage_managed_distro_name(&target.distro_name)
        .map_err(|e| rc_err(e.code(), redact_secrets_for_error(&e.to_string())))?;

    // Serialize overlapping submissions for the same deterministic submission token
    // across existing-record check, preflight, staging, ledger save, and launch.
    let token = RemoteJobLedger::compute_submission_token(
        &spec.project_id,
        &spec.run_id,
        &plan.plan_digest_sha256,
    );
    let token_lock = rc.token_mutex(&token);
    let _token_guard = token_lock.lock().unwrap_or_else(|e| e.into_inner());

    let ledger = rc.shared_ledger(d)?;
    if let Some(existing) = ledger
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&token)
        .cloned()
    {
        if !existing.state.is_terminal() {
            return Ok(SubmittedJobHandle {
                engine: spec.engine,
                project_id: existing.project_id,
                run_id: existing.run_id,
                plan_digest_sha256: existing.plan_digest_sha256,
                client_submission_token: existing.client_submission_token,
                slurm_job_id: existing
                    .slurm_job_id
                    .unwrap_or_else(|| format!("wsl2:{}", spec.run_id)),
                slurm_job_name: existing.slurm_job_name,
                dependent_job_ids: existing.dependent_job_ids,
                zone_w_run_dir: existing.zone_w_run_dir,
                reused_existing_job: true,
            });
        }
    }

    if launch_runtime.is_some() && cfg!(target_os = "windows") {
        enforce_live_wsl2_bootstrap_preflight(&target.distro_name, c)?;
    }
    let ad = Isce3Adapter::new();
    let preflight = ad
        .preflight(spec, tx.as_ref(), c)
        .map_err(map_e("REMOTE_PREFLIGHT_FAILED"))?;
    let wsl2_plan = ad
        .plan_for_wsl2(spec, target, &preflight)
        .map_err(map_e("REMOTE_PLAN_FAILED"))?;
    if wsl2_plan.engine_plan.plan_digest_sha256 != plan.plan_digest_sha256 {
        return Err(rc_err(
            "ERR_PLAN_DIGEST_MISMATCH",
            "Approved LocalWsl2 plan digest does not match regenerated bwrap execution plan",
        ));
    }

    let runner = LocalWsl2ExecutionRunner::new();
    runner
        .stage_plan(spec, &wsl2_plan, tx.as_ref(), c)
        .map_err(map_e("REMOTE_SUBMIT_FAILED"))?;

    let now = now_epoch_ms();
    let job_id = format!("wsl2:{}", spec.run_id);
    let job_name = format!("eo_wsl2_{token}");
    let rec = RemoteJobRecord {
        client_submission_token: token.clone(),
        project_id: spec.project_id.clone(),
        run_id: spec.run_id.clone(),
        profile_id: profile.profile_id.clone(),
        plan_digest_sha256: wsl2_plan.engine_plan.plan_digest_sha256.clone(),
        slurm_job_name: job_name.clone(),
        slurm_job_id: Some(job_id.clone()),
        dependent_job_ids: vec![],
        zone_w_run_dir: spec.zone_w_run_dir.clone(),
        state: ComputeJobState::Running,
        created_at_epoch_ms: now,
        updated_at_epoch_ms: now,
        last_exit_code: None,
        last_reason: Some("local_wsl2_bwrap_started".to_owned()),
        reconnect_history: vec![],
    };
    ledger
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .upsert_and_save(rec)
        .map_err(map_e("REMOTE_LEDGER_IO"))?;

    if let Some(rt) = launch_runtime {
        if let Err(err) = launch_staged_wsl2_plan(
            rt,
            Arc::clone(&ledger),
            token.clone(),
            &spec.run_id,
            &wsl2_plan,
        ) {
            let reason = format!(
                "local_wsl2_launch_failed: {}",
                redact_secrets_for_error(&err.to_string())
            );
            let _ = ledger
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .update_record_and_save(&token, |r| {
                    if !r.state.is_terminal() {
                        r.state = ComputeJobState::Failed;
                        r.last_reason = Some(reason);
                        r.updated_at_epoch_ms = now_epoch_ms();
                    }
                });
            return Err(rc_err(
                err.code(),
                redact_secrets_for_error(&err.to_string()),
            ));
        }
    }

    Ok(SubmittedJobHandle {
        engine: spec.engine,
        project_id: spec.project_id.clone(),
        run_id: spec.run_id.clone(),
        plan_digest_sha256: wsl2_plan.engine_plan.plan_digest_sha256,
        client_submission_token: token,
        slurm_job_id: job_id,
        slurm_job_name: job_name,
        dependent_job_ids: vec![],
        zone_w_run_dir: spec.zone_w_run_dir.clone(),
        reused_existing_job: false,
    })
}

pub fn poll_wsl2_job_with_transport(
    rc: &RcS,
    d: &Path,
    profile_id: &str,
    client_submission_token: &str,
    tx: &dyn RemoteTransportExecutor,
    c: &Arc<AtomicBool>,
    wsl2_rt: Option<&Wsl2BootstrapRuntimeState>,
) -> Res<SlurmReconcileResult> {
    verify_token_profile_binding(rc, d, profile_id, client_submission_token)?;
    let ledger = rc.shared_ledger(d)?;
    let existing = ledger
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(client_submission_token)
        .cloned()
        .ok_or_else(|| rc_err("ERR_JOB_NOT_FOUND", "submission not found"))?;
    if existing.state.is_terminal() {
        return Ok(SlurmReconcileResult {
            client_submission_token: existing.client_submission_token,
            slurm_job_id: existing.slurm_job_id,
            state: existing.state,
            raw_slurm_state: None,
            elapsed: None,
            exit_code: existing.last_exit_code,
            reason: existing.last_reason,
            reconnected: false,
            source: ReconcileSource::LedgerCached,
        });
    }
    let sentinel = format!(
        "{}/logs/local_{}.exit_status.json",
        existing.zone_w_run_dir.trim_end_matches('/'),
        existing.run_id
    );
    let out = tx
        .exec_allowlisted(
            AllowedRemoteCommand::ReadBoundedArtifact,
            &["cat".to_owned(), "--".to_owned(), sentinel],
            Duration::from_secs(10),
            c,
        )
        .map_err(map_e("REMOTE_POLL_FAILED"))?;

    let (new_state, exit_code, reason, source) = if out.exit_code == 0 {
        let parsed =
            parse_local_wsl2_exit_status(&out.stdout).map_err(map_e("REMOTE_POLL_FAILED"))?;
        if parsed.job_id != existing.run_id {
            return Err(rc_err(
                "REMOTE_POLL_FAILED",
                format!(
                    "exit_status sentinel job_id '{}' does not match expected run_id '{}'",
                    parsed.job_id, existing.run_id
                ),
            ));
        }
        if parsed.exit_code == 0 {
            (
                ComputeJobState::Succeeded,
                Some(0),
                Some("local_wsl2_exit_0".to_owned()),
                ReconcileSource::ExitStatusSentinel,
            )
        } else {
            (
                ComputeJobState::Failed,
                Some(parsed.exit_code),
                Some(format!("local_wsl2_exit_{}", parsed.exit_code)),
                ReconcileSource::ExitStatusSentinel,
            )
        }
    } else if wsl2_rt.is_some_and(|rt| !rt.is_run_active(&existing.run_id)) {
        (
            ComputeJobState::Failed,
            None,
            Some("local_wsl2_exited_without_sentinel".to_owned()),
            ReconcileSource::LedgerCached,
        )
    } else {
        (
            ComputeJobState::Running,
            None,
            Some("running_in_wsl2_bwrap".to_owned()),
            ReconcileSource::LedgerCached,
        )
    };

    let updated = ledger
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .update_record_and_save(client_submission_token, |rec| {
            // Never overwrite a terminal state (e.g. concurrent `Cancelled`) back to `Running`.
            if rec.state.is_terminal() {
                return;
            }
            rec.state = new_state;
            rec.last_exit_code = exit_code;
            rec.last_reason = reason.clone();
            rec.updated_at_epoch_ms = now_epoch_ms();
        })
        .map_err(map_e("REMOTE_LEDGER_IO"))?;

    Ok(SlurmReconcileResult {
        client_submission_token: updated.client_submission_token,
        slurm_job_id: updated.slurm_job_id,
        state: updated.state,
        raw_slurm_state: None,
        elapsed: None,
        exit_code: updated.last_exit_code,
        reason: updated.last_reason,
        reconnected: false,
        source,
    })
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
    if tx.target_kind() == ComputeTargetKind::LocalWsl2 {
        return Err(rc_err(
            "LOCAL_WSL2_REQUIRES_WSL2_RUNNER",
            "LocalWsl2 targets must use stage_and_record_wsl2_job, not SLURM submit_with_shared_ledger",
        ));
    }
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
        preflight_with_profile_and_transport(&p, &spec, tx.as_ref(), &c, true)
    })
    .await
}

#[tauri::command]
pub async fn remote_compute_submit(
    window: tauri::WebviewWindow,
    rc: State<'_, RcS>,
    wsl2_rt: State<'_, Wsl2BootstrapRuntimeState>,
    spec: InsarStackJobSpec,
    plan: GeneratedEnginePlan,
    expected_plan_digest_sha256: Option<String>,
) -> Res<SubmittedJobHandle> {
    crate::commands::validate_application_window(&window)?;
    let app_handle = window.app_handle().clone();
    let rc_state = rc.inner().clone();
    let wsl2_state = wsl2_rt.inner().clone();
    bg(move || {
        let d = resolve_app_data_dir(&app_handle.state::<AppS>());
        let p = get_profile(&rc_state, &d, &spec.target_profile_id)?;
        let c = rc_state.register_cancel_flag();
        let tx = open_tx(&p)?;
        let _guard = TransportCloseGuard(Arc::clone(&tx));
        if p.is_local_wsl2() {
            return stage_and_record_wsl2_job(
                &rc_state,
                &d,
                &p,
                &spec,
                &plan,
                expected_plan_digest_sha256.as_deref(),
                tx,
                &c,
                Some(&wsl2_state),
            );
        }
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
    wsl2_rt: State<'_, Wsl2BootstrapRuntimeState>,
    profile_id: String,
    client_submission_token: String,
) -> Res<SlurmReconcileResult> {
    crate::commands::validate_application_window(&window)?;
    let app_handle = window.app_handle().clone();
    let rc_state = rc.inner().clone();
    let wsl2_state = wsl2_rt.inner().clone();
    bg(move || {
        let d = resolve_app_data_dir(&app_handle.state::<AppS>());
        let p = get_profile(&rc_state, &d, &profile_id)?;
        verify_token_profile_binding(&rc_state, &d, &p.profile_id, &client_submission_token)?;
        let c = rc_state.register_cancel_flag();
        let tx = open_tx(&p)?;
        let _guard = TransportCloseGuard(Arc::clone(&tx));
        if p.is_local_wsl2() {
            return poll_wsl2_job_with_transport(
                &rc_state,
                &d,
                &p.profile_id,
                &client_submission_token,
                tx.as_ref(),
                &c,
                Some(&wsl2_state),
            );
        }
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
    wsl2_rt: State<'_, Wsl2BootstrapRuntimeState>,
    profile_id: String,
    client_submission_token: String,
) -> Res<SlurmCancelReceipt> {
    crate::commands::validate_application_window(&window)?;
    let app_handle = window.app_handle().clone();
    let rc_state = rc.inner().clone();
    let wsl2_state = wsl2_rt.inner().clone();
    bg(move || {
        let d = resolve_app_data_dir(&app_handle.state::<AppS>());
        let p = get_profile(&rc_state, &d, &profile_id)?;
        verify_token_profile_binding(&rc_state, &d, &p.profile_id, &client_submission_token)?;
        if p.is_local_wsl2() {
            let ledger = rc_state.shared_ledger(&d)?;
            let rec = ledger
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&client_submission_token)
                .cloned()
                .ok_or_else(|| rc_err("ERR_JOB_NOT_FOUND", "submission not found"))?;
            let already_terminal = rec.state.is_terminal();
            if already_terminal {
                return Ok(SlurmCancelReceipt {
                    client_submission_token,
                    cancelled_job_ids: vec![],
                    already_terminal: true,
                });
            }
            let distro = p.wsl2_target.as_ref().map(|t| t.distro_name.clone());
            let cancel_receipt = cancel_run(
                &wsl2_state,
                &Wsl2CancelRequest {
                    run_id: rec.run_id.clone(),
                    distro_name: distro,
                    pgid: None,
                    zone_w_run_dir: Some(rec.zone_w_run_dir.clone()),
                },
            )
            .map_err(|e| rc_err(e.code(), redact_secrets_for_error(&e.to_string())))?;
            let _ = ledger
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .update_record_and_save(&client_submission_token, |r| {
                    r.state = ComputeJobState::Cancelled;
                    r.updated_at_epoch_ms = now_epoch_ms();
                    r.last_reason = Some(if cancel_receipt.distro_terminated {
                        "cancelled_wsl2_terminated".to_owned()
                    } else {
                        "cancelled_wsl2_signal".to_owned()
                    });
                });
            return Ok(SlurmCancelReceipt {
                client_submission_token,
                cancelled_job_ids: vec![rec
                    .slurm_job_id
                    .unwrap_or_else(|| format!("wsl2:{}", rec.run_id))],
                already_terminal: cancel_receipt.already_exited,
            });
        }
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
    wsl2_rt: State<'_, Wsl2BootstrapRuntimeState>,
    reconcile_active: Option<bool>,
    profile_id: Option<String>,
) -> Res<RemoteJobListResponse> {
    crate::commands::validate_application_window(&window)?;
    let app_handle = window.app_handle().clone();
    let rc_state = rc.inner().clone();
    let wsl2_state = wsl2_rt.inner().clone();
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
                        if p.is_local_wsl2() {
                            let toks: Vec<String> = shared_ledger
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .list_active()
                                .into_iter()
                                .filter(|r| r.profile_id == p.profile_id)
                                .map(|r| r.client_submission_token.clone())
                                .collect();
                            for tok in toks {
                                if let Err(err) = poll_wsl2_job_with_transport(
                                    &rc_state,
                                    &d,
                                    &p.profile_id,
                                    &tok,
                                    tx.as_ref(),
                                    &c,
                                    Some(&wsl2_state),
                                ) {
                                    reconcile_warnings.push(format!(
                                        "profile `{}` job `{tok}` WSL2 reconcile failed: {}",
                                        p.profile_id,
                                        err.context.unwrap_or(err.code)
                                    ));
                                }
                            }
                            continue;
                        }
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

    #[test]
    fn local_wsl2_profile_registration_preflight_stage_poll_and_pullback_dispatch() {
        use insar_agent::compute_target::NetworkPolicy;
        use insar_agent::wsl2_transport::MockWsl2Transport;

        let tmp = std::env::temp_dir().join(format!("eostage_rc_wsl2_disp_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let valid_wsl2: RemoteSshProfileRecord = serde_json::from_value(serde_json::json!({
            "profile_id": "local-wsl2-isce3",
            "display_name": "Local WSL2 ISCE3",
            "target_kind": "local_wsl2",
            "wsl2_target": {
                "id": "local_wsl2:EOStage-ISCE3",
                "distro_name": "EOStage-ISCE3",
                "install_dir_win": "C:\\Users\\alice\\AppData\\Local\\EOStage\\wsl2\\EOStage-ISCE3",
                "work_root_posix": "/var/eostage",
                "conda_env_dir": "/opt/eostage-env",
                "gpu_enabled": false,
                "network_policy": "deny"
            }
        }))
        .unwrap();
        assert!(valid_wsl2.is_local_wsl2());
        assert!(valid_wsl2.validate().is_ok());

        // Colon in profile_id is rejected so InsarStackJobSpec.target_profile_id stays consistent.
        let mut colon_id = valid_wsl2.clone();
        colon_id.profile_id = "local_wsl2:EOStage-ISCE3".to_owned();
        assert_eq!(
            colon_id.validate().unwrap_err().code,
            "REMOTE_PROFILE_INVALID"
        );

        // AllowLocalhost fails closed during profile registration validation.
        let mut bad_net = valid_wsl2.clone();
        bad_net.wsl2_target.as_mut().unwrap().network_policy = NetworkPolicy::AllowLocalhost;
        assert_eq!(
            bad_net.validate().unwrap_err().code,
            "REMOTE_PROFILE_INVALID"
        );

        // Missing wsl2_target fails closed.
        let mut missing_target = valid_wsl2.clone();
        missing_target.wsl2_target = None;
        assert_eq!(
            missing_target.validate().unwrap_err().code,
            "REMOTE_PROFILE_INVALID"
        );

        // P1-2: Personal distro `Ubuntu` fails closed during LocalWsl2 profile validation!
        let mut ubuntu_profile = valid_wsl2.clone();
        ubuntu_profile.wsl2_target.as_mut().unwrap().distro_name = "Ubuntu".to_owned();
        assert_eq!(
            ubuntu_profile.validate().unwrap_err().code,
            "WSL2_UNINSTALL_FORBIDDEN_DISTRO"
        );

        // open_tx dispatches to Wsl2LocalTransport cleanly!
        let tx = open_tx(&valid_wsl2).unwrap();
        assert_eq!(tx.target_kind(), ComputeTargetKind::LocalWsl2);

        // Persist and reload LocalWsl2 profile cleanly alongside SSH profiles.
        let rc = RcS::new();
        with_profiles(&rc, &tmp, |l| {
            l.push(valid_wsl2.clone());
            Ok((true, ()))
        })
        .unwrap();
        let loaded = get_profile(&rc, &tmp, "local-wsl2-isce3").unwrap();
        assert!(loaded.is_local_wsl2());

        // Preflight + stage + poll with MockWsl2Transport.
        let mock = Arc::new(MockWsl2Transport::new("local-wsl2-isce3", "EOStage-ISCE3"));
        let push_preflight_outputs = |m: &MockWsl2Transport| {
            let ok = |s: &str| {
                m.push_exec_result(Ok(RemoteCommandOutput {
                    exit_code: 0,
                    stdout: s.to_owned(),
                    stderr: String::new(),
                    duration_ms: 1,
                    transport_used: ComputeTargetKind::LocalWsl2,
                }));
            };
            let fail = || {
                m.push_exec_result(Ok(RemoteCommandOutput {
                    exit_code: 1,
                    stdout: String::new(),
                    stderr: String::new(),
                    duration_ms: 1,
                    transport_used: ComputeTargetKind::LocalWsl2,
                }));
            };
            ok("0.23.0\n"); // isce3
            ok("0.14.0\n"); // nisar
            ok("/opt/eostage-env/bin/insar.py\n"); // insar.py
            ok("/usr/bin/bwrap\n"); // bwrap
            for _ in 0..2 {
                // slc + dem: test -r ok, test -w fail
                ok("");
                fail();
            }
            ok(""); // test -d ancestor
            ok(""); // test -w ancestor
            ok("FS 1024-blocks Used Available Cap Mounted\n/dev/sdc 1000000000 1000 524288000 1% /var/eostage\n");
        };

        let spec: InsarStackJobSpec = serde_json::from_value(serde_json::json!({
            "target_profile_id": "local-wsl2-isce3",
            "project_id": "proj_wsl2",
            "run_id": "run_wsl2_01",
            "engine": "isce3_compass_nisar",
            "sensor": "NISAR",
            "aoi_bbox_snwe": [35.0, 36.0, -120.0, -119.0],
            "zone_r_slc_dir": "/mnt/d/SAR/NISAR_RSLC",
            "zone_r_dem_path": "/mnt/d/DEM/cop30.tif",
            "zone_w_run_dir": "/var/eostage/runs/run_wsl2_01",
            "slurm_partition": "local",
            "cpus_per_task": 4,
            "mem_gb": 16,
            "gpus": 0,
            "walltime_hours": 2,
            "engine_params": {"workflow": "nisar_insar", "frequency": "A", "polarizations": ["HH"]}
        }))
        .unwrap();

        let cancel = Arc::new(AtomicBool::new(false));
        push_preflight_outputs(&mock);
        let pre_resp =
            preflight_with_profile_and_transport(&loaded, &spec, mock.as_ref(), &cancel, false)
                .unwrap();
        assert!(pre_resp.preflight.passed);
        assert!(pre_resp
            .plan
            .entry_sbatch_path
            .ends_with("/scripts/eostage_isce3.sh"));

        // P2-2: Legacy SLURM helpers MUST reject LocalWsl2 profiles/transports fail-closed!
        assert_eq!(
            preflight_with_transport(&spec, mock.as_ref(), &cancel)
                .unwrap_err()
                .code,
            "LOCAL_WSL2_REQUIRES_WSL2_RUNNER"
        );
        assert_eq!(
            submit_with_shared_ledger(
                &rc,
                &tmp,
                "eostage".to_owned(),
                &spec,
                &pre_resp.plan,
                None,
                mock.clone(),
                &cancel,
            )
            .unwrap_err()
            .code,
            "LOCAL_WSL2_REQUIRES_WSL2_RUNNER"
        );
        assert_eq!(
            open_shared_ctrl(&rc, &tmp, &loaded, mock.clone())
                .err()
                .expect("LocalWsl2 must be rejected by open_shared_ctrl")
                .code,
            "LOCAL_WSL2_REQUIRES_WSL2_RUNNER"
        );

        // P0-1: Live bootstrap gate fails closed on WSL2_SANDBOX_UNAVAILABLE and WSL2_INTEROP_NOT_HARDENED.
        let mut blocked_rep = Wsl2BootstrapPreflightReport::unsupported_host("EOStage-ISCE3");
        blocked_rep.blockers = vec!["WSL2_SANDBOX_UNAVAILABLE: userns denied".to_owned()];
        assert_eq!(
            check_wsl2_bootstrap_preflight_report(&blocked_rep)
                .unwrap_err()
                .code,
            "WSL2_SANDBOX_UNAVAILABLE"
        );
        blocked_rep.blockers = vec!["WSL2_INTEROP_NOT_HARDENED: interop=true".to_owned()];
        assert_eq!(
            check_wsl2_bootstrap_preflight_report(&blocked_rep)
                .unwrap_err()
                .code,
            "WSL2_INTEROP_NOT_HARDENED"
        );

        // Stage & record in shared ledger (without spawning real Windows thread on macOS/Linux).
        push_preflight_outputs(&mock);
        mock.push_exec_result(Ok(RemoteCommandOutput {
            exit_code: 0,
            stdout: String::new(),
            stderr: String::new(),
            duration_ms: 1,
            transport_used: ComputeTargetKind::LocalWsl2,
        })); // mkdir -p
        let handle = stage_and_record_wsl2_job(
            &rc,
            &tmp,
            &loaded,
            &spec,
            &pre_resp.plan,
            Some(&pre_resp.plan.plan_digest_sha256),
            mock.clone(),
            &cancel,
            None,
        )
        .unwrap();
        assert_eq!(handle.slurm_job_id, "wsl2:run_wsl2_01");

        // P0-2: Poll rejects sentinel with mismatched job_id!
        mock.push_exec_result(Ok(RemoteCommandOutput {
            exit_code: 0,
            stdout: r#"{"job_id":"wrong_run","target_kind":"local_wsl2","exit_code":0}"#.to_owned(),
            stderr: String::new(),
            duration_ms: 1,
            transport_used: ComputeTargetKind::LocalWsl2,
        }));
        assert_eq!(
            poll_wsl2_job_with_transport(
                &rc,
                &tmp,
                &loaded.profile_id,
                &handle.client_submission_token,
                mock.as_ref(),
                &cancel,
                None,
            )
            .unwrap_err()
            .code,
            "REMOTE_POLL_FAILED"
        );

        // Poll exit_status.json sentinel -> transitions Running -> Succeeded!
        mock.push_exec_result(Ok(RemoteCommandOutput {
            exit_code: 0,
            stdout: r#"{"job_id":"run_wsl2_01","target_kind":"local_wsl2","exit_code":0}"#
                .to_owned(),
            stderr: String::new(),
            duration_ms: 1,
            transport_used: ComputeTargetKind::LocalWsl2,
        }));
        let poll = poll_wsl2_job_with_transport(
            &rc,
            &tmp,
            &loaded.profile_id,
            &handle.client_submission_token,
            mock.as_ref(),
            &cancel,
            None,
        )
        .unwrap();
        assert_eq!(poll.state, ComputeJobState::Succeeded);
        assert_eq!(poll.exit_code, Some(0));

        // P0-2: Dead/crashed run without exit_status.json when run is not active transitions to Failed,
        // and terminal Cancelled record is never overwritten back to Running!
        let wsl2_rt = Wsl2BootstrapRuntimeState::new();
        let tok2 = RemoteJobLedger::compute_submission_token("proj_wsl2", "run_wsl2_dead", "dead");
        let dead_rec: RemoteJobRecord = serde_json::from_str(&format!(
            r#"{{"client_submission_token":"{tok2}","project_id":"proj_wsl2","run_id":"run_wsl2_dead","profile_id":"local-wsl2-isce3","plan_digest_sha256":"dead","slurm_job_name":"eo_wsl2_{tok2}","slurm_job_id":"wsl2:run_wsl2_dead","dependent_job_ids":[],"zone_w_run_dir":"/var/eostage/runs/run_wsl2_dead","state":"running","created_at_epoch_ms":1000,"updated_at_epoch_ms":1000,"reconnect_history":[]}}"#
        ))
        .unwrap();
        rc.shared_ledger(&tmp)
            .unwrap()
            .lock()
            .unwrap()
            .upsert_and_save(dead_rec)
            .unwrap();
        mock.push_exec_result(Ok(RemoteCommandOutput {
            exit_code: 1,
            stdout: String::new(),
            stderr: "No such file".to_owned(),
            duration_ms: 1,
            transport_used: ComputeTargetKind::LocalWsl2,
        }));
        let dead_poll = poll_wsl2_job_with_transport(
            &rc,
            &tmp,
            &loaded.profile_id,
            &tok2,
            mock.as_ref(),
            &cancel,
            Some(&wsl2_rt),
        )
        .unwrap();
        assert_eq!(dead_poll.state, ComputeJobState::Failed);

        let tok3 = RemoteJobLedger::compute_submission_token("proj_wsl2", "run_wsl2_can", "can");
        let cancelled_rec: RemoteJobRecord = serde_json::from_str(&format!(
            r#"{{"client_submission_token":"{tok3}","project_id":"proj_wsl2","run_id":"run_wsl2_can","profile_id":"local-wsl2-isce3","plan_digest_sha256":"can","slurm_job_name":"eo_wsl2_{tok3}","slurm_job_id":"wsl2:run_wsl2_can","dependent_job_ids":[],"zone_w_run_dir":"/var/eostage/runs/run_wsl2_can","state":"cancelled","created_at_epoch_ms":1000,"updated_at_epoch_ms":1000,"reconnect_history":[]}}"#
        ))
        .unwrap();
        rc.shared_ledger(&tmp)
            .unwrap()
            .lock()
            .unwrap()
            .upsert_and_save(cancelled_rec)
            .unwrap();
        let can_poll = poll_wsl2_job_with_transport(
            &rc,
            &tmp,
            &loaded.profile_id,
            &tok3,
            mock.as_ref(),
            &cancel,
            Some(&wsl2_rt),
        )
        .unwrap();
        assert_eq!(can_poll.state, ComputeJobState::Cancelled);

        // P1: Overlapping submissions for the same client_submission_token serialize cleanly
        // via shared per-token mutex so staging/launch only runs ONCE!
        struct SlowFirstStageTransport {
            inner: Arc<MockWsl2Transport>,
            mkdir_calls: Arc<AtomicU64>,
        }
        impl RemoteTransportExecutor for SlowFirstStageTransport {
            fn target_kind(&self) -> ComputeTargetKind {
                self.inner.target_kind()
            }
            fn profile_id(&self) -> &str {
                self.inner.profile_id()
            }
            fn ensure_connected(
                &self,
                cancel: &Arc<AtomicBool>,
            ) -> Result<(), insar_agent::remote_transport::TransportError> {
                self.inner.ensure_connected(cancel)
            }
            fn exec_allowlisted(
                &self,
                kind: AllowedRemoteCommand,
                argv: &[String],
                timeout: Duration,
                cancel: &Arc<AtomicBool>,
            ) -> Result<RemoteCommandOutput, insar_agent::remote_transport::TransportError>
            {
                if kind == AllowedRemoteCommand::PrepareZoneWRunDir {
                    self.mkdir_calls.fetch_add(1, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(60));
                }
                self.inner.exec_allowlisted(kind, argv, timeout, cancel)
            }
            fn upload_text_file(
                &self,
                remote_path: &str,
                content: &str,
                mode: u32,
                cancel: &Arc<AtomicBool>,
            ) -> Result<String, insar_agent::remote_transport::TransportError> {
                self.inner
                    .upload_text_file(remote_path, content, mode, cancel)
            }
            fn pull_artifact(
                &self,
                remote_path: &str,
                local_dest: &Path,
                max_bytes: u64,
                cancel: &Arc<AtomicBool>,
            ) -> Result<
                insar_agent::remote_transport::PulledArtifactReceipt,
                insar_agent::remote_transport::TransportError,
            > {
                self.inner
                    .pull_artifact(remote_path, local_dest, max_bytes, cancel)
            }
            fn close(&self) -> Result<(), insar_agent::remote_transport::TransportError> {
                self.inner.close()
            }
        }

        let mut conc_spec = spec.clone();
        conc_spec.run_id = "run_wsl2_conc".to_owned();
        conc_spec.zone_w_run_dir = "/var/eostage/runs/run_wsl2_conc".to_owned();
        let conc_mock = Arc::new(MockWsl2Transport::new("local-wsl2-isce3", "EOStage-ISCE3"));
        push_preflight_outputs(&conc_mock);
        let conc_pre = preflight_with_profile_and_transport(
            &loaded,
            &conc_spec,
            conc_mock.as_ref(),
            &cancel,
            false,
        )
        .unwrap();

        // Seed ONLY ONE set of preflight + mkdir responses: if both threads raced
        // past the token lock, the second thread would also attempt preflight/mkdir!
        push_preflight_outputs(&conc_mock);
        conc_mock.push_exec_result(Ok(RemoteCommandOutput {
            exit_code: 0,
            stdout: String::new(),
            stderr: String::new(),
            duration_ms: 1,
            transport_used: ComputeTargetKind::LocalWsl2,
        }));

        let mkdir_calls = Arc::new(AtomicU64::new(0));
        let tx_wrapped: Arc<dyn RemoteTransportExecutor> = Arc::new(SlowFirstStageTransport {
            inner: Arc::clone(&conc_mock),
            mkdir_calls: Arc::clone(&mkdir_calls),
        });
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let mut handles = Vec::new();
        for _ in 0..2 {
            let rc_c = rc.clone();
            let tmp_c = tmp.clone();
            let loaded_c = loaded.clone();
            let spec_c = conc_spec.clone();
            let plan_c = conc_pre.plan.clone();
            let tx_c = Arc::clone(&tx_wrapped);
            let cancel_c = Arc::clone(&cancel);
            let bar_c = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                bar_c.wait();
                stage_and_record_wsl2_job(
                    &rc_c,
                    &tmp_c,
                    &loaded_c,
                    &spec_c,
                    &plan_c,
                    Some(&plan_c.plan_digest_sha256),
                    tx_c,
                    &cancel_c,
                    None,
                )
            }));
        }
        let r_a = handles.remove(0).join().unwrap().unwrap();
        let r_b = handles.remove(0).join().unwrap().unwrap();
        assert_eq!(r_a.client_submission_token, r_b.client_submission_token);
        assert_ne!(
            r_a.reused_existing_job, r_b.reused_existing_job,
            "exactly one concurrent submit must stage and the other must reuse the existing job"
        );
        assert_eq!(
            mkdir_calls.load(Ordering::SeqCst),
            1,
            "staging must execute exactly once under per-token lock"
        );

        let _ = fs::remove_dir_all(&tmp);
    }
}
