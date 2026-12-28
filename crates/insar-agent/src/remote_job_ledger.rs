//! Persistent atomic JSON ledger (`remote_jobs.v1.json`) for remote SLURM jobs.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::compute_target::ComputeJobState;

pub const REMOTE_JOB_LEDGER_FILENAME: &str = "remote_jobs.v1.json";
pub const REMOTE_JOB_LEDGER_SCHEMA_VERSION: u32 = 1;

static TEMP_FILE_NONCE: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Error)]
pub enum LedgerError {
    #[error("unsupported remote job ledger schema version {0}")]
    UnsupportedSchemaVersion(u32),
    #[error("remote job ledger record not found for token '{0}'")]
    NotFound(String),
    #[error("remote job ledger I/O error: {0}")]
    Io(String),
    #[error("remote job ledger serialization error: {0}")]
    Serde(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReconnectEvent {
    pub timestamp_epoch_ms: u64,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovered_slurm_job_id: Option<String>,
    pub resulting_state: ComputeJobState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoteJobRecord {
    pub client_submission_token: String,
    pub project_id: String,
    pub run_id: String,
    pub profile_id: String,
    pub plan_digest_sha256: String,
    pub slurm_job_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slurm_job_id: Option<String>,
    #[serde(default)]
    pub dependent_job_ids: Vec<String>,
    pub zone_w_run_dir: String,
    pub state: ComputeJobState,
    pub created_at_epoch_ms: u64,
    pub updated_at_epoch_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_reason: Option<String>,
    #[serde(default)]
    pub reconnect_history: Vec<ReconnectEvent>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RemoteJobLedgerData {
    schema_version: u32,
    jobs: BTreeMap<String, RemoteJobRecord>,
}

impl Default for RemoteJobLedgerData {
    fn default() -> Self {
        Self {
            schema_version: REMOTE_JOB_LEDGER_SCHEMA_VERSION,
            jobs: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct RemoteJobLedger {
    ledger_path: PathBuf,
    data: RemoteJobLedgerData,
}

pub fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn ensure_not_symlink(path: &Path) -> Result<bool, LedgerError> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(LedgerError::Io(format!(
                    "refusing symlink ledger path '{}'",
                    path.display()
                )));
            }
            Ok(true)
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(LedgerError::Io(e.to_string())),
    }
}

impl RemoteJobLedger {
    pub fn open(path: impl Into<PathBuf>) -> Result<Self, LedgerError> {
        let ledger_path = path.into();
        if !ensure_not_symlink(&ledger_path)? {
            return Ok(Self {
                ledger_path,
                data: RemoteJobLedgerData::default(),
            });
        }
        let raw = fs::read_to_string(&ledger_path).map_err(|e| LedgerError::Io(e.to_string()))?;
        let data: RemoteJobLedgerData =
            serde_json::from_str(&raw).map_err(|e| LedgerError::Serde(e.to_string()))?;
        if data.schema_version != REMOTE_JOB_LEDGER_SCHEMA_VERSION {
            return Err(LedgerError::UnsupportedSchemaVersion(data.schema_version));
        }
        Ok(Self { ledger_path, data })
    }

    pub fn path(&self) -> &Path {
        &self.ledger_path
    }

    pub fn compute_submission_token(
        project_id: &str,
        run_id: &str,
        plan_digest_sha256: &str,
    ) -> String {
        let mut h = Sha256::new();
        h.update(b"eostage-slurm-v1|");
        h.update(project_id.as_bytes());
        h.update(b"|");
        h.update(run_id.as_bytes());
        h.update(b"|");
        h.update(plan_digest_sha256.as_bytes());
        format!("{:x}", h.finalize())[..12].to_owned()
    }

    pub fn get(&self, token: &str) -> Option<&RemoteJobRecord> {
        self.data.jobs.get(token)
    }
    pub fn list_all(&self) -> Vec<&RemoteJobRecord> {
        self.data.jobs.values().collect()
    }
    pub fn list_active(&self) -> Vec<&RemoteJobRecord> {
        self.data
            .jobs
            .values()
            .filter(|r| !r.state.is_terminal())
            .collect()
    }

    pub fn has_active_jobs_for_profile(&self, profile_id: &str) -> bool {
        self.data
            .jobs
            .values()
            .any(|r| r.profile_id == profile_id && !r.state.is_terminal())
    }

    pub fn find_for_pullback(
        &self,
        profile_id: &str,
        job_id: &str,
        run_id: &str,
    ) -> Option<&RemoteJobRecord> {
        self.data.jobs.values().find(|r| {
            r.profile_id == profile_id
                && r.run_id == run_id
                && (r.slurm_job_id.as_deref() == Some(job_id)
                    || r.client_submission_token == job_id)
        })
    }

    pub fn upsert_and_save(&mut self, record: RemoteJobRecord) -> Result<(), LedgerError> {
        self.data
            .jobs
            .insert(record.client_submission_token.clone(), record);
        self.save_atomic()
    }

    pub fn update_record_and_save(
        &mut self,
        token: &str,
        updater: impl FnOnce(&mut RemoteJobRecord),
    ) -> Result<RemoteJobRecord, LedgerError> {
        let rec = self
            .data
            .jobs
            .get_mut(token)
            .ok_or_else(|| LedgerError::NotFound(token.to_owned()))?;
        updater(rec);
        let updated = rec.clone();
        self.save_atomic()?;
        Ok(updated)
    }

    pub fn record_reconnect(
        &mut self,
        token: &str,
        event: ReconnectEvent,
    ) -> Result<(), LedgerError> {
        let rec = self
            .data
            .jobs
            .get_mut(token)
            .ok_or_else(|| LedgerError::NotFound(token.to_owned()))?;
        if let Some(id) = &event.recovered_slurm_job_id {
            rec.slurm_job_id = Some(id.clone());
        }
        rec.state = event.resulting_state;
        rec.updated_at_epoch_ms = event.timestamp_epoch_ms;
        rec.reconnect_history.push(event);
        self.save_atomic()
    }

    pub fn save_atomic(&self) -> Result<(), LedgerError> {
        let _ = ensure_not_symlink(&self.ledger_path)?;
        if let Some(parent) = self.ledger_path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|e| LedgerError::Io(e.to_string()))?;
            }
        }
        let json = serde_json::to_string_pretty(&self.data)
            .map_err(|e| LedgerError::Serde(e.to_string()))?;
        let nonce = TEMP_FILE_NONCE.fetch_add(1, Ordering::Relaxed);
        let name = self
            .ledger_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(REMOTE_JOB_LEDGER_FILENAME);
        let tmp = self
            .ledger_path
            .with_file_name(format!(".{name}.tmp.{}.{nonce}", std::process::id()));

        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts
            .open(&tmp)
            .map_err(|e| LedgerError::Io(e.to_string()))?;
        if let Err(e) = f.write_all(json.as_bytes()).and_then(|()| f.sync_all()) {
            drop(f);
            let _ = fs::remove_file(&tmp);
            return Err(LedgerError::Io(e.to_string()));
        }
        drop(f);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Err(e) = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600)) {
                let _ = fs::remove_file(&tmp);
                return Err(LedgerError::Io(e.to_string()));
            }
        }
        if let Err(e) = ensure_not_symlink(&self.ledger_path) {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
        if let Err(e) = fs::rename(&tmp, &self.ledger_path) {
            let _ = fs::remove_file(&tmp);
            return Err(LedgerError::Io(e.to_string()));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ledger_persists_atomically_and_recovers_after_reopen() {
        let dir = std::env::temp_dir().join(format!("eostage_ledger_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join(REMOTE_JOB_LEDGER_FILENAME);
        let token = RemoteJobLedger::compute_submission_token("proj-1", "run-42", "abc123digest");
        assert_eq!(token.len(), 12);

        let mut ledger = RemoteJobLedger::open(&path).unwrap();
        ledger
            .upsert_and_save(RemoteJobRecord {
                client_submission_token: token.clone(),
                project_id: "proj-1".to_owned(),
                run_id: "run-42".to_owned(),
                profile_id: "hpc-01".to_owned(),
                plan_digest_sha256: "abc123digest".to_owned(),
                slurm_job_name: format!("eo_{token}"),
                slurm_job_id: None,
                dependent_job_ids: vec![],
                zone_w_run_dir: "/scratch/eostage/proj-1/run-42".to_owned(),
                state: ComputeJobState::Pending,
                created_at_epoch_ms: 1_700_000_000_000,
                updated_at_epoch_ms: 1_700_000_000_000,
                last_exit_code: None,
                last_reason: None,
                reconnect_history: vec![],
            })
            .unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        ledger
            .record_reconnect(
                &token,
                ReconnectEvent {
                    timestamp_epoch_ms: 1_700_000_060_000,
                    reason: "laptop sleep reconnect".to_owned(),
                    recovered_slurm_job_id: Some("987654".to_owned()),
                    resulting_state: ComputeJobState::Running,
                },
            )
            .unwrap();

        let reopened = RemoteJobLedger::open(&path).unwrap();
        let rec = reopened.get(&token).unwrap();
        assert_eq!(rec.slurm_job_id.as_deref(), Some("987654"));
        assert_eq!(rec.state, ComputeJobState::Running);
        assert_eq!(rec.reconnect_history.len(), 1);
        assert_eq!(reopened.list_active().len(), 1);

        #[cfg(unix)]
        {
            let link = dir.join("symlink_ledger.json");
            std::os::unix::fs::symlink(&path, &link).unwrap();
            assert!(matches!(
                RemoteJobLedger::open(&link),
                Err(LedgerError::Io(_))
            ));
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
