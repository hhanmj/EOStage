//! Idempotent SLURM job controller (`SlurmJobController`).

use std::collections::BTreeSet;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::compute_target::{
    is_valid_ssh_username, is_valid_strict_identifier, parse_sacct_output, parse_squeue_output,
    validate_abs_posix_path, validate_slurm_job_id, ComputeJobState, SlurmJobStatusRecord,
    SlurmTarget,
};
use crate::remote_job_ledger::{
    now_epoch_ms, LedgerError, ReconnectEvent, RemoteJobLedger, RemoteJobRecord,
};
use crate::remote_transport::{AllowedRemoteCommand, RemoteTransportExecutor, TransportError};

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Error)]
pub enum SlurmControllerError {
    #[error("invalid SLURM request: {0}")]
    InvalidRequest(String),
    #[error("SLURM job not found for token '{0}'")]
    JobNotFound(String),
    #[error("failed to parse SLURM output: {0}")]
    ParseError(String),
    #[error("transport error: {0}")]
    Transport(#[from] TransportError),
    #[error("ledger error: {0}")]
    Ledger(#[from] LedgerError),
}

use SlurmControllerError as SCE;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlurmSubmitRequest {
    pub project_id: String,
    pub run_id: String,
    pub plan_digest_sha256: String,
    pub remote_batch_script_path: String,
    pub zone_w_run_dir: String,
    #[serde(default)]
    pub dependent_job_ids: Vec<String>,
    #[serde(default)]
    pub extra_sbatch_args: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlurmSubmitOutcome {
    pub client_submission_token: String,
    pub slurm_job_id: String,
    pub slurm_job_name: String,
    pub reused_existing_job: bool,
    pub state: ComputeJobState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReconcileSource {
    Squeue,
    Sacct,
    ExitStatusSentinel,
    LedgerCached,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlurmReconcileResult {
    pub client_submission_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slurm_job_id: Option<String>,
    pub state: ComputeJobState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_slurm_state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elapsed: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    pub reconnected: bool,
    pub source: ReconcileSource,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlurmCancelReceipt {
    pub client_submission_token: String,
    pub cancelled_job_ids: Vec<String>,
    pub already_terminal: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExitStatusSentinel {
    pub job_id: String,
    pub slurm_job_id: String,
    pub exit_code: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stages_completed: Option<u32>,
}

pub struct SlurmJobController {
    transport: Arc<dyn RemoteTransportExecutor>,
    ledger: Mutex<RemoteJobLedger>,
    remote_user: String,
    cmd_timeout: Duration,
}

impl SlurmJobController {
    pub fn new(
        transport: Arc<dyn RemoteTransportExecutor>,
        ledger: RemoteJobLedger,
        remote_user: impl Into<String>,
    ) -> Result<Self, SCE> {
        let remote_user = remote_user.into();
        if !is_valid_ssh_username(&remote_user) {
            return Err(SCE::InvalidRequest("invalid remote_user".to_owned()));
        }
        Ok(Self {
            transport,
            ledger: Mutex::new(ledger),
            remote_user,
            cmd_timeout: DEFAULT_TIMEOUT,
        })
    }

    pub fn get_record(&self, token: &str) -> Option<RemoteJobRecord> {
        self.ledger.lock().unwrap().get(token).cloned()
    }

    pub fn submit_idempotent(
        &self,
        req: &SlurmSubmitRequest,
        cancel: &Arc<AtomicBool>,
    ) -> Result<SlurmSubmitOutcome, SCE> {
        if cancel.load(Ordering::Acquire) {
            return Err(TransportError::Cancelled.into());
        }
        if !is_valid_strict_identifier(&req.project_id)
            || !is_valid_strict_identifier(&req.run_id)
            || req.plan_digest_sha256.is_empty()
        {
            return Err(SCE::InvalidRequest("invalid identifiers".to_owned()));
        }
        validate_abs_posix_path(&req.remote_batch_script_path, "script")
            .and_then(|()| validate_abs_posix_path(&req.zone_w_run_dir, "zone_w"))
            .map_err(|e| SCE::InvalidRequest(e.to_string()))?;
        for dep in &req.dependent_job_ids {
            validate_slurm_job_id(dep).map_err(|e| SCE::InvalidRequest(e.to_string()))?;
        }

        let token = RemoteJobLedger::compute_submission_token(
            &req.project_id,
            &req.run_id,
            &req.plan_digest_sha256,
        );
        let job_name = format!("eo_{token}");
        let existing = self.get_record(&token);
        if let Some(rec) = &existing {
            if let Some(id) = &rec.slurm_job_id {
                return Ok(Self::outcome(
                    token,
                    id.clone(),
                    rec.slurm_job_name.clone(),
                    true,
                    rec.state,
                ));
            }
            self.transport.ensure_connected(cancel)?;
            if let Some(found) = self.lookup_by_name(&job_name, cancel)? {
                return self.recover_submit(
                    token,
                    job_name,
                    found,
                    "recovered before retry sbatch",
                );
            }
        } else {
            let now = now_epoch_ms();
            self.ledger
                .lock()
                .unwrap()
                .upsert_and_save(RemoteJobRecord {
                    client_submission_token: token.clone(),
                    project_id: req.project_id.clone(),
                    run_id: req.run_id.clone(),
                    profile_id: self.transport.profile_id().to_owned(),
                    plan_digest_sha256: req.plan_digest_sha256.clone(),
                    slurm_job_name: job_name.clone(),
                    slurm_job_id: None,
                    dependent_job_ids: req.dependent_job_ids.clone(),
                    zone_w_run_dir: req.zone_w_run_dir.clone(),
                    state: ComputeJobState::Pending,
                    created_at_epoch_ms: now,
                    updated_at_epoch_ms: now,
                    last_exit_code: None,
                    last_reason: Some("pre_submit_lock".to_owned()),
                    reconnect_history: vec![],
                })?;
        }

        let base = SlurmTarget::build_sbatch_argv(&req.remote_batch_script_path)
            .map_err(|e| SCE::InvalidRequest(e.to_string()))?;
        let mut argv = vec![
            base[0].clone(),
            base[1].clone(),
            format!("--job-name={job_name}"),
            format!("--comment=eostage:{token}"),
        ];
        argv.extend(req.extra_sbatch_args.iter().cloned());
        argv.extend_from_slice(&base[2..]);

        self.transport.ensure_connected(cancel)?;
        match self.transport.exec_allowlisted(
            AllowedRemoteCommand::SlurmSbatch,
            &argv,
            self.cmd_timeout,
            cancel,
        ) {
            Ok(out) => {
                if out.exit_code != 0 {
                    return Err(TransportError::CommandFailed {
                        exit_code: out.exit_code,
                        stderr: out.stderr,
                    }
                    .into());
                }
                let id = parse_sbatch_job_id(&out.stdout)?;
                self.set_state(
                    &token,
                    Some(id.clone()),
                    ComputeJobState::Queued,
                    None,
                    Some("submitted".to_owned()),
                    false,
                )?;
                Ok(Self::outcome(
                    token,
                    id,
                    job_name,
                    false,
                    ComputeJobState::Queued,
                ))
            }
            Err(err @ (TransportError::Disconnected(_) | TransportError::Timeout(_))) => {
                if self.transport.ensure_connected(cancel).is_ok() {
                    if let Ok(Some(found)) = self.lookup_by_name(&job_name, cancel) {
                        return self.recover_submit(
                            token,
                            job_name,
                            found,
                            "recovered after mid-sbatch disconnect",
                        );
                    }
                }
                Err(err.into())
            }
            Err(other) => Err(other.into()),
        }
    }

    pub fn poll_and_reconcile(
        &self,
        token: &str,
        cancel: &Arc<AtomicBool>,
    ) -> Result<SlurmReconcileResult, SCE> {
        let rec = self
            .get_record(token)
            .ok_or_else(|| SCE::JobNotFound(token.to_owned()))?;
        if rec.state.is_terminal() && rec.slurm_job_id.is_some() {
            return Ok(Self::make_res(
                token,
                rec.slurm_job_id,
                rec.state,
                None,
                None,
                rec.last_reason,
                rec.last_exit_code,
                false,
                ReconcileSource::LedgerCached,
            ));
        }
        let mut reconnected = false;
        if let Err(TransportError::Disconnected(_)) = self.transport.ensure_connected(cancel) {
            self.transport.ensure_connected(cancel)?;
            reconnected = true;
        }
        let job_id = match rec.slurm_job_id.clone() {
            Some(id) => id,
            None => match self.lookup_by_name(&rec.slurm_job_name, cancel)? {
                Some(found) => {
                    reconnected = true;
                    self.ledger.lock().unwrap().record_reconnect(
                        token,
                        ReconnectEvent {
                            timestamp_epoch_ms: now_epoch_ms(),
                            reason: "re-attached during poll".to_owned(),
                            recovered_slurm_job_id: Some(found.slurm_job_id.clone()),
                            resulting_state: found.state,
                        },
                    )?;
                    found.slurm_job_id
                }
                None => {
                    return Ok(Self::make_res(
                        token,
                        None,
                        rec.state,
                        None,
                        None,
                        Some("not visible yet".to_owned()),
                        None,
                        reconnected,
                        ReconcileSource::LedgerCached,
                    ))
                }
            },
        };

        let sq = self.transport.exec_allowlisted(
            AllowedRemoteCommand::SlurmSqueue,
            &SlurmTarget::build_squeue_argv(&job_id)
                .map_err(|e| SCE::InvalidRequest(e.to_string()))?,
            self.cmd_timeout,
            cancel,
        )?;
        if sq.exit_code == 0 {
            if let Some(st) = parse_squeue_output(&sq.stdout).into_iter().next() {
                self.set_state(
                    token,
                    Some(job_id.clone()),
                    st.state,
                    st.exit_code,
                    st.reason.clone(),
                    reconnected,
                )?;
                return Ok(Self::make_res(
                    token,
                    Some(job_id),
                    st.state,
                    Some(st.raw_state),
                    st.elapsed,
                    st.reason,
                    st.exit_code,
                    reconnected,
                    ReconcileSource::Squeue,
                ));
            }
        }

        let sa = self.transport.exec_allowlisted(
            AllowedRemoteCommand::SlurmSacct,
            &SlurmTarget::build_sacct_argv(&job_id)
                .map_err(|e| SCE::InvalidRequest(e.to_string()))?,
            self.cmd_timeout,
            cancel,
        )?;
        if sa.exit_code != 0 {
            return Err(TransportError::CommandFailed {
                exit_code: sa.exit_code,
                stderr: sa.stderr,
            }
            .into());
        }
        let Some(mut st) = parse_sacct_output(&sa.stdout).into_iter().next() else {
            return Ok(Self::make_res(
                token,
                Some(job_id),
                rec.state,
                None,
                None,
                Some("no sacct rows".to_owned()),
                rec.last_exit_code,
                reconnected,
                ReconcileSource::LedgerCached,
            ));
        };

        let mut source = ReconcileSource::Sacct;
        if st.state == ComputeJobState::Succeeded {
            let argv = vec![
                "cat".to_owned(),
                "--".to_owned(),
                format!("{}/logs/{job_id}.exit_status.json", rec.zone_w_run_dir),
            ];
            if let Ok(out) = self.transport.exec_allowlisted(
                AllowedRemoteCommand::ReadBoundedArtifact,
                &argv,
                self.cmd_timeout,
                cancel,
            ) {
                if out.exit_code == 0 {
                    if let Ok(s) = serde_json::from_str::<ExitStatusSentinel>(out.stdout.trim()) {
                        source = ReconcileSource::ExitStatusSentinel;
                        st.exit_code = Some(s.exit_code);
                        if s.exit_code != 0 {
                            st.state = ComputeJobState::Failed;
                            st.reason = Some(format!("exit_status.json exit_code={}", s.exit_code));
                        }
                    }
                }
            }
        }
        self.set_state(
            token,
            Some(job_id.clone()),
            st.state,
            st.exit_code,
            st.reason.clone(),
            reconnected,
        )?;
        Ok(Self::make_res(
            token,
            Some(job_id),
            st.state,
            Some(st.raw_state),
            st.elapsed,
            st.reason,
            st.exit_code,
            reconnected,
            source,
        ))
    }

    pub fn cancel(&self, token: &str, cancel: &Arc<AtomicBool>) -> Result<SlurmCancelReceipt, SCE> {
        let rec = self
            .get_record(token)
            .ok_or_else(|| SCE::JobNotFound(token.to_owned()))?;
        if rec.state.is_terminal() {
            return Ok(SlurmCancelReceipt {
                client_submission_token: token.to_owned(),
                cancelled_job_ids: vec![],
                already_terminal: true,
            });
        }
        let mut ids: BTreeSet<String> = rec.dependent_job_ids.iter().cloned().collect();
        if let Some(id) = &rec.slurm_job_id {
            ids.insert(id.clone());
        }
        self.transport.ensure_connected(cancel)?;
        let mut cancelled = Vec::new();
        for id in ids {
            let argv = SlurmTarget::build_scancel_argv(&id)
                .map_err(|e| SCE::InvalidRequest(e.to_string()))?;
            let out = self.transport.exec_allowlisted(
                AllowedRemoteCommand::SlurmScancel,
                &argv,
                self.cmd_timeout,
                cancel,
            )?;
            if out.exit_code != 0 {
                return Err(TransportError::CommandFailed {
                    exit_code: out.exit_code,
                    stderr: out.stderr,
                }
                .into());
            }
            cancelled.push(id);
        }
        self.set_state(
            token,
            rec.slurm_job_id,
            ComputeJobState::Cancelled,
            rec.last_exit_code,
            Some("cancelled_by_user".to_owned()),
            false,
        )?;
        Ok(SlurmCancelReceipt {
            client_submission_token: token.to_owned(),
            cancelled_job_ids: cancelled,
            already_terminal: false,
        })
    }

    fn outcome(
        token: String,
        id: String,
        name: String,
        reused: bool,
        state: ComputeJobState,
    ) -> SlurmSubmitOutcome {
        SlurmSubmitOutcome {
            client_submission_token: token,
            slurm_job_id: id,
            slurm_job_name: name,
            reused_existing_job: reused,
            state,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn make_res(
        token: &str,
        id: Option<String>,
        state: ComputeJobState,
        raw: Option<String>,
        elapsed: Option<String>,
        reason: Option<String>,
        exit_code: Option<i32>,
        reconnected: bool,
        source: ReconcileSource,
    ) -> SlurmReconcileResult {
        SlurmReconcileResult {
            client_submission_token: token.to_owned(),
            slurm_job_id: id,
            state,
            raw_slurm_state: raw,
            elapsed,
            reason,
            exit_code,
            reconnected,
            source,
        }
    }

    fn recover_submit(
        &self,
        token: String,
        name: String,
        found: SlurmJobStatusRecord,
        reason: &str,
    ) -> Result<SlurmSubmitOutcome, SCE> {
        self.ledger.lock().unwrap().record_reconnect(
            &token,
            ReconnectEvent {
                timestamp_epoch_ms: now_epoch_ms(),
                reason: reason.to_owned(),
                recovered_slurm_job_id: Some(found.slurm_job_id.clone()),
                resulting_state: found.state,
            },
        )?;
        Ok(Self::outcome(
            token,
            found.slurm_job_id,
            name,
            true,
            found.state,
        ))
    }

    fn lookup_by_name(
        &self,
        name: &str,
        cancel: &Arc<AtomicBool>,
    ) -> Result<Option<SlurmJobStatusRecord>, SCE> {
        let sq = vec![
            "squeue".to_owned(),
            "--noheader".to_owned(),
            "--user".to_owned(),
            self.remote_user.clone(),
            "--name".to_owned(),
            name.to_owned(),
            "--format=%i|%T|%M|%R".to_owned(),
        ];
        let out = self.transport.exec_allowlisted(
            AllowedRemoteCommand::SlurmSqueue,
            &sq,
            self.cmd_timeout,
            cancel,
        )?;
        if out.exit_code == 0 {
            if let Some(f) = parse_squeue_output(&out.stdout).into_iter().next() {
                return Ok(Some(f));
            }
        }
        let sa = vec![
            "sacct".to_owned(),
            "--noheader".to_owned(),
            "--parsable2".to_owned(),
            "--allocations".to_owned(),
            "--name".to_owned(),
            name.to_owned(),
            "--format=JobID,State,ExitCode,Elapsed".to_owned(),
        ];
        let out = self.transport.exec_allowlisted(
            AllowedRemoteCommand::SlurmSacct,
            &sa,
            self.cmd_timeout,
            cancel,
        )?;
        if out.exit_code == 0 {
            if let Some(f) = parse_sacct_output(&out.stdout).into_iter().next() {
                return Ok(Some(f));
            }
        }
        Ok(None)
    }

    fn set_state(
        &self,
        token: &str,
        id: Option<String>,
        state: ComputeJobState,
        exit_code: Option<i32>,
        reason: Option<String>,
        reconnected: bool,
    ) -> Result<(), SCE> {
        let mut g = self.ledger.lock().unwrap();
        let mut rec = g
            .get(token)
            .cloned()
            .ok_or_else(|| SCE::JobNotFound(token.to_owned()))?;
        let now = now_epoch_ms();
        rec.slurm_job_id = id.clone();
        rec.state = state;
        rec.updated_at_epoch_ms = now;
        rec.last_exit_code = exit_code;
        rec.last_reason = reason;
        if reconnected {
            rec.reconnect_history.push(ReconnectEvent {
                timestamp_epoch_ms: now,
                reason: "reconnected during poll".to_owned(),
                recovered_slurm_job_id: id,
                resulting_state: state,
            });
        }
        g.upsert_and_save(rec)?;
        Ok(())
    }
}

fn parse_sbatch_job_id(stdout: &str) -> Result<String, SCE> {
    let first = stdout
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .ok_or_else(|| SCE::ParseError("empty sbatch".to_owned()))?;
    let id = first.split(';').next().unwrap_or("").trim();
    validate_slurm_job_id(id).map_err(|e| SCE::ParseError(e.to_string()))?;
    Ok(id.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compute_target::ComputeTargetKind;
    use crate::remote_job_ledger::REMOTE_JOB_LEDGER_FILENAME;
    use crate::remote_transport::MockSshTransport;
    use std::path::PathBuf;

    fn temp_ledger(name: &str) -> (PathBuf, RemoteJobLedger) {
        let dir = std::env::temp_dir().join(format!("eostage_slurm_{}_{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let l = RemoteJobLedger::open(dir.join(REMOTE_JOB_LEDGER_FILENAME)).unwrap();
        (dir, l)
    }

    fn req() -> SlurmSubmitRequest {
        SlurmSubmitRequest {
            project_id: "proj_nisar".to_owned(),
            run_id: "run_001".to_owned(),
            plan_digest_sha256: "a".repeat(64),
            remote_batch_script_path: "/scratch/eostage/proj_nisar/run_001/scripts/job.sbatch"
                .to_owned(),
            zone_w_run_dir: "/scratch/eostage/proj_nisar/run_001".to_owned(),
            dependent_job_ids: vec!["700002".to_owned(), "700003".to_owned()],
            extra_sbatch_args: vec![],
        }
    }

    #[test]
    fn mid_sbatch_disconnect_recovers_without_duplicate() {
        let (dir, ledger) = temp_ledger("mid_sbatch");
        let mock = Arc::new(MockSshTransport::new("hpc-1", ComputeTargetKind::SlurmHpc));
        mock.push_exec_result(Err(TransportError::Disconnected("pipe".to_owned())));
        mock.push_exec_stdout("700001|PENDING|0:00|Priority\n");
        let ctrl = SlurmJobController::new(mock.clone(), ledger, "insar_user").unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let r1 = ctrl.submit_idempotent(&req(), &cancel).unwrap();
        let r2 = ctrl.submit_idempotent(&req(), &cancel).unwrap();
        assert_eq!(r1.slurm_job_id, "700001");
        assert!(r1.reused_existing_job && r2.reused_existing_job);
        assert_eq!(
            mock.recorded_calls()
                .iter()
                .filter(|c| c.kind == AllowedRemoteCommand::SlurmSbatch)
                .count(),
            1
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn poll_reconciles_squeue_sacct_sentinel_after_sleep() {
        let (dir, ledger) = temp_ledger("reconcile");
        let mock = Arc::new(MockSshTransport::new("hpc-1", ComputeTargetKind::SlurmHpc));
        mock.push_exec_stdout("810001;earth-hpc\n");
        let ctrl = SlurmJobController::new(mock.clone(), ledger, "insar_user").unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let sub = ctrl.submit_idempotent(&req(), &cancel).unwrap();
        mock.push_connect_result(Err(TransportError::Disconnected("sleep".to_owned())));
        mock.push_connect_result(Ok(()));
        mock.push_exec_stdout("");
        mock.push_exec_stdout("810001|COMPLETED|0:0|00:42:10\n");
        mock.push_exec_stdout(r#"{"job_id":"run_001","slurm_job_id":"810001","exit_code":0}"#);
        let res = ctrl
            .poll_and_reconcile(&sub.client_submission_token, &cancel)
            .unwrap();
        assert_eq!(res.state, ComputeJobState::Succeeded);
        assert!(res.reconnected && res.source == ReconcileSource::ExitStatusSentinel);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancel_terminates_main_and_dependents() {
        let (dir, ledger) = temp_ledger("cancel");
        let mock = Arc::new(MockSshTransport::new("hpc-1", ComputeTargetKind::SlurmHpc));
        mock.push_exec_stdout("700001\n");
        for _ in 0..3 {
            mock.push_exec_stdout("");
        }
        let ctrl = SlurmJobController::new(mock, ledger, "insar_user").unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let sub = ctrl.submit_idempotent(&req(), &cancel).unwrap();
        let r = ctrl.cancel(&sub.client_submission_token, &cancel).unwrap();
        assert_eq!(r.cancelled_job_ids, vec!["700001", "700002", "700003"]);
        assert!(
            ctrl.cancel(&sub.client_submission_token, &cancel)
                .unwrap()
                .already_terminal
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
