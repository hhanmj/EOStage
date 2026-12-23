//! Cancel frozen orbit companions atomically with their parent task.

use insar_core::{StoreTaskCommand, StoreUpdateTaskRequest, TaskStateCommandKind};
use rusqlite::Transaction;
use sha2::{Digest, Sha256};

use crate::{runtime::update_task_in_transaction, StoreError};

pub(crate) fn cancel_companion_orbits(
    transaction: &Transaction<'_>,
    parent: &StoreUpdateTaskRequest,
) -> Result<Vec<String>, StoreError> {
    let companions = {
        let mut statement = transaction.prepare(
            "SELECT s.task_id, r.revision FROM task_snapshots s \
             JOIN task_runtime r ON r.task_id = s.task_id \
             WHERE s.provider_id = 'sentinel1.orbit' \
             AND json_extract(s.snapshot_json, '$.operation.kind') = 'orbit' \
             AND json_extract(s.snapshot_json, '$.operation.approved_worker_operation') = 'orbit_download' \
             AND json_extract(s.snapshot_json, '$.operation.payload.source_task_id') = ?1 \
             AND r.status IN ('queued', 'running', 'paused', 'interrupted') \
             AND NOT EXISTS (SELECT 1 FROM task_history h WHERE h.task_id = s.task_id) \
             AND NOT EXISTS (SELECT 1 FROM task_tombstones t WHERE t.task_id = s.task_id)",
        )?;
        let rows = statement.query_map([&parent.task_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })?;
        rows.collect::<Result<Vec<_>, _>>()?
    };
    let mut changed = Vec::with_capacity(companions.len());
    for (task_id, revision) in companions {
        let event_hash = Sha256::digest(format!("{}\0{task_id}", parent.event_id).as_bytes());
        let request = StoreUpdateTaskRequest {
            task_id: task_id.clone(),
            expected_revision: u64::try_from(revision)
                .map_err(|_| StoreError::invalid("invalid companion revision"))?,
            command: StoreTaskCommand {
                kind: TaskStateCommandKind::CancelTask,
                item_ids: vec![],
            },
            event_id: format!("companion-cancel-{event_hash:x}"),
            occurred_at: parent.occurred_at.clone(),
        };
        let request_json = serde_json::to_string(&request).map_err(StoreError::Corrupt)?;
        update_task_in_transaction(transaction, &request, &request_json)?;
        changed.push(task_id);
    }
    Ok(changed)
}
