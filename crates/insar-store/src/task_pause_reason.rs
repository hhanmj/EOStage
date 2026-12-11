use std::collections::HashMap;

use insar_core::{StoreTaskCommand, StoreUpdateTaskRequest, TaskPauseReason, TaskStateCommandKind};
use rusqlite::{params, OptionalExtension, TransactionBehavior};

use crate::{StoreError, StoredTask, TaskStore};

/// Payload key of the typed reason on an engine `pause_task` event.
pub const PAUSE_REASON_PAYLOAD_KEY: &str = "pause_reason";

/// The reason of each listed task that is paused at task level and whose
/// latest `pause_task` event carries one. A later reason-less pause (the
/// user's) replaces it; a resume clears `task_paused`.
const TASK_PAUSE_REASONS_SQL: &str = r#"
    WITH included(task_id) AS (SELECT value FROM json_each(?1)),
         latest AS (
           SELECT e.task_id, MAX(e.sequence) AS sequence
           FROM included i
           JOIN task_events e ON e.task_id = i.task_id
           WHERE e.event_type = 'pause_task'
           GROUP BY e.task_id
         )
    SELECT r.task_id, json_extract(e.payload_json, '$.pause_reason')
    FROM latest l
    JOIN task_runtime r ON r.task_id = l.task_id
    JOIN task_events e ON e.task_id = l.task_id AND e.sequence = l.sequence
    WHERE json_valid(r.state_json)
      AND json_extract(r.state_json, '$.task_paused') = 1
      AND json_valid(e.payload_json)
      AND json_type(e.payload_json, '$.pause_reason') = 'object'
"#;

pub const NETWORK_PAUSE_PAYLOAD_KEY: &str = "network_pause";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoreNetworkPause {
    pub cause: String,
    pub item_ids: Vec<String>,
    pub active_item_ids: Vec<String>,
    pub fingerprint: u64,
    pub resume_count: u64,
    pub last_resume_at: Option<String>,
    pub exhausted: bool,
}

/// Only these causes are eligible for automatic recovery after a route change.
/// Authentication, authorization, disk and request-validation failures never
/// enter this set, even when their text happens to mention a network.
pub fn is_transient_network_pause_cause(cause: &str) -> bool {
    matches!(
        cause,
        "connect" | "proxy" | "dns" | "timeout" | "stream_interrupted"
    )
}

impl TaskStore {
    /// Persist an engine network pause without changing the public pause-reason
    /// schema. The marker lives only on the existing pause_task event payload;
    /// a later ordinary user pause has no marker and therefore clears eligibility.
    pub fn pause_task_for_network(
        &mut self,
        request: &StoreUpdateTaskRequest,
        cause: &str,
        item_id: &str,
        active_item_ids: &[String],
        fingerprint: u64,
    ) -> Result<StoredTask, StoreError> {
        request.validate().map_err(StoreError::invalid)?;
        if request.command.kind != TaskStateCommandKind::PauseTask
            || !request.command.item_ids.is_empty()
            || item_id.trim().is_empty()
            || !is_transient_network_pause_cause(cause)
        {
            return Err(StoreError::invalid("invalid network pause"));
        }
        let mut payload = serde_json::to_value(request).map_err(StoreError::Corrupt)?;
        let object = payload
            .as_object_mut()
            .ok_or_else(|| StoreError::invalid("network pause payload must be an object"))?;
        object.insert(
            NETWORK_PAUSE_PAYLOAD_KEY.to_owned(),
            serde_json::json!(true),
        );
        object.insert("network_cause".to_owned(), serde_json::json!(cause));
        object.insert(
            "network_pause_items".to_owned(),
            serde_json::json!([item_id]),
        );
        object.insert(
            "network_pause_active_items".to_owned(),
            serde_json::json!(active_item_ids),
        );
        object.insert(
            "network_fingerprint".to_owned(),
            serde_json::json!(fingerprint.to_string()),
        );
        let request_json = serde_json::to_string(&payload).map_err(StoreError::Corrupt)?;
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task =
            crate::runtime::update_task_in_transaction(&transaction, request, &request_json)?;
        transaction.commit()?;
        Ok(task)
    }

    pub fn append_network_pause_item(
        &mut self,
        task_id: &str,
        item_id: &str,
    ) -> Result<(), StoreError> {
        if item_id.trim().is_empty() {
            return Err(StoreError::invalid("network pause item is required"));
        }
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let raw: Option<String> = transaction
            .query_row(
                "SELECT payload_json FROM task_events WHERE task_id = ?1 AND event_type = 'pause_task' \
                 ORDER BY sequence DESC LIMIT 1",
                [task_id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(raw) = raw else {
            return Err(StoreError::NotFound);
        };
        let mut payload: serde_json::Value =
            serde_json::from_str(&raw).map_err(StoreError::Corrupt)?;
        if payload
            .get(NETWORK_PAUSE_PAYLOAD_KEY)
            .and_then(serde_json::Value::as_bool)
            != Some(true)
        {
            return Err(StoreError::invalid("latest pause is not a network pause"));
        }
        let items = payload
            .get_mut("network_pause_items")
            .and_then(serde_json::Value::as_array_mut)
            .ok_or_else(|| StoreError::invalid("network pause items are missing"))?;
        if !items.iter().any(|item| item.as_str() == Some(item_id)) {
            items.push(serde_json::json!(item_id));
        }
        let updated = serde_json::to_string(&payload).map_err(StoreError::Corrupt)?;
        transaction.execute(
            "UPDATE task_events SET payload_json = ?1 WHERE task_id = ?2 AND event_type = 'pause_task' \
             AND sequence = (SELECT MAX(sequence) FROM task_events WHERE task_id = ?2 AND event_type = 'pause_task')",
            params![updated, task_id],
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Item 49: attach a diagnostic note (e.g. the tail-retry-exhausted
    /// marker) to the task's latest network pause event, so a failure that
    /// settles into the pause keeps its honest metadata without a
    /// `download_results` write that would delete `download_progress`.
    pub fn append_network_pause_diagnostic(
        &mut self,
        task_id: &str,
        note: &str,
    ) -> Result<(), StoreError> {
        if task_id.trim().is_empty() || note.trim().is_empty() {
            return Err(StoreError::invalid("network pause diagnostic is required"));
        }
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let raw: Option<String> = transaction
            .query_row(
                "SELECT payload_json FROM task_events WHERE task_id = ?1 AND event_type = 'pause_task' \
                 ORDER BY sequence DESC LIMIT 1",
                [task_id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(raw) = raw else {
            return Err(StoreError::NotFound);
        };
        let mut payload: serde_json::Value =
            serde_json::from_str(&raw).map_err(StoreError::Corrupt)?;
        if payload
            .get(NETWORK_PAUSE_PAYLOAD_KEY)
            .and_then(serde_json::Value::as_bool)
            != Some(true)
        {
            return Err(StoreError::invalid("latest pause is not a network pause"));
        }
        if let Some(object) = payload.as_object_mut() {
            object.insert(
                "network_pause_diagnostic".to_owned(),
                serde_json::Value::String(note.to_owned()),
            );
        }
        let updated = serde_json::to_string(&payload).map_err(StoreError::Corrupt)?;
        transaction.execute(
            "UPDATE task_events SET payload_json = ?1 WHERE task_id = ?2 AND event_type = 'pause_task' \
             AND sequence = (SELECT MAX(sequence) FROM task_events WHERE task_id = ?2 AND event_type = 'pause_task')",
            params![updated, task_id],
        )?;
        transaction.commit()?;
        Ok(())
    }

    pub fn resume_network_paused_task(
        &mut self,
        request: &StoreUpdateTaskRequest,
        resume_count: u64,
        resume_item_ids: &[String],
    ) -> Result<StoredTask, StoreError> {
        if request.command.kind != TaskStateCommandKind::ResumeTask {
            return Err(StoreError::invalid("network recovery requires ResumeTask"));
        }
        let mut payload = serde_json::to_value(request).map_err(StoreError::Corrupt)?;
        if let Some(object) = payload.as_object_mut() {
            object.insert(
                "network_resume_count".to_owned(),
                serde_json::json!(resume_count),
            );
        }
        let request_json = serde_json::to_string(&payload).map_err(StoreError::Corrupt)?;
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut task =
            crate::runtime::update_task_in_transaction(&transaction, request, &request_json)?;
        if !resume_item_ids.is_empty() {
            use sha2::{Digest, Sha256};
            let digest = Sha256::digest(request.event_id.as_bytes());
            let item_request = StoreUpdateTaskRequest {
                task_id: request.task_id.clone(),
                expected_revision: task.runtime.revision,
                command: StoreTaskCommand {
                    kind: TaskStateCommandKind::ResumeItems,
                    item_ids: resume_item_ids.to_vec(),
                },
                event_id: format!("proxy-recovery-items-{}-{digest:x}", task.runtime.revision),
                occurred_at: request.occurred_at.clone(),
            };
            let item_json = serde_json::to_string(&item_request).map_err(StoreError::Corrupt)?;
            task = crate::runtime::update_task_in_transaction(
                &transaction,
                &item_request,
                &item_json,
            )?;
        }
        transaction.commit()?;
        Ok(task)
    }

    pub fn mark_network_resume_exhausted(&mut self, task_id: &str) -> Result<(), StoreError> {
        self.connection.execute(
            r#"
            UPDATE task_events SET payload_json = json_set(payload_json,
              '$.network_resume_exhausted', json('true'),
              '$.network_pause_diagnostic', ?2)
            WHERE task_id = ?1 AND event_type = 'pause_task'
              AND sequence = (SELECT MAX(sequence) FROM task_events WHERE task_id = ?1 AND event_type = 'pause_task')
            "#,
            params![task_id, "网络自动恢复已达上限（3 次），请检查网络或代理设置后手动继续"],
        )?;
        Ok(())
    }

    /// Tasks whose latest task-level pause was an engine transient-network
    /// pause. A manual pause, disk pause or resumed task is deliberately absent.
    pub fn load_network_paused_tasks(
        &self,
    ) -> Result<HashMap<String, StoreNetworkPause>, StoreError> {
        let mut statement = self.connection.prepare(
            r#"
            WITH latest AS (
              SELECT task_id, MAX(sequence) AS sequence
              FROM task_events WHERE event_type = 'pause_task' GROUP BY task_id
            )
            SELECT e.task_id, json_extract(e.payload_json, '$.network_cause'),
                   json_extract(e.payload_json, '$.network_pause_items'),
                   json_extract(e.payload_json, '$.network_pause_active_items'),
                   json_extract(e.payload_json, '$.network_fingerprint'),
                   COALESCE((SELECT json_extract(rr.payload_json, '$.network_resume_count')
                     FROM task_events rr WHERE rr.task_id = e.task_id AND rr.event_type = 'resume_task'
                     ORDER BY rr.sequence DESC LIMIT 1), 0),
                   (SELECT rr.occurred_at FROM task_events rr WHERE rr.task_id = e.task_id AND rr.event_type = 'resume_task'
                     ORDER BY rr.sequence DESC LIMIT 1),
                   COALESCE(json_extract(e.payload_json, '$.network_resume_exhausted'), 0)
            FROM latest l
            JOIN task_events e ON e.task_id = l.task_id AND e.sequence = l.sequence
            JOIN task_runtime r ON r.task_id = e.task_id
            WHERE json_extract(r.state_json, '$.task_paused') = 1
              AND json_extract(e.payload_json, '$.network_pause') = 1
              AND COALESCE(json_extract(e.payload_json, '$.network_resume_exhausted'), 0) = 0
            "#,
        )?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?
                    .and_then(|value| value.parse::<u64>().ok()),
                u64::try_from(row.get::<_, i64>(5)?).unwrap_or(0),
                row.get::<_, Option<String>>(6)?,
                row.get::<_, bool>(7)?,
            ))
        })?;
        let mut tasks = HashMap::new();
        for row in rows {
            let (
                task_id,
                cause,
                raw_items,
                raw_active,
                fingerprint,
                resume_count,
                last_resume_at,
                exhausted,
            ) = row?;
            let (Ok(item_ids), Ok(active_item_ids)) = (
                serde_json::from_str::<Vec<String>>(&raw_items),
                serde_json::from_str::<Vec<String>>(&raw_active),
            ) else {
                continue;
            };
            if let Some(fingerprint) = fingerprint {
                if is_transient_network_pause_cause(&cause)
                    && !item_ids.is_empty()
                    && item_ids.iter().all(|item| !item.trim().is_empty())
                {
                    tasks.insert(
                        task_id,
                        StoreNetworkPause {
                            cause,
                            item_ids,
                            active_item_ids,
                            fingerprint,
                            resume_count,
                            last_resume_at,
                            exhausted,
                        },
                    );
                }
            }
        }
        Ok(tasks)
    }
    /// Engine pause with a typed reason. The transition is the user's 暂停
    /// exactly (one IMMEDIATE transaction through the same reducer, revision
    /// bump and `pause_task` event); only the event payload additionally
    /// records `pause_reason`, so the reason survives a restart without a
    /// schema change.
    pub fn pause_task_with_reason(
        &mut self,
        request: &StoreUpdateTaskRequest,
        reason: &TaskPauseReason,
    ) -> Result<StoredTask, StoreError> {
        request.validate().map_err(StoreError::invalid)?;
        reason.validate().map_err(StoreError::invalid)?;
        if request.command.kind != TaskStateCommandKind::PauseTask
            || !request.command.item_ids.is_empty()
        {
            return Err(StoreError::invalid(
                "a pause reason is recorded only on a task-level pause",
            ));
        }
        if request.occurred_at.trim().is_empty() {
            return Err(StoreError::invalid("event timestamp is required"));
        }
        let mut payload = serde_json::to_value(request).map_err(StoreError::Corrupt)?;
        if let Some(object) = payload.as_object_mut() {
            object.insert(
                PAUSE_REASON_PAYLOAD_KEY.to_owned(),
                serde_json::to_value(reason).map_err(StoreError::Corrupt)?,
            );
        }
        let request_json = serde_json::to_string(&payload).map_err(StoreError::Corrupt)?;
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task =
            crate::runtime::update_task_in_transaction(&transaction, request, &request_json)?;
        transaction.commit()?;
        Ok(task)
    }

    /// Reasons for the listed tasks that have one; other tasks are absent. A
    /// reason that no longer parses is dropped for that task only.
    pub fn load_task_pause_reasons(
        &self,
        task_ids: &[String],
    ) -> Result<HashMap<String, TaskPauseReason>, StoreError> {
        if task_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let task_ids_json = serde_json::to_string(task_ids).map_err(StoreError::Corrupt)?;
        let mut statement = self.connection.prepare(TASK_PAUSE_REASONS_SQL)?;
        let rows = statement.query_map(params![task_ids_json], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
        })?;
        let mut reasons = HashMap::new();
        for row in rows {
            let (task_id, raw) = row?;
            if let Some(reason) = raw
                .as_deref()
                .and_then(|raw| serde_json::from_str::<TaskPauseReason>(raw).ok())
                .filter(|reason| reason.validate().is_ok())
            {
                reasons.insert(task_id, reason);
            }
        }
        Ok(reasons)
    }
}
