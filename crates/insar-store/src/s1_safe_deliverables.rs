//! Sentinel-1 Burst-to-SAFE deliverable truth: every reconstructed `.SAFE`
//! directory a completed Sentinel-1 `SLC-BURST` task actually wrote on disk,
//! with its grouping key, constituent burst count, subswaths, and polarizations.

use rusqlite::params;
use serde::{Deserialize, Serialize};

use crate::{canonical_utc_identity_timestamp, StoreError, TaskStore};

pub const S1_SAFE_DELIVERABLES_EVENT_TYPE: &str = "s1_safe_deliverables_v1";
pub const S1_SAFE_DELIVERABLES_CONTRACT: &str = "s1_safe_deliverables_v1";

const MAX_S1_SAFE_DELIVERABLES: usize = 256;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct StoreTaskS1SafeDeliverable {
    pub path: String,
    pub group_key: String,
    pub burst_count: u64,
    pub subswaths: Vec<String>,
    pub polarizations: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StoreTaskS1SafeDeliverablesRequest {
    pub task_id: String,
    pub deliverables: Vec<StoreTaskS1SafeDeliverable>,
    pub occurred_at: String,
}

impl StoreTaskS1SafeDeliverablesRequest {
    pub fn validate(&self) -> Result<(), StoreError> {
        if self.task_id.is_empty()
            || self.task_id.len() > 128
            || self.task_id.trim() != self.task_id
        {
            return Err(StoreError::invalid(
                "S1 SAFE deliverable task identity is invalid",
            ));
        }
        if self.deliverables.is_empty() || self.deliverables.len() > MAX_S1_SAFE_DELIVERABLES {
            return Err(StoreError::invalid("S1 SAFE deliverable list is invalid"));
        }
        if self.occurred_at.is_empty() || self.occurred_at.len() > 64 {
            return Err(StoreError::invalid(
                "S1 SAFE deliverable timestamp is invalid",
            ));
        }
        for deliverable in &self.deliverables {
            if deliverable.path.is_empty()
                || deliverable.path.len() > 4096
                || deliverable.path.trim() != deliverable.path
                || deliverable.group_key.is_empty()
                || deliverable.group_key.len() > 256
                || deliverable.group_key.trim() != deliverable.group_key
                || deliverable.burst_count == 0
            {
                return Err(StoreError::invalid("S1 SAFE deliverable entry is invalid"));
            }
            let path = std::path::Path::new(&deliverable.path);
            if !path.is_absolute()
                || path
                    .components()
                    .any(|component| matches!(component, std::path::Component::ParentDir))
            {
                return Err(StoreError::invalid(
                    "S1 SAFE deliverable path must be absolute and traversal-free",
                ));
            }
        }
        Ok(())
    }
}

impl TaskStore {
    /// Record the reconstructed `.SAFE` directories produced for a completed
    /// Sentinel-1 `SLC-BURST` task. Repeat calls replace previous records.
    pub fn record_task_s1_safe_deliverables(
        &mut self,
        request: &StoreTaskS1SafeDeliverablesRequest,
    ) -> Result<(), StoreError> {
        request.validate()?;
        if canonical_utc_identity_timestamp(&request.occurred_at).is_none() {
            return Err(StoreError::invalid(
                "S1 SAFE deliverable timestamp is invalid",
            ));
        }
        let transaction = self
            .connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        crate::runtime::reject_tombstoned_task(&transaction, &request.task_id)?;
        let mut task =
            crate::repository::load_compact_task_connection(&transaction, &request.task_id)?
                .ok_or(StoreError::NotFound)?;
        let output_root = task.snapshot.output_root.as_path();
        if !output_root.is_absolute() {
            return Err(StoreError::invalid(
                "S1 SAFE deliverable output root is not absolute",
            ));
        }
        for deliverable in &request.deliverables {
            let path = std::path::Path::new(&deliverable.path);
            if !path.is_absolute() || !path.starts_with(output_root) {
                return Err(StoreError::invalid(
                    "S1 SAFE deliverable path escapes the task output root",
                ));
            }
        }
        let runtime = &mut task.runtime;
        let expected = runtime.revision;
        let revision = expected
            .checked_add(1)
            .ok_or_else(|| StoreError::invalid("task revision overflow"))?;
        runtime.revision = revision;
        if request.occurred_at > runtime.updated_at {
            runtime.updated_at = request.occurred_at.clone();
        }
        runtime.validate().map_err(StoreError::invalid)?;
        let runtime_json = serde_json::to_string(&*runtime).map_err(StoreError::Corrupt)?;
        let revision_sql = crate::repository::sqlite_integer(revision, "task revision")?;
        let changed = transaction.execute(
            "UPDATE task_runtime SET revision=?1, updated_at=?2, state_json=?3 WHERE task_id=?4 AND revision=?5",
            params![
                revision_sql,
                runtime.updated_at,
                runtime_json,
                request.task_id,
                crate::repository::sqlite_integer(expected, "expected task revision")?
            ],
        )?;
        if changed != 1 {
            return Err(StoreError::RevisionConflict);
        }
        transaction.execute(
            "UPDATE task_history_summary SET revision=?1, updated_at=?2 WHERE task_id=?3",
            params![revision_sql, runtime.updated_at, request.task_id],
        )?;
        transaction.execute(
            "DELETE FROM task_events WHERE task_id = ?1 AND event_type = ?2",
            params![request.task_id, S1_SAFE_DELIVERABLES_EVENT_TYPE],
        )?;
        let payload = serde_json::json!({
            "contract": S1_SAFE_DELIVERABLES_CONTRACT,
            "deliverables": request.deliverables,
        });
        transaction.execute(
            "INSERT INTO task_events(event_id,task_id,sequence,occurred_at,event_type,item_id,payload_json,error_json) VALUES (?1,?2,?3,?4,?5,NULL,?6,NULL)",
            params![
                format!("{}:s1-safe-deliverables", request.task_id),
                request.task_id,
                revision_sql,
                request.occurred_at,
                S1_SAFE_DELIVERABLES_EVENT_TYPE,
                payload.to_string()
            ],
        )?;
        crate::card_summary::refresh_task_card_summary_in_connection(
            &transaction,
            &request.task_id,
            None,
            None,
        )?;
        transaction.commit()?;
        self.invalidate_snapshot_header_cache(&request.task_id);
        Ok(())
    }

    /// Returns whether a Sentinel-1 Burst `.SAFE` synthesis terminal event
    /// (`s1_burst_safe_completed` or `s1_burst_safe_fallback`) has already been
    /// recorded for this task.
    pub fn has_s1_burst_safe_synthesis_event(&self, task_id: &str) -> Result<bool, StoreError> {
        let found: i64 = self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM task_events WHERE task_id = ?1 AND event_type IN ('s1_burst_safe_completed', 's1_burst_safe_fallback'))",
            params![task_id],
            |row| row.get(0),
        )?;
        Ok(found != 0)
    }

    /// Lists completed, non-tombstoned tasks that requested Sentinel-1 `.SAFE`
    /// reconstruction (`s1_reconstruct_safe`) and still lack a terminal
    /// synthesis event (`s1_burst_safe_completed` or `s1_burst_safe_fallback`).
    /// Used by scheduler startup recovery so a shutdown or crash right after
    /// the last burst item finishes never strands `stitch_outcome` in `Planned`.
    pub fn list_completed_tasks_pending_s1_burst_safe_synthesis(
        &self,
    ) -> Result<Vec<String>, StoreError> {
        let mut statement = self.connection.prepare(
            "SELECT r.task_id \
             FROM task_runtime r \
             JOIN task_snapshots s ON s.task_id = r.task_id \
             WHERE r.status = 'completed' \
               AND s.snapshot_json LIKE '%s1_reconstruct_safe%' \
               AND NOT EXISTS ( \
                   SELECT 1 FROM task_tombstones t WHERE t.task_id = r.task_id \
               ) \
               AND NOT EXISTS ( \
                   SELECT 1 FROM task_events e \
                   WHERE e.task_id = r.task_id \
                     AND e.event_type IN ('s1_burst_safe_completed', 's1_burst_safe_fallback') \
               ) \
             ORDER BY r.updated_at ASC, r.task_id ASC",
        )?;
        let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
        let mut pending = Vec::new();
        for row in rows {
            let task_id = row?;
            if crate::core_restore::task_is_actionable(&self.connection, &task_id)? {
                pending.push(task_id);
            }
        }
        Ok(pending)
    }
}

/// Latest recorded reconstructed `.SAFE` deliverables of one task.
pub(crate) fn load_task_s1_safe_deliverables(
    connection: &rusqlite::Connection,
    task_id: &str,
) -> Result<Vec<StoreTaskS1SafeDeliverable>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT payload_json FROM task_events \
         WHERE task_id = ?1 AND event_type = ?2 \
         ORDER BY sequence DESC LIMIT 1",
    )?;
    let mut rows = statement.query(params![task_id, S1_SAFE_DELIVERABLES_EVENT_TYPE])?;
    let Some(row) = rows.next()? else {
        return Ok(Vec::new());
    };
    let payload_json: String = row.get(0)?;
    let payload: serde_json::Value = serde_json::from_str(&payload_json)
        .map_err(|_| StoreError::invalid("S1 SAFE deliverable payload is invalid"))?;
    let deliverables = payload
        .get("deliverables")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| StoreError::invalid("S1 SAFE deliverable payload is invalid"))?;
    deliverables
        .iter()
        .map(|value| {
            serde_json::from_value::<StoreTaskS1SafeDeliverable>(value.clone())
                .map_err(|_| StoreError::invalid("S1 SAFE deliverable payload is invalid"))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_paths_and_zero_burst_count() {
        let valid_path = std::env::temp_dir()
            .join("out")
            .join("S1A_IW_SLC__1SDV.SAFE")
            .to_string_lossy()
            .into_owned();
        let traversal_path = std::env::temp_dir()
            .join("..")
            .join("escape")
            .join("S1A.SAFE")
            .to_string_lossy()
            .into_owned();

        let base = StoreTaskS1SafeDeliverablesRequest {
            task_id: "task-s1".to_owned(),
            occurred_at: "2026-12-20T00:00:00Z".to_owned(),
            deliverables: vec![StoreTaskS1SafeDeliverable {
                path: valid_path,
                group_key: "S1A:12345".to_owned(),
                burst_count: 2,
                subswaths: vec!["IW1".to_owned()],
                polarizations: vec!["VV".to_owned(), "VH".to_owned()],
            }],
        };
        assert!(base.validate().is_ok());

        let zero_bursts = StoreTaskS1SafeDeliverablesRequest {
            deliverables: vec![StoreTaskS1SafeDeliverable {
                burst_count: 0,
                ..base.deliverables[0].clone()
            }],
            ..base.clone()
        };
        assert!(zero_bursts.validate().is_err());

        let relative = StoreTaskS1SafeDeliverablesRequest {
            deliverables: vec![StoreTaskS1SafeDeliverable {
                path: "relative/S1A.SAFE".to_owned(),
                ..base.deliverables[0].clone()
            }],
            ..base.clone()
        };
        assert!(relative.validate().is_err());

        let traversal = StoreTaskS1SafeDeliverablesRequest {
            deliverables: vec![StoreTaskS1SafeDeliverable {
                path: traversal_path,
                ..base.deliverables[0].clone()
            }],
            ..base
        };
        assert!(traversal.validate().is_err());
    }
}
