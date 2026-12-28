//! Tauri IPC commands and non-secret SSH profile / SLURM runtime state.

use std::fmt::Display;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use insar_agent::adapters::adapter_for_engine;
use insar_agent::compute_target::ComputeTargetKind;
use insar_agent::insar_engine_adapter::{
    AdapterPreflightReport, GeneratedEnginePlan, InsarRemoteEngineKind, InsarStackJobSpec,
    SubmittedJobHandle,
};
use insar_agent::pullback_validator::PullbackManifest;
use insar_agent::remote_job_ledger::{
    RemoteJobLedger, RemoteJobRecord, REMOTE_JOB_LEDGER_FILENAME,
};
use insar_agent::remote_transport::{
    ControlMasterConfig, OpenSshTransport, RemoteTransportExecutor, SshAuthConfig,
    SshConnectionProfile, SshHostKeyPolicy,
};
use insar_agent::slurm_controller::{SlurmCancelReceipt, SlurmJobController, SlurmReconcileResult};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State};

use crate::application::{resolve_app_data_dir, ApplicationServiceState as AppS};
use crate::ifg_manifest::IfgManifestRuntimeState as IfgS;
use crate::insar_assistant_tools::InsarEventEmitter;
use crate::insar_project::{InsarProjectRuntimeState as ProjS, InsarSopRecipeId};
use crate::remote_pullback_bridge::{land_validated_pullback, RemotePullbackLandReceipt};
use crate::ShellError;

type RcS = RemoteComputeRuntimeState;
type Res<T> = Result<T, ShellError>;
pub const REMOTE_PROFILES_FILENAME: &str = "remote_compute_profiles.v1.json";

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
        let bad = |s: &str| {
            let t = s.trim();
            t.is_empty()
                || t.starts_with('-')
                || t.chars()
                    .any(|c| c.is_control() || ";|&$`><'\"".contains(c))
        };
        let p = self.profile_id.trim();
        let ok = !p.is_empty()
            && p.len() <= 64
            && p.chars()
                .all(|c| c.is_ascii_alphanumeric() || "_-.".contains(c));
        if !ok
            || self.port == 0
            || bad(&self.host)
            || bad(&self.user)
            || self.proxy_jump.as_deref().is_some_and(bad)
        {
            return Err(rc_err("REMOTE_PROFILE_INVALID", "Invalid SSH profile"));
        }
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

#[derive(Clone, Default)]
pub struct RemoteComputeRuntimeState {
    io_lock: Arc<Mutex<()>>,
    active_cancels: Arc<Mutex<Vec<Arc<AtomicBool>>>>,
}

impl RemoteComputeRuntimeState {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn ledger_path(d: &Path) -> PathBuf {
        d.join(REMOTE_JOB_LEDGER_FILENAME)
    }
    pub fn register_cancel_flag(&self) -> Arc<AtomicBool> {
        let f = Arc::new(AtomicBool::new(false));
        let mut g = self
            .active_cancels
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        g.retain(|x| Arc::strong_count(x) > 1);
        g.push(Arc::clone(&f));
        f
    }
    pub fn cancel_all_local_ssh(&self) {
        let g = self
            .active_cancels
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for f in g.iter() {
            f.store(true, Ordering::SeqCst);
        }
    }
}

fn with_profiles<T>(
    s: &RcS,
    d: &Path,
    f: impl FnOnce(&mut Vec<RemoteSshProfileRecord>) -> Res<(bool, T)>,
) -> Res<T> {
    let _g = s.io_lock.lock().unwrap_or_else(|e| e.into_inner());
    let p = d.join(REMOTE_PROFILES_FILENAME);
    if fs::symlink_metadata(&p).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(rc_err("REMOTE_PROFILE_SYMLINK", "Symlink rejected"));
    }
    let mut list: Vec<RemoteSshProfileRecord> = if p.exists() {
        serde_json::from_str(&fs::read_to_string(&p).map_err(prof_io)?).map_err(prof_io)?
    } else {
        Vec::new()
    };
    let (dirty, out) = f(&mut list)?;
    if dirty {
        if let Some(dir) = p.parent() {
            fs::create_dir_all(dir).map_err(prof_io)?;
        }
        let tmp = p.with_extension(format!("json.tmp.{}", std::process::id()));
        fs::write(&tmp, serde_json::to_vec_pretty(&list).map_err(prof_io)?).map_err(prof_io)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        }
        fs::rename(&tmp, &p).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            prof_io(e)
        })?;
    }
    Ok(out)
}

pub fn list_profiles(s: &RcS, d: &Path) -> Res<Vec<RemoteSshProfileRecord>> {
    with_profiles(s, d, |l| Ok((false, l.clone())))
}
pub fn get_profile(s: &RcS, d: &Path, id: &str) -> Res<RemoteSshProfileRecord> {
    list_profiles(s, d)?
        .into_iter()
        .find(|p| p.profile_id == id)
        .ok_or_else(|| rc_err("REMOTE_PROFILE_NOT_FOUND", format!("No `{id}`")))
}
pub(crate) fn open_tx(p: &RemoteSshProfileRecord) -> Res<OpenSshTransport> {
    OpenSshTransport::new(p.to_connection_profile(), ComputeTargetKind::SlurmHpc)
        .map_err(map_e("REMOTE_SSH_INIT"))
}
pub(crate) fn open_ledger(d: &Path) -> Res<RemoteJobLedger> {
    RemoteJobLedger::open(RcS::ledger_path(d)).map_err(map_e("REMOTE_LEDGER_IO"))
}
pub(crate) fn open_ctrl(d: &Path, p: &RemoteSshProfileRecord) -> Res<SlurmJobController> {
    SlurmJobController::new(Arc::new(open_tx(p)?), open_ledger(d)?, p.user.clone())
        .map_err(map_e("REMOTE_SLURM_INIT"))
}
fn prep(
    a: &State<'_, AppS>,
    rc: &State<'_, RcS>,
    id: &str,
) -> Res<(PathBuf, RemoteSshProfileRecord, Arc<AtomicBool>)> {
    let d = resolve_app_data_dir(a);
    let p = get_profile(rc, &d, id)?;
    Ok((d, p, rc.register_cancel_flag()))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemotePreflightResponse {
    pub preflight: AdapterPreflightReport,
    pub plan: GeneratedEnginePlan,
}
#[derive(Debug, Clone, Deserialize)]
pub struct RemotePullbackIpcRequest {
    pub spec: InsarStackJobSpec,
    pub handle: SubmittedJobHandle,
    pub project_root: PathBuf,
    pub recipe_id: Option<InsarSopRecipeId>,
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

pub fn submit_with_transport(
    l: RemoteJobLedger,
    u: String,
    spec: &InsarStackJobSpec,
    plan: &GeneratedEnginePlan,
    tx: Arc<dyn RemoteTransportExecutor>,
    c: &Arc<AtomicBool>,
) -> Res<SubmittedJobHandle> {
    let a =
        adapter_for_engine(spec.engine).ok_or_else(|| rc_err("REMOTE_ENGINE_UNSUPPORTED", "e"))?;
    let ctrl =
        SlurmJobController::new(Arc::clone(&tx), l, u).map_err(map_e("REMOTE_SLURM_INIT"))?;
    a.submit(spec, plan, tx.as_ref(), &ctrl, c)
        .map_err(map_e("REMOTE_SUBMIT_FAILED"))
}

pub fn pullback_with_profile(
    d: &Path,
    p: &RemoteSshProfileRecord,
    r: RemotePullbackIpcRequest,
    ifg: &IfgS,
    proj: &ProjS,
    emit: Option<&InsarEventEmitter>,
    c: &Arc<AtomicBool>,
) -> Res<RemotePullbackLandReceipt> {
    let stg = d.join("remote_pullback_staging").join(&r.spec.run_id);
    fs::create_dir_all(&stg).map_err(pb_io)?;
    let a = adapter_for_engine(r.spec.engine)
        .ok_or_else(|| rc_err("REMOTE_ENGINE_UNSUPPORTED", "e"))?;
    let out = a
        .collect_mintpy_compatible_outputs(&r.handle, &r.spec, &open_tx(p)?, &stg, c)
        .map_err(map_e("REMOTE_PULLBACK_TRANSFER_FAILED"))?;
    let m: PullbackManifest =
        serde_json::from_str(&fs::read_to_string(&out.local_manifest_path).map_err(pb_io)?)
            .map_err(pb_io)?;
    let rec = r.recipe_id.unwrap_or(InsarSopRecipeId::Sop03Hyp3MintpySbas);
    let res = land_validated_pullback(
        d,
        ifg,
        proj,
        emit,
        &r.spec,
        &r.handle.slurm_job_id,
        &r.project_root,
        &stg,
        &m,
        &out,
        rec,
    )?;
    let _ = fs::remove_dir_all(&stg);
    Ok(res)
}

pub fn reconcile_active_jobs_with_transport(
    l: RemoteJobLedger,
    pid: &str,
    u: String,
    tx: Arc<dyn RemoteTransportExecutor>,
    c: &Arc<AtomicBool>,
) -> Res<Vec<RemoteJobRecord>> {
    let toks: Vec<_> = l
        .list_active()
        .into_iter()
        .filter(|r| r.profile_id == pid)
        .map(|r| r.client_submission_token.clone())
        .collect();
    let ctrl = SlurmJobController::new(tx, l, u).map_err(map_e("REMOTE_SLURM_INIT"))?;
    for t in &toks {
        let _ = ctrl.poll_and_reconcile(t, c);
    }
    Ok(toks
        .into_iter()
        .filter_map(|t| ctrl.get_record(&t))
        .collect())
}

async fn bg<T: Send + 'static>(f: impl FnOnce() -> Res<T> + Send + 'static) -> Res<T> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(map_e("REMOTE_TASK_JOIN"))?
}

#[tauri::command]
pub fn remote_compute_profile_list(
    a: State<'_, AppS>,
    rc: State<'_, RcS>,
) -> Res<Vec<RemoteSshProfileRecord>> {
    list_profiles(&rc, &resolve_app_data_dir(&a))
}
#[tauri::command]
pub fn remote_compute_profile_upsert(
    a: State<'_, AppS>,
    rc: State<'_, RcS>,
    profile: RemoteSshProfileRecord,
) -> Res<RemoteSshProfileRecord> {
    profile.validate()?;
    with_profiles(&rc, &resolve_app_data_dir(&a), |l| {
        l.retain(|p| p.profile_id != profile.profile_id);
        l.push(profile.clone());
        l.sort_by(|x, y| x.profile_id.cmp(&y.profile_id));
        Ok((true, profile))
    })
}
#[tauri::command]
pub fn remote_compute_profile_delete(
    a: State<'_, AppS>,
    rc: State<'_, RcS>,
    profile_id: String,
) -> Res<bool> {
    with_profiles(&rc, &resolve_app_data_dir(&a), |l| {
        let n = l.len();
        l.retain(|p| p.profile_id != profile_id);
        Ok((l.len() != n, l.len() != n))
    })
}
#[tauri::command]
pub async fn remote_compute_preflight(
    a: State<'_, AppS>,
    rc: State<'_, RcS>,
    spec: InsarStackJobSpec,
) -> Res<RemotePreflightResponse> {
    let (_, p, c) = prep(&a, &rc, &spec.target_profile_id)?;
    bg(move || preflight_with_transport(&spec, &open_tx(&p)?, &c)).await
}
#[tauri::command]
pub async fn remote_compute_submit(
    a: State<'_, AppS>,
    rc: State<'_, RcS>,
    spec: InsarStackJobSpec,
    plan: GeneratedEnginePlan,
) -> Res<SubmittedJobHandle> {
    let (d, p, c) = prep(&a, &rc, &spec.target_profile_id)?;
    bg(move || {
        submit_with_transport(
            open_ledger(&d)?,
            p.user.clone(),
            &spec,
            &plan,
            Arc::new(open_tx(&p)?),
            &c,
        )
    })
    .await
}
#[tauri::command]
pub async fn remote_compute_poll(
    a: State<'_, AppS>,
    rc: State<'_, RcS>,
    profile_id: String,
    client_submission_token: String,
) -> Res<SlurmReconcileResult> {
    let (d, p, c) = prep(&a, &rc, &profile_id)?;
    bg(move || {
        open_ctrl(&d, &p)?
            .poll_and_reconcile(&client_submission_token, &c)
            .map_err(map_e("REMOTE_POLL_FAILED"))
    })
    .await
}
#[tauri::command]
pub async fn remote_compute_cancel(
    a: State<'_, AppS>,
    rc: State<'_, RcS>,
    profile_id: String,
    client_submission_token: String,
) -> Res<SlurmCancelReceipt> {
    let (d, p, c) = prep(&a, &rc, &profile_id)?;
    bg(move || {
        open_ctrl(&d, &p)?
            .cancel(&client_submission_token, &c)
            .map_err(map_e("REMOTE_CANCEL_FAILED"))
    })
    .await
}
#[tauri::command]
pub async fn remote_compute_pullback(
    app: AppHandle,
    a: State<'_, AppS>,
    rc: State<'_, RcS>,
    ifg: State<'_, IfgS>,
    proj: State<'_, ProjS>,
    request: RemotePullbackIpcRequest,
) -> Res<RemotePullbackLandReceipt> {
    let (d, p, c) = prep(&a, &rc, &request.spec.target_profile_id)?;
    let (ic, pc) = (ifg.inner().clone(), proj.inner().clone());
    let emit: InsarEventEmitter = Arc::new(move |ev, pl| crate::emit_host_event(&app, ev, pl));
    bg(move || pullback_with_profile(&d, &p, request, &ic, &pc, Some(&emit), &c)).await
}
#[tauri::command]
pub async fn remote_compute_list_jobs(
    a: State<'_, AppS>,
    rc: State<'_, RcS>,
    reconcile_active: Option<bool>,
    profile_id: Option<String>,
) -> Res<Vec<RemoteJobRecord>> {
    let d = resolve_app_data_dir(&a);
    let (profiles, c) = (list_profiles(&rc, &d)?, rc.register_cancel_flag());
    bg(move || {
        if reconcile_active.unwrap_or(false) {
            for p in profiles
                .into_iter()
                .filter(|p| profile_id.as_deref().is_none_or(|id| id == p.profile_id))
            {
                if let (Ok(l), Ok(tx)) = (open_ledger(&d), open_tx(&p)) {
                    let _ = reconcile_active_jobs_with_transport(
                        l,
                        &p.profile_id,
                        p.user,
                        Arc::new(tx),
                        &c,
                    );
                }
            }
        }
        Ok(open_ledger(&d)?
            .list_all()
            .into_iter()
            .filter(|x| profile_id.as_deref().is_none_or(|id| id == x.profile_id))
            .cloned()
            .collect())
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
    fn profile_rejects_secret_fields_and_inline_pem() {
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
    }

    #[test]
    fn restart_reconcile_recovers_inflight_slurm_job() {
        let tmp = std::env::temp_dir().join(format!("eostage_rc_rec_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let lp = RcS::ledger_path(&tmp);
        let tok = RemoteJobLedger::compute_submission_token("proj1", "run1", "deadbeef");
        let rec: RemoteJobRecord = serde_json::from_str(&format!(r#"{{"client_submission_token":"{tok}","project_id":"proj1","run_id":"run1","profile_id":"hpc1","plan_digest_sha256":"deadbeef","slurm_job_name":"eostage_{}","slurm_job_id":"424242","dependent_job_ids":[],"zone_w_run_dir":"/scratch/u/run1","state":"queued","created_at_epoch_ms":1000,"updated_at_epoch_ms":1000,"reconnect_history":[]}}"#, &tok[..12])).unwrap();
        RemoteJobLedger::open(&lp)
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
        let got = reconcile_active_jobs_with_transport(
            RemoteJobLedger::open(&lp).unwrap(),
            "hpc1",
            "u".into(),
            mock,
            &Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        assert_eq!(
            (got.len(), got[0].slurm_job_id.as_deref(), got[0].state),
            (1, Some("424242"), ComputeJobState::Running)
        );
        let _ = fs::remove_dir_all(&tmp);
    }
}
