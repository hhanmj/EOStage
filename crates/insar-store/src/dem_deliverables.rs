//! DEM deliverable truth (schema 44): every DEM file a completed DEM task
//! actually wrote on disk, with its scientific role, exact path and real byte
//! size.
//!
//! A DEM download can produce the raw GeoTIFF plus a WGS84 ellipsoid GeoTIFF
//! and/or a SARscape `_dem` + `.hdr` + `.sml` set.  Recording each generated
//! file here keeps the Download Center truthful: no generated artifact is
//! hidden, and no file that was never written is ever listed.  Rows are written
//! once per item after the native operation succeeded; the read projection in
//! `load_task_page` surfaces them to the frontend.

use rusqlite::params;
use serde::{Deserialize, Serialize};

use crate::{canonical_utc_identity_timestamp, StoreError, TaskStore};

pub const DEM_DELIVERABLES_EVENT_TYPE: &str = "dem_deliverables_v1";
pub const DEM_DELIVERABLES_CONTRACT: &str = "dem_deliverables_v1";

/// Maximum recorded deliverables of one DEM item.
///
/// A supported raw-only multi-tile download writes one GeoTIFF per source
/// tile plus a promoted primary raster, and a converted download adds the
/// ellipsoid GeoTIFF and the SARscape `_dem` + `.hdr` + `.sml` set.  The
/// product admits at most 512 source tiles per request, so the truthful
/// worst case is 512 tiles + primary + ellipsoid + 3 SARscape files = 517;
/// the bound is that plus headroom for future output kinds.
const MAX_DEM_DELIVERABLES: usize = 512 + 8;

const ROLES: &[&str] = &[
    "raw_dem",
    "ellipsoid_dem",
    "sarscape_dem",
    "sarscape_hdr",
    "sarscape_sml",
];

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct StoreTaskDemDeliverable {
    pub role: String,
    pub path: String,
    pub size_bytes: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StoreTaskDemDeliverablesRequest {
    pub task_id: String,
    pub item_id: String,
    pub deliverables: Vec<StoreTaskDemDeliverable>,
    pub occurred_at: String,
}

impl StoreTaskDemDeliverablesRequest {
    pub fn validate(&self) -> Result<(), StoreError> {
        if self.task_id.is_empty()
            || self.task_id.len() > 128
            || self.task_id.trim() != self.task_id
        {
            return Err(StoreError::invalid(
                "DEM deliverable task identity is invalid",
            ));
        }
        if self.item_id.is_empty()
            || self.item_id.len() > 512
            || self.item_id.trim() != self.item_id
        {
            return Err(StoreError::invalid(
                "DEM deliverable item identity is invalid",
            ));
        }
        if self.deliverables.is_empty() || self.deliverables.len() > MAX_DEM_DELIVERABLES {
            return Err(StoreError::invalid("DEM deliverable list is invalid"));
        }
        if self.occurred_at.is_empty() || self.occurred_at.len() > 64 {
            return Err(StoreError::invalid("DEM deliverable timestamp is invalid"));
        }
        for deliverable in &self.deliverables {
            if !ROLES.contains(&deliverable.role.as_str())
                || deliverable.role.trim() != deliverable.role
                || deliverable.path.is_empty()
                || deliverable.path.len() > 4096
                || deliverable.path.trim() != deliverable.path
            {
                return Err(StoreError::invalid(
                    "DEM deliverable role or path is invalid",
                ));
            }
            // Defense-in-depth (Minor-1): recorded DEM deliverable paths must
            // be absolute, must not traverse with `..`, and must be non-empty
            // files with a truthful byte size.
            let path = std::path::Path::new(&deliverable.path);
            if !path.is_absolute()
                || path
                    .components()
                    .any(|component| matches!(component, std::path::Component::ParentDir))
                || deliverable.size_bytes == 0
            {
                return Err(StoreError::invalid(
                    "DEM deliverable path must be absolute, traversal-free and non-empty",
                ));
            }
        }
        Ok(())
    }
}

impl TaskStore {
    /// Record the DEM files one completed DEM item actually wrote.  A repeat
    /// recording for the same item replaces the previous rows, so a retry never
    /// hides or duplicates a deliverable.
    pub fn record_task_dem_deliverables(
        &mut self,
        request: &StoreTaskDemDeliverablesRequest,
    ) -> Result<(), StoreError> {
        request.validate()?;
        if canonical_utc_identity_timestamp(&request.occurred_at).is_none() {
            return Err(StoreError::invalid("DEM deliverable timestamp is invalid"));
        }
        let transaction = self
            .connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        crate::runtime::reject_closed_task(&transaction, &request.task_id)?;
        let mut task =
            crate::repository::load_compact_task_connection(&transaction, &request.task_id)?
                .ok_or(StoreError::NotFound)?;
        if !task
            .snapshot
            .candidates
            .iter()
            .any(|candidate| candidate.item_id == request.item_id)
        {
            return Err(StoreError::invalid(
                "DEM deliverable item is not part of the task",
            ));
        }
        // Defense-in-depth (Minor-1): recorded deliverable paths must stay
        // inside this task's persisted output root; a path outside it is
        // rejected rather than persisted.  The check compares normalized
        // absolute paths and never requires output_root to exist yet.
        let output_root = task.snapshot.output_root.as_path();
        if !output_root.is_absolute() {
            return Err(StoreError::invalid(
                "DEM deliverable output root is not absolute",
            ));
        }
        for deliverable in &request.deliverables {
            let path = std::path::Path::new(&deliverable.path);
            if !path.is_absolute() || !path.starts_with(output_root) {
                return Err(StoreError::invalid(
                    "DEM deliverable path escapes the task output root",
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
            "DELETE FROM task_events WHERE task_id = ?1 AND item_id = ?2 AND event_type = ?3",
            params![
                request.task_id,
                request.item_id,
                DEM_DELIVERABLES_EVENT_TYPE
            ],
        )?;
        let payload = serde_json::json!({
            "contract": DEM_DELIVERABLES_CONTRACT,
            "deliverables": request
                .deliverables
                .iter()
                .map(|deliverable| {
                    serde_json::json!({
                        "role": deliverable.role,
                        "path": deliverable.path,
                        "size_bytes": deliverable.size_bytes,
                    })
                })
                .collect::<Vec<_>>(),
        });
        transaction.execute(
            "INSERT INTO task_events(event_id,task_id,sequence,occurred_at,event_type,item_id,payload_json,error_json) VALUES (?1,?2,?3,?4,?5,?6,?7,NULL)",
            params![
                format!("{}:{}:dem-deliverables", request.task_id, request.item_id),
                request.task_id,
                revision_sql,
                request.occurred_at,
                DEM_DELIVERABLES_EVENT_TYPE,
                request.item_id,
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
}

/// Latest recorded DEM deliverables of one task, grouped by item.
pub(crate) fn load_task_dem_deliverables(
    connection: &rusqlite::Connection,
    task_id: &str,
) -> Result<std::collections::HashMap<String, Vec<StoreTaskDemDeliverable>>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT item_id, payload_json FROM task_events \
         WHERE task_id = ?1 AND event_type = ?2 \
         ORDER BY sequence DESC",
    )?;
    let rows = statement.query_map(params![task_id, DEM_DELIVERABLES_EVENT_TYPE], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut out = std::collections::HashMap::new();
    for row in rows {
        let (item_id, payload_json) = row?;
        if out.contains_key(&item_id) {
            continue;
        }
        let payload: serde_json::Value = serde_json::from_str(&payload_json)
            .map_err(|_| StoreError::invalid("DEM deliverable payload is invalid"))?;
        let deliverables = payload
            .get("deliverables")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| StoreError::invalid("DEM deliverable payload is invalid"))?;
        let parsed = deliverables
            .iter()
            .map(|value| {
                serde_json::from_value::<StoreTaskDemDeliverable>(value.clone())
                    .map_err(|_| StoreError::invalid("DEM deliverable payload is invalid"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        out.insert(item_id, parsed);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_roles_paths_and_sizes() {
        let request = StoreTaskDemDeliverablesRequest {
            task_id: "task".to_owned(),
            item_id: "task:operation".to_owned(),
            occurred_at: "2026-12-31T00:00:00Z".to_owned(),
            deliverables: vec![StoreTaskDemDeliverable {
                role: "thumbnail".to_owned(),
                path: "/tmp/dem.tif".to_owned(),
                size_bytes: 1,
            }],
        };
        assert!(request.validate().is_err());

        let request = StoreTaskDemDeliverablesRequest {
            deliverables: vec![StoreTaskDemDeliverable {
                role: "raw_dem".to_owned(),
                path: "".to_owned(),
                size_bytes: 1,
            }],
            ..request
        };
        assert!(request.validate().is_err());

        let request = StoreTaskDemDeliverablesRequest {
            deliverables: vec![StoreTaskDemDeliverable {
                role: "raw_dem".to_owned(),
                path: "/tmp/dem.tif".to_owned(),
                size_bytes: 0,
            }],
            ..request
        };
        assert!(request.validate().is_err());

        // Minor-1 defense-in-depth: relative paths and `..` traversal are
        // rejected before anything is persisted.
        let request = StoreTaskDemDeliverablesRequest {
            deliverables: vec![StoreTaskDemDeliverable {
                role: "raw_dem".to_owned(),
                path: "relative/dem.tif".to_owned(),
                size_bytes: 1,
            }],
            ..request
        };
        assert!(request.validate().is_err());

        let request = StoreTaskDemDeliverablesRequest {
            deliverables: vec![StoreTaskDemDeliverable {
                role: "raw_dem".to_owned(),
                path: "/tmp/../escape/dem.tif".to_owned(),
                size_bytes: 1,
            }],
            ..request
        };
        assert!(request.validate().is_err());
    }
}
