//! Idempotent SLURM job controller (`SlurmJobController`).

use std::collections::{BTreeMap, BTreeSet};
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
    #[error("profile mismatch for token '{token}': ledger record belongs to profile '{expected_profile_id}', not '{selected_profile_id}'")]
    ProfileMismatch {
        token: String,
        expected_profile_id: String,
        selected_profile_id: String,
    },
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

/// Validates `extra_sbatch_args` against a strict structural allowlist:
/// ONLY `--dependency=afterok:<id>[:<id>...]` and `--array=<spec[%throttle]>`.
pub fn validate_extra_sbatch_args(args: &[String]) -> Result<(), SCE> {
    if args.len() > 8 {
        return Err(SCE::InvalidRequest("too many extra_sbatch_args".to_owned()));
    }
    for arg in args {
        if let Some(dep_spec) = arg.strip_prefix("--dependency=afterok:") {
            if dep_spec.is_empty() {
                return Err(SCE::InvalidRequest("empty --dependency spec".to_owned()));
            }
            for id in dep_spec.split(':') {
                validate_slurm_job_id(id).map_err(|e| SCE::InvalidRequest(e.to_string()))?;
            }
        } else if let Some(arr_spec) = arg.strip_prefix("--array=") {
            if arr_spec.is_empty() || arr_spec.len() > 64 {
                return Err(SCE::InvalidRequest("invalid --array length".to_owned()));
            }
            let (ranges, throttle) = match arr_spec.split_once('%') {
                Some((r, t)) => (r, Some(t)),
                None => (arr_spec, None),
            };
            if let Some(t) = throttle {
                if t.is_empty()
                    || !t.bytes().all(|b| b.is_ascii_digit())
                    || t.parse::<u32>().map_or(true, |v| v == 0)
                {
                    return Err(SCE::InvalidRequest("invalid --array throttle".to_owned()));
                }
            }
            if ranges.is_empty() {
                return Err(SCE::InvalidRequest("empty --array ranges".to_owned()));
            }
            for item in ranges.split(',') {
                let (span, step) = match item.split_once(':') {
                    Some((s, st)) => (s, Some(st)),
                    None => (item, None),
                };
                if let Some(st) = step {
                    if st.is_empty()
                        || !st.bytes().all(|b| b.is_ascii_digit())
                        || st.parse::<u32>().map_or(true, |v| v == 0)
                    {
                        return Err(SCE::InvalidRequest("invalid --array step".to_owned()));
                    }
                }
                let ok_span = match span.split_once('-') {
                    Some((a, b)) => {
                        !a.is_empty()
                            && !b.is_empty()
                            && a.bytes().all(|c| c.is_ascii_digit())
                            && b.bytes().all(|c| c.is_ascii_digit())
                    }
                    None => !span.is_empty() && span.bytes().all(|c| c.is_ascii_digit()),
                };
                if !ok_span {
                    return Err(SCE::InvalidRequest(format!(
                        "invalid --array range '{item}'"
                    )));
                }
            }
        } else {
            return Err(SCE::InvalidRequest(format!(
                "disallowed extra_sbatch_arg '{arg}'"
            )));
        }
    }
    Ok(())
}

fn state_precedence(state: ComputeJobState) -> u8 {
    match state {
        ComputeJobState::Running => 6,
        ComputeJobState::Queued => 5,
        ComputeJobState::Pending => 4,
        ComputeJobState::Failed => 3,
        ComputeJobState::TimedOut => 2,
        ComputeJobState::Cancelled => 1,
        ComputeJobState::Succeeded => 0,
    }
}

/// Normalizes `squeue` rows whose reason is `DependencyNeverSatisfied` (a permanent
/// dependency failure that SLURM keeps in PENDING state) to `ComputeJobState::Failed`.
fn normalize_squeue_rows(rows: &mut [SlurmJobStatusRecord]) {
    for row in rows {
        if row
            .reason
            .as_deref()
            .is_some_and(|r| r.eq_ignore_ascii_case("DependencyNeverSatisfied"))
        {
            row.state = ComputeJobState::Failed;
        }
    }
}

/// Folds multiple `squeue`/`sacct` rows (job-array tasks and dependent stages)
/// with deterministic precedence: any active task wins over terminal states;
/// any failure/timeout/cancel wins over `Succeeded`; `Succeeded` only if ALL succeed.
fn aggregate_slurm_records(records: &[SlurmJobStatusRecord]) -> Option<SlurmJobStatusRecord> {
    let mut best: Option<SlurmJobStatusRecord> = None;
    for rec in records {
        let replace = match &best {
            None => true,
            Some(cur) => {
                let p_new = state_precedence(rec.state);
                let p_cur = state_precedence(cur.state);
                p_new > p_cur
                    || (p_new == p_cur
                        && rec.exit_code.unwrap_or(0) != 0
                        && cur.exit_code.unwrap_or(0) == 0)
            }
        };
        if replace {
            best = Some(rec.clone());
        }
    }
    best
}

pub type SharedRemoteJobLedger = Arc<Mutex<RemoteJobLedger>>;
pub type SharedTokenLocks = Arc<Mutex<BTreeMap<String, Arc<Mutex<()>>>>>;

pub struct SlurmJobController {
    transport: Arc<dyn RemoteTransportExecutor>,
    ledger: SharedRemoteJobLedger,
    in_flight_tokens: SharedTokenLocks,
    remote_user: String,
    cmd_timeout: Duration,
}

impl SlurmJobController {
    pub fn new(
        transport: Arc<dyn RemoteTransportExecutor>,
        ledger: RemoteJobLedger,
        remote_user: impl Into<String>,
    ) -> Result<Self, SCE> {
        Self::with_shared_state(
            transport,
            Arc::new(Mutex::new(ledger)),
            Arc::new(Mutex::new(BTreeMap::new())),
            remote_user,
        )
    }

    pub fn with_shared_state(
        transport: Arc<dyn RemoteTransportExecutor>,
        ledger: SharedRemoteJobLedger,
        in_flight_tokens: SharedTokenLocks,
        remote_user: impl Into<String>,
    ) -> Result<Self, SCE> {
        let remote_user = remote_user.into();
        if !is_valid_ssh_username(&remote_user) {
            return Err(SCE::InvalidRequest("invalid remote_user".to_owned()));
        }
        Ok(Self {
            transport,
            ledger,
            in_flight_tokens,
            remote_user,
            cmd_timeout: DEFAULT_TIMEOUT,
        })
    }

    pub fn with_cmd_timeout(mut self, timeout: Duration) -> Self {
        self.cmd_timeout = timeout.max(Duration::from_secs(1));
        self
    }

    fn token_mutex(&self, token: &str) -> Arc<Mutex<()>> {
        let mut map = self.in_flight_tokens.lock().unwrap();
        map.entry(token.to_owned())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    pub fn get_record(&self, token: &str) -> Option<RemoteJobRecord> {
        self.ledger.lock().unwrap().get(token).cloned()
    }

    fn ensure_record_matches_profile(&self, token: &str, rec: &RemoteJobRecord) -> Result<(), SCE> {
        let selected = self.transport.profile_id();
        if rec.profile_id != selected {
            return Err(SCE::ProfileMismatch {
                token: token.to_owned(),
                expected_profile_id: rec.profile_id.clone(),
                selected_profile_id: selected.to_owned(),
            });
        }
        Ok(())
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
        validate_extra_sbatch_args(&req.extra_sbatch_args)?;

        let token = RemoteJobLedger::compute_submission_token(
            &req.project_id,
            &req.run_id,
            &req.plan_digest_sha256,
        );
        // Serialize concurrent submissions for the same client_submission_token.
        let token_lock = self.token_mutex(&token);
        let _token_guard = token_lock.lock().unwrap();

        let job_name = format!("eo_{token}");
        let existing = self.get_record(&token);
        if let Some(rec) = &existing {
            self.ensure_record_matches_profile(&token, rec)?;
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
                    None,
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
        if self.get_record(token).is_none() {
            return Err(SCE::JobNotFound(token.to_owned()));
        }
        let token_lock = self.token_mutex(token);
        let _token_guard = token_lock.lock().unwrap();

        let rec = self
            .get_record(token)
            .ok_or_else(|| SCE::JobNotFound(token.to_owned()))?;
        self.ensure_record_matches_profile(token, &rec)?;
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
        let mut reconnect_reason = "reconnected during poll";
        match self.transport.ensure_connected(cancel) {
            Ok(()) => {}
            Err(TransportError::Disconnected(_)) => {
                self.transport.ensure_connected(cancel)?;
                reconnected = true;
            }
            Err(other) => return Err(other.into()),
        }

        let main_job_id = match rec.slurm_job_id.clone() {
            Some(id) => id,
            None => match self.lookup_by_name(&rec.slurm_job_name, cancel)? {
                Some(found) => {
                    reconnected = true;
                    reconnect_reason = "re-attached during poll";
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
                    ));
                }
            },
        };

        // Reconcile main job AND all dependent stage job IDs.
        let mut tracked_ids = Vec::with_capacity(1 + rec.dependent_job_ids.len());
        tracked_ids.push(main_job_id.clone());
        for dep in &rec.dependent_job_ids {
            if !tracked_ids.contains(dep) {
                tracked_ids.push(dep.clone());
            }
        }

        let mut all_rows = Vec::new();
        let mut saw_squeue = false;
        let mut saw_sacct = false;
        let mut missing_any = false;

        for jid in &tracked_ids {
            let sq = self.transport.exec_allowlisted(
                AllowedRemoteCommand::SlurmSqueue,
                &SlurmTarget::build_squeue_argv(jid)
                    .map_err(|e| SCE::InvalidRequest(e.to_string()))?,
                self.cmd_timeout,
                cancel,
            )?;
            if sq.exit_code != 0 {
                return Err(TransportError::CommandFailed {
                    exit_code: sq.exit_code,
                    stderr: sq.stderr,
                }
                .into());
            }
            let mut sq_rows = parse_squeue_output(&sq.stdout);
            normalize_squeue_rows(&mut sq_rows);
            if !sq_rows.is_empty() {
                saw_squeue = true;
                all_rows.extend(sq_rows);
                continue;
            }

            let sa = self.transport.exec_allowlisted(
                AllowedRemoteCommand::SlurmSacct,
                &SlurmTarget::build_sacct_argv(jid)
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
            let sa_rows = parse_sacct_output(&sa.stdout);
            if !sa_rows.is_empty() {
                saw_sacct = true;
                all_rows.extend(sa_rows);
            } else {
                missing_any = true;
            }
        }

        let Some(mut st) = aggregate_slurm_records(&all_rows) else {
            return Ok(Self::make_res(
                token,
                Some(main_job_id),
                rec.state,
                None,
                None,
                Some("no squeue/sacct rows".to_owned()),
                rec.last_exit_code,
                reconnected,
                ReconcileSource::LedgerCached,
            ));
        };

        // Never mark terminal Succeeded if any tracked job/stage has no rows yet.
        if missing_any && st.state == ComputeJobState::Succeeded {
            st.state = ComputeJobState::Pending;
            st.reason = Some("awaiting dependent stage status".to_owned());
        }

        let mut source = if saw_squeue && !st.state.is_terminal() {
            ReconcileSource::Squeue
        } else if saw_sacct {
            ReconcileSource::Sacct
        } else {
            ReconcileSource::Squeue
        };

        if st.state == ComputeJobState::Succeeded {
            if let Some(sentinel) = self.read_exit_status_sentinel(&rec, &main_job_id, cancel)? {
                source = ReconcileSource::ExitStatusSentinel;
                st.exit_code = Some(sentinel.exit_code);
                if sentinel.exit_code != 0 {
                    st.state = ComputeJobState::Failed;
                    st.reason = Some(format!("exit_status.json exit_code={}", sentinel.exit_code));
                }
            }
        }

        self.set_state(
            token,
            Some(main_job_id.clone()),
            st.state,
            st.exit_code,
            st.reason.clone(),
            reconnected,
            Some(reconnect_reason),
        )?;
        Ok(Self::make_res(
            token,
            Some(main_job_id),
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
        if self.get_record(token).is_none() {
            return Err(SCE::JobNotFound(token.to_owned()));
        }
        let token_lock = self.token_mutex(token);
        let _token_guard = token_lock.lock().unwrap();

        let rec = self
            .get_record(token)
            .ok_or_else(|| SCE::JobNotFound(token.to_owned()))?;
        self.ensure_record_matches_profile(token, &rec)?;
        if rec.state.is_terminal() && rec.slurm_job_id.is_some() {
            return Ok(SlurmCancelReceipt {
                client_submission_token: token.to_owned(),
                cancelled_job_ids: vec![],
                already_terminal: true,
            });
        }

        self.transport.ensure_connected(cancel)?;
        let mut main_id = rec.slurm_job_id.clone();
        if main_id.is_none() {
            if let Some(found) = self.lookup_by_name(&rec.slurm_job_name, cancel)? {
                main_id = Some(found.slurm_job_id);
            }
        }

        let mut ids: BTreeSet<String> = rec.dependent_job_ids.iter().cloned().collect();
        if let Some(id) = &main_id {
            ids.insert(id.clone());
        }

        let mut cancelled = Vec::new();
        let mut errors = Vec::new();
        for id in ids {
            let argv = SlurmTarget::build_scancel_argv(&id)
                .map_err(|e| SCE::InvalidRequest(e.to_string()))?;
            match self.transport.exec_allowlisted(
                AllowedRemoteCommand::SlurmScancel,
                &argv,
                self.cmd_timeout,
                cancel,
            ) {
                Ok(out) if out.exit_code == 0 => cancelled.push(id),
                Ok(out) => errors.push(format!("{id}: exit={} {}", out.exit_code, out.stderr)),
                Err(e) => errors.push(format!("{id}: {e}")),
            }
        }
        if !errors.is_empty() {
            return Err(TransportError::CommandFailed {
                exit_code: 1,
                stderr: errors.join("; "),
            }
            .into());
        }

        self.set_state(
            token,
            main_id,
            ComputeJobState::Cancelled,
            rec.last_exit_code,
            Some("cancelled_by_user".to_owned()),
            false,
            None,
        )?;
        Ok(SlurmCancelReceipt {
            client_submission_token: token.to_owned(),
            cancelled_job_ids: cancelled,
            already_terminal: false,
        })
    }

    fn read_exit_status_sentinel(
        &self,
        rec: &RemoteJobRecord,
        main_job_id: &str,
        cancel: &Arc<AtomicBool>,
    ) -> Result<Option<ExitStatusSentinel>, SCE> {
        let candidates = [
            format!("{}/logs/{main_job_id}.exit_status.json", rec.zone_w_run_dir),
            format!("{}/out/{}.exit_status.json", rec.zone_w_run_dir, rec.run_id),
        ];
        for path in candidates {
            let argv = vec!["cat".to_owned(), "--".to_owned(), path.clone()];
            let out = self.transport.exec_allowlisted(
                AllowedRemoteCommand::ReadBoundedArtifact,
                &argv,
                self.cmd_timeout,
                cancel,
            )?;
            if out.exit_code != 0 {
                continue;
            }
            let sentinel: ExitStatusSentinel = serde_json::from_str(out.stdout.trim())
                .map_err(|e| SCE::ParseError(format!("corrupt sentinel {path}: {e}")))?;
            if sentinel.slurm_job_id != main_job_id || sentinel.job_id != rec.run_id {
                return Err(SCE::ParseError(format!(
                    "sentinel mismatch: expected ({}, {}), got ({}, {})",
                    rec.run_id, main_job_id, sentinel.job_id, sentinel.slurm_job_id
                )));
            }
            return Ok(Some(sentinel));
        }
        Ok(None)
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
        validate_slurm_job_id(&found.slurm_job_id).map_err(|e| SCE::ParseError(e.to_string()))?;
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
        if out.exit_code != 0 {
            return Err(TransportError::CommandFailed {
                exit_code: out.exit_code,
                stderr: out.stderr,
            }
            .into());
        }
        let mut sq_rows = parse_squeue_output(&out.stdout);
        normalize_squeue_rows(&mut sq_rows);
        if let Some(mut f) = aggregate_slurm_records(&sq_rows) {
            let base_id = f.slurm_job_id.split('_').next().unwrap_or(&f.slurm_job_id);
            validate_slurm_job_id(base_id).map_err(|e| SCE::ParseError(e.to_string()))?;
            f.slurm_job_id = base_id.to_owned();
            return Ok(Some(f));
        }

        let sa = vec![
            "sacct".to_owned(),
            "--noheader".to_owned(),
            "--parsable2".to_owned(),
            "--allocations".to_owned(),
            "--user".to_owned(),
            self.remote_user.clone(),
            "--starttime=now-7days".to_owned(),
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
        if out.exit_code != 0 {
            return Err(TransportError::CommandFailed {
                exit_code: out.exit_code,
                stderr: out.stderr,
            }
            .into());
        }
        let sa_rows = parse_sacct_output(&out.stdout);
        if let Some(mut f) = aggregate_slurm_records(&sa_rows) {
            let base_id = f.slurm_job_id.split('_').next().unwrap_or(&f.slurm_job_id);
            validate_slurm_job_id(base_id).map_err(|e| SCE::ParseError(e.to_string()))?;
            f.slurm_job_id = base_id.to_owned();
            return Ok(Some(f));
        }
        Ok(None)
    }

    #[allow(clippy::too_many_arguments)]
    fn set_state(
        &self,
        token: &str,
        id: Option<String>,
        state: ComputeJobState,
        exit_code: Option<i32>,
        reason: Option<String>,
        reconnected: bool,
        reconnect_reason: Option<&str>,
    ) -> Result<(), SCE> {
        let mut g = self.ledger.lock().unwrap();
        let mut rec = g
            .get(token)
            .cloned()
            .ok_or_else(|| SCE::JobNotFound(token.to_owned()))?;
        if rec.state.is_terminal() && !state.is_terminal() {
            return Ok(());
        }
        let now = now_epoch_ms();
        rec.slurm_job_id = id.clone();
        rec.state = state;
        rec.updated_at_epoch_ms = now;
        rec.last_exit_code = exit_code;
        rec.last_reason = reason;
        if reconnected {
            rec.reconnect_history.push(ReconnectEvent {
                timestamp_epoch_ms: now,
                reason: reconnect_reason
                    .unwrap_or("reconnected during poll")
                    .to_owned(),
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
    use crate::remote_transport::{MockSshTransport, RemoteCommandOutput};
    use std::path::PathBuf;

    fn temp_ledger(name: &str) -> (PathBuf, RemoteJobLedger) {
        let dir = std::env::temp_dir().join(format!("eostage_slurm_{}_{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let l = RemoteJobLedger::open(dir.join(REMOTE_JOB_LEDGER_FILENAME)).unwrap();
        (dir, l)
    }

    fn req_no_deps() -> SlurmSubmitRequest {
        SlurmSubmitRequest {
            project_id: "proj_nisar".to_owned(),
            run_id: "run_001".to_owned(),
            plan_digest_sha256: "a".repeat(64),
            remote_batch_script_path: "/scratch/eostage/proj_nisar/run_001/scripts/job.sbatch"
                .to_owned(),
            zone_w_run_dir: "/scratch/eostage/proj_nisar/run_001".to_owned(),
            dependent_job_ids: vec![],
            extra_sbatch_args: vec![],
        }
    }

    fn req() -> SlurmSubmitRequest {
        let mut r = req_no_deps();
        r.dependent_job_ids = vec!["700002".to_owned(), "700003".to_owned()];
        r
    }

    #[test]
    fn p0_4_extra_sbatch_args_allowlist_blocks_injection() {
        assert!(validate_extra_sbatch_args(&[
            "--dependency=afterok:700001:700002".to_owned(),
            "--array=1-16%4".to_owned(),
        ])
        .is_ok());
        for bad in [
            "--wrap=id",
            "--job-name=override",
            "-J",
            "--export=ALL",
            "--chdir=/tmp",
            "--prolog=/tmp/evil.sh",
            "--epilog=/tmp/evil.sh",
            "/tmp/other.sbatch",
            "--dependency=afterok:notanid",
            "--array=1-10%0",
        ] {
            assert!(
                matches!(
                    validate_extra_sbatch_args(&[bad.to_owned()]),
                    Err(SCE::InvalidRequest(_))
                ),
                "expected rejection for {bad}"
            );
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
    fn p1_2_lookup_propagates_nonzero_squeue_and_passes_sacct_user_starttime() {
        let (dir, ledger) = temp_ledger("lookup_err");
        let mock = Arc::new(MockSshTransport::new("hpc-1", ComputeTargetKind::SlurmHpc));
        // First submit disconnects and recovery fails too so ledger stays slurm_job_id: None.
        mock.push_exec_result(Err(TransportError::Disconnected("drop".to_owned())));
        mock.push_connect_result(Ok(())); // pre-sbatch ensure_connected
        mock.push_connect_result(Err(TransportError::Disconnected("still down".to_owned())));
        let ctrl = SlurmJobController::new(mock.clone(), ledger, "insar_user").unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        assert!(ctrl.submit_idempotent(&req_no_deps(), &cancel).is_err());

        // Retry: squeue returns non-zero -> must fail closed, NOT double-submit sbatch!
        mock.push_exec_result(Ok(RemoteCommandOutput {
            exit_code: 1,
            stdout: String::new(),
            stderr: "slurmctld down".to_owned(),
            duration_ms: 5,
            transport_used: ComputeTargetKind::SlurmHpc,
        }));
        assert!(matches!(
            ctrl.submit_idempotent(&req_no_deps(), &cancel),
            Err(SCE::Transport(TransportError::CommandFailed { .. }))
        ));
        // Retry again: squeue empty -> sacct queried with --user and --starttime=now-7days.
        mock.push_exec_stdout("");
        mock.push_exec_stdout("700099|COMPLETED|0:0|00:05:00\n");
        let recovered = ctrl.submit_idempotent(&req_no_deps(), &cancel).unwrap();
        assert_eq!(recovered.slurm_job_id, "700099");
        assert!(recovered.reused_existing_job);
        let sacct_call = mock
            .recorded_calls()
            .into_iter()
            .find(|c| c.kind == AllowedRemoteCommand::SlurmSacct)
            .expect("sacct call recorded");
        assert!(sacct_call.argv.contains(&"--user".to_owned()));
        assert!(sacct_call.argv.contains(&"insar_user".to_owned()));
        assert!(sacct_call
            .argv
            .contains(&"--starttime=now-7days".to_owned()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn poll_reconciles_squeue_sacct_sentinel_after_sleep() {
        let (dir, ledger) = temp_ledger("reconcile");
        let mock = Arc::new(MockSshTransport::new("hpc-1", ComputeTargetKind::SlurmHpc));
        mock.push_exec_stdout("810001;earth-hpc\n");
        let ctrl = SlurmJobController::new(mock.clone(), ledger, "insar_user").unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let sub = ctrl.submit_idempotent(&req_no_deps(), &cancel).unwrap();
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
        assert_eq!(
            ctrl.get_record(&sub.client_submission_token)
                .unwrap()
                .reconnect_history
                .len(),
            1
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn p1_3_array_failure_dependent_jobs_and_corrupt_sentinel_fail_closed() {
        let (dir, ledger) = temp_ledger("array_and_deps");
        let mock = Arc::new(MockSshTransport::new("hpc-1", ComputeTargetKind::SlurmHpc));
        mock.push_exec_stdout("820001\n");
        let ctrl = SlurmJobController::new(mock.clone(), ledger, "insar_user").unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let sub = ctrl.submit_idempotent(&req(), &cancel).unwrap();

        // Main job 820001 completed, dep 700002 still RUNNING, dep 700003 PENDING -> must stay Running!
        mock.push_exec_stdout(""); // 820001 squeue
        mock.push_exec_stdout("820001|COMPLETED|0:0|00:10:00\n"); // 820001 sacct
        mock.push_exec_stdout("700002|RUNNING|00:02:00|None\n"); // 700002 squeue
        mock.push_exec_stdout("700003|PENDING|0:00|Dependency\n"); // 700003 squeue
        let r1 = ctrl
            .poll_and_reconcile(&sub.client_submission_token, &cancel)
            .unwrap();
        assert_eq!(r1.state, ComputeJobState::Running);

        // Now all in sacct, but array task 820001_2 failed OOM -> must be Failed, NOT Succeeded!
        mock.push_exec_stdout("");
        mock.push_exec_stdout(
            "820001_1|COMPLETED|0:0|00:10:00\n820001_2|OUT_OF_MEMORY|0:9|00:11:00\n",
        );
        mock.push_exec_stdout("");
        mock.push_exec_stdout("700002|COMPLETED|0:0|00:05:00\n");
        mock.push_exec_stdout("");
        mock.push_exec_stdout("700003|COMPLETED|0:0|00:05:00\n");
        let r2 = ctrl
            .poll_and_reconcile(&sub.client_submission_token, &cancel)
            .unwrap();
        assert_eq!(r2.state, ComputeJobState::Failed);
        let _ = std::fs::remove_dir_all(&dir);

        // Corrupt sentinel JSON must fail closed with ParseError.
        let (dir2, ledger2) = temp_ledger("corrupt_sentinel");
        let mock2 = Arc::new(MockSshTransport::new("hpc-1", ComputeTargetKind::SlurmHpc));
        mock2.push_exec_stdout("830001\n");
        let ctrl2 = SlurmJobController::new(mock2.clone(), ledger2, "insar_user").unwrap();
        let sub2 = ctrl2.submit_idempotent(&req_no_deps(), &cancel).unwrap();
        mock2.push_exec_stdout("");
        mock2.push_exec_stdout("830001|COMPLETED|0:0|00:01:00\n");
        mock2.push_exec_stdout("{corrupt-json");
        assert!(matches!(
            ctrl2.poll_and_reconcile(&sub2.client_submission_token, &cancel),
            Err(SCE::ParseError(_))
        ));
        let _ = std::fs::remove_dir_all(&dir2);
    }

    #[test]
    fn cancel_terminates_main_and_dependents_and_attempts_all_on_partial_error() {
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

        // Partial scancel failure still attempts remaining job IDs.
        let (dir2, ledger2) = temp_ledger("cancel_partial");
        let mock2 = Arc::new(MockSshTransport::new("hpc-1", ComputeTargetKind::SlurmHpc));
        mock2.push_exec_stdout("700001\n");
        mock2.push_exec_result(Ok(RemoteCommandOutput {
            exit_code: 1,
            stdout: String::new(),
            stderr: "already gone".to_owned(),
            duration_ms: 5,
            transport_used: ComputeTargetKind::SlurmHpc,
        }));
        mock2.push_exec_stdout("");
        mock2.push_exec_stdout("");
        let ctrl2 = SlurmJobController::new(mock2.clone(), ledger2, "insar_user").unwrap();
        let sub2 = ctrl2.submit_idempotent(&req(), &cancel).unwrap();
        assert!(ctrl2
            .cancel(&sub2.client_submission_token, &cancel)
            .is_err());
        assert_eq!(
            mock2
                .recorded_calls()
                .iter()
                .filter(|c| c.kind == AllowedRemoteCommand::SlurmScancel)
                .count(),
            3
        );
        let _ = std::fs::remove_dir_all(&dir2);
    }

    #[test]
    fn r2_p1_2_array_id_normalization_terminal_non_regression_and_dep_never_satisfied() {
        let cancel = Arc::new(AtomicBool::new(false));

        // 1. Pending array recovery `820001_[2-16%4]` normalizes to base master ID `820001`.
        let (dir1, ledger1) = temp_ledger("r2_array_norm");
        let mock1 = Arc::new(MockSshTransport::new("hpc-1", ComputeTargetKind::SlurmHpc));
        mock1.push_exec_result(Err(TransportError::Disconnected("drop".to_owned())));
        mock1.push_exec_stdout("820001_[2-16%4]|PENDING|0:00|Priority\n");
        let ctrl1 = SlurmJobController::new(mock1, ledger1, "insar_user").unwrap();
        let out = ctrl1.submit_idempotent(&req_no_deps(), &cancel).unwrap();
        assert_eq!(out.slurm_job_id, "820001");
        assert!(out.reused_existing_job);
        assert_eq!(
            ctrl1
                .get_record(&out.client_submission_token)
                .unwrap()
                .slurm_job_id
                .as_deref(),
            Some("820001")
        );
        let _ = std::fs::remove_dir_all(&dir1);

        // 2. Terminal `Cancelled` state must not regress to non-terminal `Running`.
        let (dir2, ledger2) = temp_ledger("r2_terminal_lock");
        let mock2 = Arc::new(MockSshTransport::new("hpc-1", ComputeTargetKind::SlurmHpc));
        mock2.push_exec_stdout("840001\n");
        mock2.push_exec_stdout(""); // scancel
        let ctrl2 = SlurmJobController::new(mock2, ledger2, "insar_user").unwrap();
        let sub2 = ctrl2.submit_idempotent(&req_no_deps(), &cancel).unwrap();
        ctrl2
            .cancel(&sub2.client_submission_token, &cancel)
            .unwrap();
        ctrl2
            .set_state(
                &sub2.client_submission_token,
                Some("840001".to_owned()),
                ComputeJobState::Running,
                None,
                Some("stale_poll".to_owned()),
                false,
                None,
            )
            .unwrap();
        assert_eq!(
            ctrl2
                .get_record(&sub2.client_submission_token)
                .unwrap()
                .state,
            ComputeJobState::Cancelled
        );
        let _ = std::fs::remove_dir_all(&dir2);

        // 3. `DependencyNeverSatisfied` reason in squeue normalizes to `ComputeJobState::Failed`.
        let (dir3, ledger3) = temp_ledger("r2_dep_never");
        let mock3 = Arc::new(MockSshTransport::new("hpc-1", ComputeTargetKind::SlurmHpc));
        mock3.push_exec_stdout("850001\n");
        mock3.push_exec_stdout("850001|PENDING|0:00|DependencyNeverSatisfied\n");
        let ctrl3 = SlurmJobController::new(mock3, ledger3, "insar_user").unwrap();
        let sub3 = ctrl3.submit_idempotent(&req_no_deps(), &cancel).unwrap();
        let rec3 = ctrl3
            .poll_and_reconcile(&sub3.client_submission_token, &cancel)
            .unwrap();
        assert_eq!(rec3.state, ComputeJobState::Failed);
        let _ = std::fs::remove_dir_all(&dir3);
    }

    #[test]
    fn rejects_profile_mismatch_on_poll_cancel_and_submit_without_mutating_ledger() {
        let (dir, ledger) = temp_ledger("profile_mismatch");
        let shared_ledger = Arc::new(Mutex::new(ledger));
        let shared_locks = Arc::new(Mutex::new(BTreeMap::new()));
        let cancel = Arc::new(AtomicBool::new(false));

        let mock_a = Arc::new(MockSshTransport::new(
            "profile-a",
            ComputeTargetKind::SlurmHpc,
        ));
        mock_a.push_exec_stdout("910001\n");
        let ctrl_a = SlurmJobController::with_shared_state(
            mock_a.clone(),
            Arc::clone(&shared_ledger),
            Arc::clone(&shared_locks),
            "user_a",
        )
        .unwrap();
        let sub = ctrl_a.submit_idempotent(&req_no_deps(), &cancel).unwrap();
        let before = ctrl_a
            .get_record(&sub.client_submission_token)
            .expect("profile-a record must exist");
        assert_eq!(before.profile_id, "profile-a");
        assert_eq!(before.state, ComputeJobState::Queued);

        let mock_b = Arc::new(MockSshTransport::new(
            "profile-b",
            ComputeTargetKind::SlurmHpc,
        ));
        let ctrl_b = SlurmJobController::with_shared_state(
            mock_b.clone(),
            Arc::clone(&shared_ledger),
            Arc::clone(&shared_locks),
            "user_b",
        )
        .unwrap();

        assert!(matches!(
            ctrl_b.poll_and_reconcile(&sub.client_submission_token, &cancel),
            Err(SCE::ProfileMismatch {
                expected_profile_id,
                selected_profile_id,
                ..
            }) if expected_profile_id == "profile-a" && selected_profile_id == "profile-b"
        ));
        assert!(matches!(
            ctrl_b.cancel(&sub.client_submission_token, &cancel),
            Err(SCE::ProfileMismatch {
                expected_profile_id,
                selected_profile_id,
                ..
            }) if expected_profile_id == "profile-a" && selected_profile_id == "profile-b"
        ));
        assert!(matches!(
            ctrl_b.submit_idempotent(&req_no_deps(), &cancel),
            Err(SCE::ProfileMismatch {
                expected_profile_id,
                selected_profile_id,
                ..
            }) if expected_profile_id == "profile-a" && selected_profile_id == "profile-b"
        ));
        assert!(
            mock_b.recorded_calls().is_empty(),
            "mismatched profile must never issue remote SLURM commands"
        );
        let after = ctrl_a
            .get_record(&sub.client_submission_token)
            .expect("profile-a record must remain intact");
        assert_eq!(after.state, before.state);
        assert_eq!(after.slurm_job_id, before.slurm_job_id);
        assert_eq!(after.profile_id, "profile-a");
        assert_eq!(after.updated_at_epoch_ms, before.updated_at_epoch_ms);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
