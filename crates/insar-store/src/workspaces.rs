//! First-class Workspaces, DataMounts, SpatialContext, legacy experiment project
//! import, and Git-friendly `.eostage/workspace.toml` manifest support.

use std::collections::{BTreeMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use rusqlite::{
    params, Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::{StoreError, TaskStore, DEFAULT_WORKSPACE_ID};

pub const DEFAULT_WORKSPACE_NAME: &str = "Default Workspace";
pub const DEFAULT_WORKSPACE_SLUG: &str = "default";
pub const DEFAULT_WORKSPACE_TARGET_ID: &str = "local";
pub const DEFAULT_SCRATCH_MOUNT_ALIAS: &str = "scratch";
pub const DEFAULT_BASEMAP_ID: &str = "arcgisSatellite";
pub const WORKSPACE_MANIFEST_SCHEMA_VERSION: u32 = 1;
pub const WORKSPACE_MANIFEST_REL_PATH: &str = ".eostage/workspace.toml";

const MIGRATION_TIMESTAMP: &str = "1970-01-01T00:00:00Z";
const MAX_ALIAS_LEN: usize = 64;
const MAX_NAME_LEN: usize = 256;
const MAX_SLUG_LEN: usize = 128;
const MAX_URI_LEN: usize = 4096;
const MAX_MANIFEST_BYTES: usize = 512 * 1024;
const ALLOWED_URI_SCHEMES: [&str; 5] = ["file", "s3", "https", "ssh", "gee"];
static MANIFEST_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

pub const SCHEMA_V47_WORKSPACES_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS workspaces (
    workspace_id        TEXT PRIMARY KEY NOT NULL,
    name                TEXT NOT NULL,
    slug                TEXT NOT NULL UNIQUE,
    root_dir            TEXT,
    scratch_root        TEXT NOT NULL,
    default_target_id   TEXT NOT NULL DEFAULT 'local',
    manifest_sha256     TEXT,
    is_default          INTEGER NOT NULL DEFAULT 0 CHECK (is_default IN (0, 1)),
    archived            INTEGER NOT NULL DEFAULT 0 CHECK (archived IN (0, 1)),
    created_at          TEXT NOT NULL,
    updated_at          TEXT NOT NULL
) STRICT;

CREATE UNIQUE INDEX IF NOT EXISTS idx_workspaces_single_default
    ON workspaces (is_default) WHERE is_default = 1;

CREATE TABLE IF NOT EXISTS workspace_data_mounts (
    mount_id            TEXT PRIMARY KEY NOT NULL,
    workspace_id        TEXT NOT NULL REFERENCES workspaces(workspace_id) ON DELETE CASCADE,
    alias               TEXT NOT NULL,
    uri                 TEXT NOT NULL,
    access_mode         TEXT NOT NULL CHECK (access_mode IN ('read_only_mount', 'scratch_root')),
    media_hint          TEXT,
    note                TEXT NOT NULL DEFAULT '',
    created_at          TEXT NOT NULL,
    updated_at          TEXT NOT NULL,
    UNIQUE (workspace_id, alias)
) STRICT;

CREATE INDEX IF NOT EXISTS idx_workspace_data_mounts_ws
    ON workspace_data_mounts (workspace_id, access_mode);

CREATE TABLE IF NOT EXISTS workspace_spatial_contexts (
    workspace_id        TEXT PRIMARY KEY NOT NULL REFERENCES workspaces(workspace_id) ON DELETE CASCADE,
    aoi_name            TEXT NOT NULL DEFAULT '',
    aoi_bbox_json       TEXT,
    aoi_geometry_json   TEXT,
    time_range_json     TEXT,
    active_basemap      TEXT NOT NULL DEFAULT 'arcgisSatellite',
    viewport_json       TEXT,
    extra_context_json  TEXT NOT NULL DEFAULT '{}',
    updated_at          TEXT NOT NULL
) STRICT;
"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DataMountAccessMode {
    ReadOnlyMount,
    ScratchRoot,
}

impl DataMountAccessMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnlyMount => "read_only_mount",
            Self::ScratchRoot => "scratch_root",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, StoreError> {
        match raw.trim() {
            "read_only_mount" => Ok(Self::ReadOnlyMount),
            "scratch_root" => Ok(Self::ScratchRoot),
            other => Err(StoreError::invalid(format!(
                "invalid workspace mount access_mode: {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceRecord {
    pub workspace_id: String,
    pub name: String,
    pub slug: String,
    pub root_dir: Option<String>,
    pub scratch_root: String,
    pub default_target_id: String,
    pub manifest_sha256: Option<String>,
    pub is_default: bool,
    pub archived: bool,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateWorkspaceRequest {
    pub workspace_id: String,
    pub name: String,
    pub slug: String,
    pub root_dir: Option<String>,
    pub scratch_root: String,
    pub default_target_id: Option<String>,
    pub timestamp: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateWorkspaceRequest {
    pub workspace_id: String,
    pub name: Option<String>,
    pub slug: Option<String>,
    pub root_dir: Option<Option<String>>,
    pub scratch_root: Option<String>,
    pub default_target_id: Option<String>,
    pub manifest_sha256: Option<Option<String>>,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceDataMount {
    pub mount_id: String,
    pub workspace_id: String,
    pub alias: String,
    pub uri: String,
    pub access_mode: DataMountAccessMode,
    pub media_hint: Option<String>,
    pub note: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpsertDataMountRequest {
    pub mount_id: String,
    pub workspace_id: String,
    pub alias: String,
    pub uri: String,
    pub access_mode: DataMountAccessMode,
    pub media_hint: Option<String>,
    pub note: String,
    pub timestamp: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSpatialContext {
    pub workspace_id: String,
    pub aoi_name: String,
    pub aoi_bbox_json: Option<String>,
    pub aoi_geometry_json: Option<String>,
    pub time_range_json: Option<String>,
    pub active_basemap: String,
    pub viewport_json: Option<String>,
    pub extra_context_json: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegacyExperimentImportReport {
    pub projects_imported: usize,
    pub items_imported: usize,
    pub items_skipped_existing: usize,
    #[serde(default)]
    pub projects_skipped_malformed: usize,
    #[serde(default)]
    pub items_skipped_malformed: usize,
}

const LEGACY_EXPERIMENT_IMPORT_MARKER_KEY: &str = "legacy_experiment_projects_imported_at";
const MAX_URI_DECODE_SECURITY_ROUNDS: usize = 8;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceManifest {
    pub schema_version: u32,
    pub workspace: WorkspaceManifestSection,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spatial: Option<WorkspaceManifestSpatial>,
    pub paths: WorkspaceManifestPaths,
    #[serde(default)]
    pub mounts: Vec<WorkspaceManifestMount>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compute_local: Option<WorkspaceManifestLocalCompute>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceManifestSection {
    pub id: String,
    pub name: String,
    pub default_target: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceManifestSpatial {
    #[serde(default)]
    pub aoi_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bbox: Option<[f64; 4]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aoi_geojson_rel: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_range: Option<WorkspaceManifestTimeRange>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceManifestTimeRange {
    pub start: String,
    pub end: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceManifestPaths {
    pub scripts_dir: String,
    pub scratch_dir: String,
    pub outputs_dir: String,
    pub lineage_log: String,
}

impl Default for WorkspaceManifestPaths {
    fn default() -> Self {
        Self {
            scripts_dir: "scripts".to_owned(),
            scratch_dir: "scratch".to_owned(),
            outputs_dir: "scratch/outputs".to_owned(),
            lineage_log: ".eostage/lineage.jsonl".to_owned(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceManifestMount {
    pub alias: String,
    pub uri: String,
    pub access: DataMountAccessMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_hint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceManifestLocalCompute {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conda_env: Option<String>,
    pub network_policy: String,
    pub timeout_sec: u64,
}

impl Default for WorkspaceManifestLocalCompute {
    fn default() -> Self {
        Self {
            conda_env: None,
            network_policy: "deny".to_owned(),
            timeout_sec: 600,
        }
    }
}

pub(crate) fn migrate_v46_to_v47(
    transaction: &Transaction<'_>,
    store_path: Option<&Path>,
) -> Result<Vec<PathBuf>, StoreError> {
    transaction.execute_batch(SCHEMA_V47_WORKSPACES_SQL)?;

    let mut post_commit_scratch_dirs: Vec<PathBuf> = Vec::new();
    let default_scratch = default_scratch_root_for_store_path(store_path);
    // Ensure the default Zone-W scratch directory exists on disk for file-backed
    // stores so fresh and v46->v47 upgraded startups report exists_on_disk: true.
    // Skip for in-memory (:memory:) stores so tests never pollute the CWD.
    if store_path
        .and_then(Path::parent)
        .is_some_and(|parent| !parent.as_os_str().is_empty())
    {
        post_commit_scratch_dirs.push(default_scratch.clone());
    }
    let default_scratch_str = default_scratch.to_string_lossy().into_owned();
    let default_scratch_uri = local_path_to_file_uri(&default_scratch);

    // Seed default workspace idempotently.
    let existing_default: Option<String> = transaction
        .query_row(
            "SELECT workspace_id FROM workspaces WHERE is_default = 1 LIMIT 1",
            [],
            |row| row.get(0),
        )
        .optional()?;
    let default_ws_id = if let Some(existing) = existing_default {
        existing
    } else {
        transaction.execute(
            "INSERT OR IGNORE INTO workspaces (
                 workspace_id, name, slug, root_dir, scratch_root, default_target_id,
                 manifest_sha256, is_default, archived, created_at, updated_at
             ) VALUES (?1, ?2, ?3, NULL, ?4, ?5, NULL, 1, 0, ?6, ?6)",
            params![
                DEFAULT_WORKSPACE_ID,
                DEFAULT_WORKSPACE_NAME,
                DEFAULT_WORKSPACE_SLUG,
                default_scratch_str,
                DEFAULT_WORKSPACE_TARGET_ID,
                MIGRATION_TIMESTAMP,
            ],
        )?;
        DEFAULT_WORKSPACE_ID.to_owned()
    };

    // Seed default scratch mount idempotently.
    let scratch_mount_id = format!("mount-{default_ws_id}-scratch");
    transaction.execute(
        "INSERT OR IGNORE INTO workspace_data_mounts (
             mount_id, workspace_id, alias, uri, access_mode, media_hint, note, created_at, updated_at
         ) VALUES (?1, ?2, ?3, ?4, 'scratch_root', NULL, 'Default writable scratch root', ?5, ?5)",
        params![
            scratch_mount_id,
            default_ws_id,
            DEFAULT_SCRATCH_MOUNT_ALIAS,
            default_scratch_uri,
            MIGRATION_TIMESTAMP,
        ],
    )?;

    // Losslessly migrate legacy global singleton spatial state into workspace_spatial_contexts
    // for the default workspace. Never drop workspace_context or standalone_aoi_state here.
    migrate_legacy_spatial_context_tx(transaction, &default_ws_id)?;

    // Idempotently import sibling legacy `experiment_projects.sqlite3` during v46 -> v47
    // migration when present on disk, guarded by a persisted idempotency marker so
    // already-upgraded databases never resurrect user-deleted workspaces. If a transient
    // WAL/lock error occurs, the marker is NOT written so the next open retries cleanly.
    post_commit_scratch_dirs.extend(retry_pending_legacy_experiment_import_in_default_tx(
        transaction,
        store_path,
        &default_ws_id,
    )?);

    transaction.pragma_update(None, "user_version", 47)?;
    Ok(post_commit_scratch_dirs)
}

/// Retries importing sibling `experiment_projects.sqlite3` on an already-v47 store
/// if `experiment_projects.sqlite3` exists on disk and `legacy_experiment_projects_imported_at`
/// was never persisted (for example, because a prior v46->v47 upgrade encountered a
/// transient WAL lock or `SQLITE_BUSY` error).
///
/// Fast-paths with zero write locks when no sibling legacy DB exists or the marker
/// is already persisted.
pub(crate) fn retry_pending_legacy_experiment_import(
    connection: &mut Connection,
) -> Result<(), StoreError> {
    let Some(db_path) = connection
        .path()
        .filter(|path| !path.is_empty() && *path != ":memory:")
        .map(PathBuf::from)
    else {
        return Ok(());
    };
    let legacy_db_path = crate::ExperimentProjectStore::sibling_path_for_task_store(&db_path);
    if !legacy_db_path.is_file() {
        return Ok(());
    }
    let default_ws_id: Option<String> = connection
        .query_row(
            "SELECT workspace_id FROM workspaces WHERE is_default = 1 LIMIT 1",
            [],
            |row| row.get(0),
        )
        .optional()?;
    let Some(default_ws_id) = default_ws_id else {
        return Ok(());
    };
    // Read-only fast-path check before acquiring any SQLite write lock.
    let existing_extra: Option<String> = connection
        .query_row(
            "SELECT extra_context_json FROM workspace_spatial_contexts WHERE workspace_id = ?1",
            [&default_ws_id],
            |row| row.get(0),
        )
        .optional()?;
    let already_imported = existing_extra.is_some_and(|raw| {
        serde_json::from_str::<Value>(&raw)
            .ok()
            .and_then(|v| {
                v.get(LEGACY_EXPERIMENT_IMPORT_MARKER_KEY)
                    .and_then(Value::as_str)
                    .map(|ts| !ts.trim().is_empty())
            })
            .unwrap_or(false)
    });
    if already_imported {
        return Ok(());
    }

    let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let post_commit_dirs =
        retry_pending_legacy_experiment_import_in_default_tx(&tx, Some(&db_path), &default_ws_id)?;
    tx.commit()?;
    for dir in post_commit_dirs {
        if let Err(err) = fs::create_dir_all(&dir) {
            eprintln!(
                "[insar-store] warning: failed to create retried workspace scratch dir '{}': {err}",
                dir.display()
            );
        }
    }
    Ok(())
}

fn retry_pending_legacy_experiment_import_in_default_tx(
    transaction: &Transaction<'_>,
    store_path: Option<&Path>,
    default_ws_id: &str,
) -> Result<Vec<PathBuf>, StoreError> {
    let Some(db_path) = store_path else {
        return Ok(Vec::new());
    };
    let legacy_db_path = crate::ExperimentProjectStore::sibling_path_for_task_store(db_path);
    if !legacy_db_path.is_file() || has_legacy_experiment_import_marker(transaction, default_ws_id)?
    {
        return Ok(Vec::new());
    }
    let store_parent = db_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(strip_windows_verbatim_path_buf);
    match import_legacy_experiment_projects_in_tx(
        transaction,
        store_parent.as_deref(),
        default_ws_id,
        &legacy_db_path,
        MIGRATION_TIMESTAMP,
    ) {
        Ok((_report, imported_scratch_dirs)) => {
            mark_legacy_experiment_import_completed_tx(
                transaction,
                default_ws_id,
                MIGRATION_TIMESTAMP,
            )?;
            Ok(imported_scratch_dirs)
        }
        Err(err) => {
            // Leave `legacy_experiment_projects_imported_at` unset so the next
            // store open retries once the transient WAL/lock condition clears.
            eprintln!(
                "[insar-store] warning: skipping unreadable legacy experiment_projects.sqlite3 during v47 open (will retry on next startup): {err}"
            );
            Ok(Vec::new())
        }
    }
}

fn migrate_legacy_spatial_context_tx(
    transaction: &Transaction<'_>,
    default_ws_id: &str,
) -> Result<(), StoreError> {
    let already_exists: bool = transaction.query_row(
        "SELECT EXISTS(SELECT 1 FROM workspace_spatial_contexts WHERE workspace_id = ?1)",
        [default_ws_id],
        |row| row.get(0),
    )?;
    if already_exists {
        return Ok(());
    }

    let mut aoi_name = String::new();
    let mut aoi_bbox_json: Option<String> = None;
    let mut aoi_geometry_json: Option<String> = None;
    let mut updated_at = MIGRATION_TIMESTAMP.to_owned();
    let mut extra_map = serde_json::Map::new();
    let mut found_legacy = false;
    let mut active_ws_region: Option<(String, String)> = None;

    if table_exists(transaction, "workspace_context")? {
        let legacy_ctx: Option<String> = transaction
            .query_row(
                "SELECT context_json FROM workspace_context WHERE slot = 1",
                [],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(raw) = legacy_ctx {
            found_legacy = true;
            if let Ok(parsed) = serde_json::from_str::<Value>(&raw) {
                if let Some(ts) = parsed.get("updated_at").and_then(Value::as_str) {
                    if !ts.trim().is_empty() {
                        updated_at = ts.to_owned();
                    }
                }
                if let Some(name) = parsed
                    .get("region_name")
                    .and_then(Value::as_str)
                    .or_else(|| parsed.get("project_name").and_then(Value::as_str))
                {
                    if !name.trim().is_empty() {
                        aoi_name = name.to_owned();
                    }
                }
                if let (Some(ws_id), Some(reg_id)) = (
                    parsed.get("workspace_id").and_then(Value::as_str),
                    parsed.get("region_id").and_then(Value::as_str),
                ) {
                    if !ws_id.trim().is_empty() && !reg_id.trim().is_empty() {
                        active_ws_region = Some((ws_id.to_owned(), reg_id.to_owned()));
                    }
                }
                extra_map.insert("legacy_workspace_context".to_owned(), parsed);
            } else {
                extra_map.insert(
                    "legacy_workspace_context_raw".to_owned(),
                    Value::String(raw),
                );
            }
        }
    }

    struct LegacyAoiCandidate {
        display_name: String,
        geometry_json: String,
        bbox_json: String,
        updated_at: String,
    }
    let mut best_aoi: Option<LegacyAoiCandidate> = None;

    if let Some((ref ws_id, ref reg_id)) = active_ws_region {
        if table_exists(transaction, "region_aoi_state")? {
            let reg_row: Option<LegacyAoiCandidate> = transaction
                .query_row(
                    "SELECT display_name, geometry_json, bbox_json, crs, updated_at
                     FROM region_aoi_state WHERE workspace_id = ?1 AND region_id = ?2",
                    params![ws_id, reg_id],
                    |row| {
                        let display_name: String = row.get(0)?;
                        let geometry_json: String = row.get(1)?;
                        let raw_bbox: String = row.get(2)?;
                        let crs: String = row.get(3)?;
                        let ts: String = row.get(4)?;
                        let bbox_json = match serde_json::from_str::<Value>(&raw_bbox) {
                            Ok(Value::Object(mut map)) => {
                                map.entry("crs".to_owned())
                                    .or_insert_with(|| Value::String(crs));
                                Value::Object(map).to_string()
                            }
                            _ => raw_bbox,
                        };
                        Ok(LegacyAoiCandidate {
                            display_name,
                            geometry_json,
                            bbox_json,
                            updated_at: ts,
                        })
                    },
                )
                .optional()?;
            if let Some(cand) = reg_row {
                best_aoi = Some(cand);
            }
        }
    }

    if table_exists(transaction, "standalone_aoi_state")? {
        let aoi_row: Option<LegacyAoiCandidate> = transaction
            .query_row(
                "SELECT geometry_json, display_name, west, south, east, north, crs, updated_at
                 FROM standalone_aoi_state WHERE slot = 1",
                [],
                |row| {
                    let geometry_json: String = row.get(0)?;
                    let display_name: String = row.get(1)?;
                    let west: f64 = row.get(2)?;
                    let south: f64 = row.get(3)?;
                    let east: f64 = row.get(4)?;
                    let north: f64 = row.get(5)?;
                    let crs: String = row.get(6)?;
                    let ts: String = row.get(7)?;
                    Ok(LegacyAoiCandidate {
                        display_name,
                        geometry_json,
                        bbox_json: json!({
                            "west": west,
                            "south": south,
                            "east": east,
                            "north": north,
                            "crs": crs,
                        })
                        .to_string(),
                        updated_at: ts,
                    })
                },
            )
            .optional()?;
        if let Some(standalone) = aoi_row {
            let take_standalone = match best_aoi.as_ref() {
                None => true,
                Some(existing) => standalone.updated_at >= existing.updated_at,
            };
            if take_standalone {
                best_aoi = Some(standalone);
            }
        }
    }

    if let Some(row) = best_aoi {
        found_legacy = true;
        aoi_name = row.display_name;
        aoi_geometry_json = Some(row.geometry_json);
        aoi_bbox_json = Some(row.bbox_json);
        if !row.updated_at.trim().is_empty() {
            updated_at = row.updated_at;
        }
    }

    if found_legacy {
        let extra_context_json = Value::Object(extra_map).to_string();
        transaction.execute(
            "INSERT INTO workspace_spatial_contexts (
                 workspace_id, aoi_name, aoi_bbox_json, aoi_geometry_json,
                 time_range_json, active_basemap, viewport_json, extra_context_json, updated_at
             ) VALUES (?1, ?2, ?3, ?4, NULL, ?5, NULL, ?6, ?7)",
            params![
                default_ws_id,
                aoi_name,
                aoi_bbox_json,
                aoi_geometry_json,
                DEFAULT_BASEMAP_ID,
                extra_context_json,
                updated_at,
            ],
        )?;
    }

    Ok(())
}

pub(crate) fn verify_workspace_schema(connection: &Connection) -> Result<(), StoreError> {
    for table in [
        "workspaces",
        "workspace_data_mounts",
        "workspace_spatial_contexts",
    ] {
        if !table_exists(connection, table)? {
            return Err(StoreError::invalid(format!(
                "workspace schema is incomplete: missing table {table}"
            )));
        }
    }
    let default_count: i64 = connection.query_row(
        "SELECT COUNT(*) FROM workspaces WHERE is_default = 1",
        [],
        |row| row.get(0),
    )?;
    if default_count != 1 {
        return Err(StoreError::invalid(format!(
            "workspace schema requires exactly one default workspace, found {default_count}"
        )));
    }
    for fk_table in ["workspace_data_mounts", "workspace_spatial_contexts"] {
        let sql = format!("PRAGMA foreign_key_check('{fk_table}')");
        let mut stmt = connection.prepare(&sql)?;
        let violation_exists = stmt.exists([])?;
        if violation_exists {
            return Err(StoreError::invalid(format!(
                "workspace schema foreign key check failed on {fk_table}"
            )));
        }
    }
    Ok(())
}

impl TaskStore {
    /// Authoritative default scratch root for the active default workspace.
    pub fn default_workspace_scratch_root(&self) -> Result<String, StoreError> {
        Ok(self.get_default_workspace()?.scratch_root)
    }

    pub fn list_workspaces(
        &self,
        include_archived: bool,
    ) -> Result<Vec<WorkspaceRecord>, StoreError> {
        let sql = if include_archived {
            "SELECT workspace_id, name, slug, root_dir, scratch_root, default_target_id,
                    manifest_sha256, is_default, archived, created_at, updated_at
             FROM workspaces
             ORDER BY is_default DESC, created_at ASC, workspace_id ASC"
        } else {
            "SELECT workspace_id, name, slug, root_dir, scratch_root, default_target_id,
                    manifest_sha256, is_default, archived, created_at, updated_at
             FROM workspaces
             WHERE archived = 0
             ORDER BY is_default DESC, created_at ASC, workspace_id ASC"
        };
        let mut stmt = self.connection.prepare(sql)?;
        let rows = stmt
            .query_map([], map_workspace_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn get_workspace(&self, workspace_id: &str) -> Result<Option<WorkspaceRecord>, StoreError> {
        self.connection
            .query_row(
                "SELECT workspace_id, name, slug, root_dir, scratch_root, default_target_id,
                        manifest_sha256, is_default, archived, created_at, updated_at
                 FROM workspaces WHERE workspace_id = ?1",
                [workspace_id],
                map_workspace_row,
            )
            .optional()
            .map_err(StoreError::from)
    }

    pub fn get_default_workspace(&self) -> Result<WorkspaceRecord, StoreError> {
        self.connection
            .query_row(
                "SELECT workspace_id, name, slug, root_dir, scratch_root, default_target_id,
                        manifest_sha256, is_default, archived, created_at, updated_at
                 FROM workspaces WHERE is_default = 1 LIMIT 1",
                [],
                map_workspace_row,
            )
            .map_err(StoreError::from)
    }

    pub fn create_workspace(
        &mut self,
        req: &CreateWorkspaceRequest,
    ) -> Result<WorkspaceRecord, StoreError> {
        let workspace_id = validate_id(&req.workspace_id, "workspace_id")?;
        let name = validate_name(&req.name)?;
        let slug = validate_slug(&req.slug)?;
        let scratch_root = validate_non_empty_text(&req.scratch_root, "scratch_root", MAX_URI_LEN)?;
        let root_dir = match req.root_dir.as_deref() {
            Some(raw) => Some(validate_non_empty_text(raw, "root_dir", MAX_URI_LEN)?),
            None => None,
        };
        let default_target_id = req
            .default_target_id
            .as_deref()
            .unwrap_or(DEFAULT_WORKSPACE_TARGET_ID)
            .trim();
        validate_id(default_target_id, "default_target_id")?;
        let timestamp = validate_non_empty_text(&req.timestamp, "timestamp", 64)?;

        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO workspaces (
                 workspace_id, name, slug, root_dir, scratch_root, default_target_id,
                 manifest_sha256, is_default, archived, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, 0, 0, ?7, ?7)",
            params![
                workspace_id,
                name,
                slug,
                root_dir,
                scratch_root,
                default_target_id,
                timestamp,
            ],
        )?;
        let record = tx.query_row(
            "SELECT workspace_id, name, slug, root_dir, scratch_root, default_target_id,
                    manifest_sha256, is_default, archived, created_at, updated_at
             FROM workspaces WHERE workspace_id = ?1",
            [workspace_id],
            map_workspace_row,
        )?;
        tx.commit()?;
        Ok(record)
    }

    pub fn update_workspace(
        &mut self,
        req: &UpdateWorkspaceRequest,
    ) -> Result<WorkspaceRecord, StoreError> {
        let updated_at = validate_non_empty_text(&req.updated_at, "updated_at", 64)?;
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut current = tx
            .query_row(
                "SELECT workspace_id, name, slug, root_dir, scratch_root, default_target_id,
                        manifest_sha256, is_default, archived, created_at, updated_at
                 FROM workspaces WHERE workspace_id = ?1",
                [&req.workspace_id],
                map_workspace_row,
            )
            .optional()?
            .ok_or_else(|| StoreError::invalid("workspace does not exist"))?;

        if let Some(ref name) = req.name {
            current.name = validate_name(name)?.to_owned();
        }
        if let Some(ref slug) = req.slug {
            current.slug = validate_slug(slug)?.to_owned();
        }
        if let Some(ref root_dir) = req.root_dir {
            current.root_dir = match root_dir.as_deref() {
                Some(raw) => {
                    Some(validate_non_empty_text(raw, "root_dir", MAX_URI_LEN)?.to_owned())
                }
                None => None,
            };
        }
        if let Some(ref scratch_root) = req.scratch_root {
            current.scratch_root =
                validate_non_empty_text(scratch_root, "scratch_root", MAX_URI_LEN)?.to_owned();
        }
        if let Some(ref target) = req.default_target_id {
            current.default_target_id = validate_id(target, "default_target_id")?.to_owned();
        }
        if let Some(ref sha) = req.manifest_sha256 {
            current.manifest_sha256 = sha.clone();
        }
        current.updated_at = updated_at.to_owned();

        tx.execute(
            "UPDATE workspaces
             SET name = ?2, slug = ?3, root_dir = ?4, scratch_root = ?5,
                 default_target_id = ?6, manifest_sha256 = ?7, updated_at = ?8
             WHERE workspace_id = ?1",
            params![
                current.workspace_id,
                current.name,
                current.slug,
                current.root_dir,
                current.scratch_root,
                current.default_target_id,
                current.manifest_sha256,
                current.updated_at,
            ],
        )?;
        tx.commit()?;
        Ok(current)
    }

    pub fn archive_workspace(
        &mut self,
        workspace_id: &str,
        archived: bool,
        updated_at: &str,
    ) -> Result<WorkspaceRecord, StoreError> {
        let updated_at = validate_non_empty_text(updated_at, "updated_at", 64)?;
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let is_default: Option<i64> = tx
            .query_row(
                "SELECT is_default FROM workspaces WHERE workspace_id = ?1",
                [workspace_id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(is_default) = is_default else {
            return Err(StoreError::invalid("workspace does not exist"));
        };
        if archived && is_default == 1 {
            return Err(StoreError::invalid("cannot archive the default workspace"));
        }
        tx.execute(
            "UPDATE workspaces SET archived = ?2, updated_at = ?3 WHERE workspace_id = ?1",
            params![workspace_id, i64::from(archived), updated_at],
        )?;
        let record = tx.query_row(
            "SELECT workspace_id, name, slug, root_dir, scratch_root, default_target_id,
                    manifest_sha256, is_default, archived, created_at, updated_at
             FROM workspaces WHERE workspace_id = ?1",
            [workspace_id],
            map_workspace_row,
        )?;
        tx.commit()?;
        Ok(record)
    }

    pub fn delete_workspace(&mut self, workspace_id: &str) -> Result<(), StoreError> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let is_default: Option<i64> = tx
            .query_row(
                "SELECT is_default FROM workspaces WHERE workspace_id = ?1",
                [workspace_id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(is_default) = is_default else {
            return Err(StoreError::invalid("workspace does not exist"));
        };
        if is_default == 1 {
            return Err(StoreError::invalid("cannot delete the default workspace"));
        }
        tx.execute(
            "DELETE FROM workspaces WHERE workspace_id = ?1",
            [workspace_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn list_workspace_mounts(
        &self,
        workspace_id: &str,
    ) -> Result<Vec<WorkspaceDataMount>, StoreError> {
        let mut stmt = self.connection.prepare(
            "SELECT mount_id, workspace_id, alias, uri, access_mode, media_hint, note, created_at, updated_at
             FROM workspace_data_mounts
             WHERE workspace_id = ?1
             ORDER BY access_mode ASC, alias ASC, mount_id ASC",
        )?;
        let rows = stmt
            .query_map([workspace_id], map_mount_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn upsert_workspace_mount(
        &mut self,
        req: &UpsertDataMountRequest,
    ) -> Result<WorkspaceDataMount, StoreError> {
        let mount_id = validate_id(&req.mount_id, "mount_id")?;
        let workspace_id = validate_id(&req.workspace_id, "workspace_id")?;
        let alias = validate_mount_alias(&req.alias)?;
        let uri = validate_mount_uri(&req.uri)?;
        let timestamp = validate_non_empty_text(&req.timestamp, "timestamp", 64)?;
        if req.note.chars().any(char::is_control) || req.note.len() > 2048 {
            return Err(StoreError::invalid("workspace mount note is invalid"));
        }
        let media_hint = match req.media_hint.as_deref() {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    if trimmed.len() > 64 || trimmed.chars().any(char::is_control) {
                        return Err(StoreError::invalid("workspace mount media_hint is invalid"));
                    }
                    Some(trimmed.to_owned())
                }
            }
            None => None,
        };

        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let ws_exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM workspaces WHERE workspace_id = ?1)",
            [workspace_id],
            |row| row.get(0),
        )?;
        if !ws_exists {
            return Err(StoreError::invalid("workspace does not exist"));
        }
        tx.execute(
            "INSERT INTO workspace_data_mounts (
                 mount_id, workspace_id, alias, uri, access_mode, media_hint, note, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)
             ON CONFLICT(workspace_id, alias) DO UPDATE SET
                 uri = excluded.uri,
                 access_mode = excluded.access_mode,
                 media_hint = excluded.media_hint,
                 note = excluded.note,
                 updated_at = excluded.updated_at",
            params![
                mount_id,
                workspace_id,
                alias,
                uri,
                req.access_mode.as_str(),
                media_hint,
                req.note,
                timestamp,
            ],
        )?;
        let record = tx.query_row(
            "SELECT mount_id, workspace_id, alias, uri, access_mode, media_hint, note, created_at, updated_at
             FROM workspace_data_mounts
             WHERE workspace_id = ?1 AND alias = ?2",
            params![workspace_id, alias],
            map_mount_row,
        )?;
        tx.commit()?;
        Ok(record)
    }

    pub fn remove_workspace_mount(
        &mut self,
        workspace_id: &str,
        alias_or_mount_id: &str,
    ) -> Result<bool, StoreError> {
        let affected = self.connection.execute(
            "DELETE FROM workspace_data_mounts
             WHERE workspace_id = ?1 AND (alias = ?2 OR mount_id = ?2)",
            params![workspace_id, alias_or_mount_id],
        )?;
        Ok(affected > 0)
    }

    pub fn get_workspace_spatial_context(
        &self,
        workspace_id: &str,
    ) -> Result<Option<WorkspaceSpatialContext>, StoreError> {
        self.connection
            .query_row(
                "SELECT workspace_id, aoi_name, aoi_bbox_json, aoi_geometry_json,
                        time_range_json, active_basemap, viewport_json, extra_context_json, updated_at
                 FROM workspace_spatial_contexts WHERE workspace_id = ?1",
                [workspace_id],
                map_spatial_context_row,
            )
            .optional()
            .map_err(StoreError::from)
    }

    /// Saves spatial context for a workspace. For the default workspace, mirrors
    /// compatible legacy context updates back to `workspace_context (slot = 1)`
    /// inside the same transaction so legacy readers never observe stale data.
    pub fn save_workspace_spatial_context(
        &mut self,
        ctx: &WorkspaceSpatialContext,
    ) -> Result<WorkspaceSpatialContext, StoreError> {
        let workspace_id = validate_id(&ctx.workspace_id, "workspace_id")?;
        if ctx.aoi_name.len() > 512 || ctx.aoi_name.chars().any(char::is_control) {
            return Err(StoreError::invalid("workspace spatial aoi_name is invalid"));
        }
        let active_basemap = validate_non_empty_text(&ctx.active_basemap, "active_basemap", 128)?;
        let updated_at = validate_non_empty_text(&ctx.updated_at, "updated_at", 64)?;
        for (label, maybe_json) in [
            ("aoi_bbox_json", ctx.aoi_bbox_json.as_deref()),
            ("aoi_geometry_json", ctx.aoi_geometry_json.as_deref()),
            ("time_range_json", ctx.time_range_json.as_deref()),
            ("viewport_json", ctx.viewport_json.as_deref()),
            ("extra_context_json", Some(ctx.extra_context_json.as_str())),
        ] {
            if let Some(raw) = maybe_json {
                let parsed: Value = serde_json::from_str(raw).map_err(|_| {
                    StoreError::invalid(format!("workspace spatial {label} must be valid JSON"))
                })?;
                if label == "extra_context_json" && !parsed.is_object() {
                    return Err(StoreError::invalid(
                        "workspace spatial extra_context_json must be a JSON object",
                    ));
                }
            }
        }

        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let is_default: Option<i64> = tx
            .query_row(
                "SELECT is_default FROM workspaces WHERE workspace_id = ?1",
                [workspace_id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(is_default) = is_default else {
            return Err(StoreError::invalid("workspace does not exist"));
        };

        tx.execute(
            "INSERT INTO workspace_spatial_contexts (
                 workspace_id, aoi_name, aoi_bbox_json, aoi_geometry_json,
                 time_range_json, active_basemap, viewport_json, extra_context_json, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(workspace_id) DO UPDATE SET
                 aoi_name = excluded.aoi_name,
                 aoi_bbox_json = excluded.aoi_bbox_json,
                 aoi_geometry_json = excluded.aoi_geometry_json,
                 time_range_json = excluded.time_range_json,
                 active_basemap = excluded.active_basemap,
                 viewport_json = excluded.viewport_json,
                 extra_context_json = excluded.extra_context_json,
                 updated_at = excluded.updated_at",
            params![
                workspace_id,
                ctx.aoi_name,
                ctx.aoi_bbox_json,
                ctx.aoi_geometry_json,
                ctx.time_range_json,
                active_basemap,
                ctx.viewport_json,
                ctx.extra_context_json,
                updated_at,
            ],
        )?;

        // Dual-write shim for Phase 1 backward safety: keep workspace_context (slot=1)
        // in sync when updating the default workspace.
        if is_default == 1 && table_exists(&tx, "workspace_context")? {
            mirror_default_spatial_to_legacy_context_tx(&tx, ctx)?;
        }

        tx.commit()?;
        Ok(ctx.clone())
    }

    /// Losslessly imports all projects and items from a sibling legacy
    /// `experiment_projects.sqlite3` database into `workspaces` and
    /// `workspace_data_mounts` without enforcing the old 32-item cap.
    ///
    /// The legacy database is opened strictly read-only and is never modified
    /// or deleted. Malformed individual project or artifact rows are logged and
    /// skipped rather than aborting the entire transaction. Calling this helper
    /// repeatedly is idempotent.
    pub fn import_legacy_experiment_projects_into_workspaces(
        &mut self,
        legacy_db_path: &Path,
        now: &str,
    ) -> Result<LegacyExperimentImportReport, StoreError> {
        let now = validate_non_empty_text(now, "now", 64)?.to_owned();
        if !legacy_db_path.is_file() {
            return Ok(LegacyExperimentImportReport::default());
        }

        let default_ws = self.get_default_workspace()?;
        let store_parent = self
            .connection
            .path()
            .filter(|p| !p.is_empty() && *p != ":memory:")
            .and_then(|p| Path::new(p).parent())
            .filter(|p| !p.as_os_str().is_empty())
            .map(strip_windows_verbatim_path_buf);

        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (report, created_scratch_dirs) = import_legacy_experiment_projects_in_tx(
            &tx,
            store_parent.as_deref(),
            &default_ws.workspace_id,
            legacy_db_path,
            &now,
        )?;
        mark_legacy_experiment_import_completed_tx(&tx, &default_ws.workspace_id, &now)?;
        tx.commit()?;
        for dir in created_scratch_dirs {
            if let Err(err) = fs::create_dir_all(&dir) {
                eprintln!(
                    "[insar-store] warning: failed to create migrated workspace scratch dir '{}': {err}",
                    dir.display()
                );
            }
        }
        Ok(report)
    }

    pub fn export_workspace_manifest(
        &self,
        workspace_id: &str,
    ) -> Result<WorkspaceManifest, StoreError> {
        let ws = self
            .get_workspace(workspace_id)?
            .ok_or_else(|| StoreError::invalid("workspace does not exist"))?;
        let mounts = self.list_workspace_mounts(workspace_id)?;
        let spatial =
            self.get_workspace_spatial_context(workspace_id)?
                .map(|ctx| {
                    let bbox = ctx.aoi_bbox_json.as_deref().and_then(parse_bbox_json);
                    let time_range = ctx.time_range_json.as_deref().and_then(|raw| {
                        serde_json::from_str::<WorkspaceManifestTimeRange>(raw).ok()
                    });
                    WorkspaceManifestSpatial {
                        aoi_name: ctx.aoi_name,
                        bbox,
                        aoi_geojson_rel: None,
                        time_range,
                    }
                });
        let manifest_mounts = mounts
            .into_iter()
            .filter(|m| m.access_mode == DataMountAccessMode::ReadOnlyMount)
            .map(|m| WorkspaceManifestMount {
                alias: m.alias,
                uri: m.uri,
                access: m.access_mode,
                media_hint: m.media_hint,
                note: (!m.note.is_empty()).then_some(m.note),
            })
            .collect();
        Ok(WorkspaceManifest {
            schema_version: WORKSPACE_MANIFEST_SCHEMA_VERSION,
            workspace: WorkspaceManifestSection {
                id: ws.workspace_id,
                name: ws.name,
                default_target: ws.default_target_id,
            },
            spatial,
            paths: WorkspaceManifestPaths::default(),
            mounts: manifest_mounts,
            compute_local: Some(WorkspaceManifestLocalCompute::default()),
        })
    }

    pub fn write_workspace_manifest_for_workspace(
        &mut self,
        workspace_id: &str,
        updated_at: &str,
    ) -> Result<String, StoreError> {
        let ws = self
            .get_workspace(workspace_id)?
            .ok_or_else(|| StoreError::invalid("workspace does not exist"))?;
        let root_dir = ws
            .root_dir
            .as_deref()
            .ok_or_else(|| StoreError::invalid("workspace has no root_dir configured"))?;
        let mut manifest = self.export_workspace_manifest(workspace_id)?;
        // Preserve manifest-only settings from an existing file on disk so
        // rewriting metadata/mounts/spatial from SQLite never resets user
        // customized [paths], [compute.local], or aoi_geojson_rel.
        if let Some((existing, _)) = read_workspace_manifest(Path::new(root_dir))? {
            manifest.paths = existing.paths;
            manifest.compute_local = existing.compute_local;
            if let (Some(ref mut next_sp), Some(existing_sp)) =
                (&mut manifest.spatial, existing.spatial)
            {
                if next_sp.aoi_geojson_rel.is_none() {
                    next_sp.aoi_geojson_rel = existing_sp.aoi_geojson_rel;
                }
            }
        }
        let sha = write_workspace_manifest_atomic(Path::new(root_dir), &manifest)?;
        self.update_workspace(&UpdateWorkspaceRequest {
            workspace_id: workspace_id.to_owned(),
            name: None,
            slug: None,
            root_dir: None,
            scratch_root: None,
            default_target_id: None,
            manifest_sha256: Some(Some(sha.clone())),
            updated_at: updated_at.to_owned(),
        })?;
        Ok(sha)
    }

    /// Reads `.eostage/workspace.toml` from the workspace's `root_dir` and, if
    /// its SHA-256 differs from `workspaces.manifest_sha256`, imports the updated
    /// metadata and read-only mounts into SQLite. Returns `true` when changes
    /// were applied.
    pub fn sync_workspace_manifest_from_disk(
        &mut self,
        workspace_id: &str,
        updated_at: &str,
    ) -> Result<bool, StoreError> {
        let ws = self
            .get_workspace(workspace_id)?
            .ok_or_else(|| StoreError::invalid("workspace does not exist"))?;
        let Some(root_dir) = ws.root_dir.as_deref() else {
            return Ok(false);
        };
        let Some((manifest, sha)) = read_workspace_manifest(Path::new(root_dir))? else {
            return Ok(false);
        };
        if ws.manifest_sha256.as_deref() == Some(sha.as_str()) {
            return Ok(false);
        }
        let updated_at = validate_non_empty_text(updated_at, "updated_at", 64)?;
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "UPDATE workspaces
             SET name = ?2, default_target_id = ?3, manifest_sha256 = ?4, updated_at = ?5
             WHERE workspace_id = ?1",
            params![
                workspace_id,
                manifest.workspace.name,
                manifest.workspace.default_target,
                sha,
                updated_at,
            ],
        )?;
        tx.execute(
            "DELETE FROM workspace_data_mounts
             WHERE workspace_id = ?1 AND access_mode = 'read_only_mount'",
            [workspace_id],
        )?;
        let ws_hash = &sha256_hex_of_str(workspace_id)[..12];
        for mount in &manifest.mounts {
            let alias_prefix: String = sanitize_alias(&mount.alias).chars().take(32).collect();
            let alias_hash = &sha256_hex_of_str(&mount.alias.to_ascii_lowercase())[..12];
            let mount_id = format!("mnt-{ws_hash}-{alias_prefix}-{alias_hash}");
            tx.execute(
                "INSERT INTO workspace_data_mounts (
                     mount_id, workspace_id, alias, uri, access_mode, media_hint, note, created_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)",
                params![
                    mount_id,
                    workspace_id,
                    mount.alias,
                    mount.uri,
                    mount.access.as_str(),
                    mount.media_hint,
                    mount.note.clone().unwrap_or_default(),
                    updated_at,
                ],
            )?;
        }
        if let Some(ref sp) = manifest.spatial {
            let prev_spatial: Option<(Option<String>, Option<String>)> = tx
                .query_row(
                    "SELECT aoi_bbox_json, aoi_geometry_json
                     FROM workspace_spatial_contexts WHERE workspace_id = ?1",
                    [workspace_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            let prev_bbox = prev_spatial
                .as_ref()
                .and_then(|(raw, _)| raw.as_deref())
                .and_then(parse_bbox_json);
            let next_geometry_json =
                if sp.bbox.is_some() && bboxes_semantically_equal(prev_bbox, sp.bbox) {
                    prev_spatial.and_then(|(_, geom)| geom)
                } else {
                    None
                };
            let bbox_json = sp.bbox.map(|b| {
                json!({
                    "west": b[0],
                    "south": b[1],
                    "east": b[2],
                    "north": b[3],
                    "crs": "EPSG:4326",
                })
                .to_string()
            });
            let time_range_json = sp.time_range.as_ref().map(|tr| {
                json!({
                    "start": tr.start,
                    "end": tr.end,
                })
                .to_string()
            });
            tx.execute(
                "INSERT INTO workspace_spatial_contexts (
                     workspace_id, aoi_name, aoi_bbox_json, aoi_geometry_json,
                     time_range_json, active_basemap, viewport_json, extra_context_json, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, '{}', ?7)
                 ON CONFLICT(workspace_id) DO UPDATE SET
                     aoi_name = excluded.aoi_name,
                     aoi_bbox_json = excluded.aoi_bbox_json,
                     aoi_geometry_json = excluded.aoi_geometry_json,
                     time_range_json = excluded.time_range_json,
                     updated_at = excluded.updated_at",
                params![
                    workspace_id,
                    sp.aoi_name,
                    bbox_json,
                    next_geometry_json,
                    time_range_json,
                    DEFAULT_BASEMAP_ID,
                    updated_at,
                ],
            )?;
            if ws.is_default && table_exists(&tx, "workspace_context")? {
                let synced_ctx = tx.query_row(
                    "SELECT workspace_id, aoi_name, aoi_bbox_json, aoi_geometry_json,
                            time_range_json, active_basemap, viewport_json, extra_context_json, updated_at
                     FROM workspace_spatial_contexts WHERE workspace_id = ?1",
                    [workspace_id],
                    map_spatial_context_row,
                )?;
                mirror_default_spatial_to_legacy_context_tx(&tx, &synced_ctx)?;
            }
        } else {
            // Removing [spatial] from workspace.toml clears AOI/time-range fields while
            // preserving active_basemap, viewport_json, and extra_context_json
            // (including legacy_experiment_projects_imported_at).
            let cleared_rows = tx.execute(
                "UPDATE workspace_spatial_contexts
                 SET aoi_name = '',
                     aoi_bbox_json = NULL,
                     aoi_geometry_json = NULL,
                     time_range_json = NULL,
                     updated_at = ?2
                 WHERE workspace_id = ?1",
                params![workspace_id, updated_at],
            )?;
            if ws.is_default && cleared_rows > 0 && table_exists(&tx, "workspace_context")? {
                let synced_ctx = tx.query_row(
                    "SELECT workspace_id, aoi_name, aoi_bbox_json, aoi_geometry_json,
                            time_range_json, active_basemap, viewport_json, extra_context_json, updated_at
                     FROM workspace_spatial_contexts WHERE workspace_id = ?1",
                    [workspace_id],
                    map_spatial_context_row,
                )?;
                mirror_default_spatial_to_legacy_context_tx(&tx, &synced_ctx)?;
            }
        }
        tx.commit()?;
        Ok(true)
    }
}

impl WorkspaceManifest {
    pub fn validate(&self) -> Result<(), StoreError> {
        if self.schema_version != WORKSPACE_MANIFEST_SCHEMA_VERSION {
            return Err(StoreError::invalid(format!(
                "unsupported workspace manifest schema_version: {}",
                self.schema_version
            )));
        }
        validate_id(&self.workspace.id, "workspace.id")?;
        validate_name(&self.workspace.name)?;
        validate_id(&self.workspace.default_target, "workspace.default_target")?;
        validate_safe_relative_path(&self.paths.scripts_dir, "paths.scripts_dir")?;
        validate_safe_relative_path(&self.paths.scratch_dir, "paths.scratch_dir")?;
        validate_safe_relative_path(&self.paths.outputs_dir, "paths.outputs_dir")?;
        validate_safe_relative_path(&self.paths.lineage_log, "paths.lineage_log")?;
        if let Some(ref spatial) = self.spatial {
            if spatial.aoi_name.len() > 512 || spatial.aoi_name.chars().any(char::is_control) {
                return Err(StoreError::invalid("spatial.aoi_name is invalid"));
            }
            if let Some(ref rel) = spatial.aoi_geojson_rel {
                validate_safe_relative_path(rel, "spatial.aoi_geojson_rel")?;
            }
            if let Some(bbox) = spatial.bbox {
                if bbox.iter().any(|v| !v.is_finite()) || bbox[0] >= bbox[2] || bbox[1] >= bbox[3] {
                    return Err(StoreError::invalid("spatial.bbox is invalid"));
                }
            }
            if let Some(ref tr) = spatial.time_range {
                validate_non_empty_text(&tr.start, "spatial.time_range.start", 64)?;
                validate_non_empty_text(&tr.end, "spatial.time_range.end", 64)?;
            }
        }
        let mut seen_aliases = HashSet::new();
        for mount in &self.mounts {
            let alias = validate_mount_alias(&mount.alias)?;
            if mount.access != DataMountAccessMode::ReadOnlyMount {
                return Err(StoreError::invalid(
                    "workspace manifest mounts must use access = \"read_only_mount\"",
                ));
            }
            if alias.eq_ignore_ascii_case(DEFAULT_SCRATCH_MOUNT_ALIAS) {
                return Err(StoreError::invalid(
                    "workspace manifest mount alias 'scratch' is reserved",
                ));
            }
            if !seen_aliases.insert(alias.to_ascii_lowercase()) {
                return Err(StoreError::invalid(format!(
                    "duplicate mount alias in workspace manifest: {alias}"
                )));
            }
            validate_mount_uri(&mount.uri)?;
            if let Some(ref hint) = mount.media_hint {
                if hint.len() > 64 || hint.chars().any(char::is_control) {
                    return Err(StoreError::invalid("mount media_hint is invalid"));
                }
            }
            if let Some(ref note) = mount.note {
                if note.len() > 2048 || note.chars().any(char::is_control) {
                    return Err(StoreError::invalid("mount note is invalid"));
                }
            }
        }
        if let Some(ref local) = self.compute_local {
            if let Some(ref conda_env) = local.conda_env {
                validate_non_empty_text(conda_env, "compute.local.conda_env", 128)?;
            }
            if local.network_policy != "deny" && local.network_policy != "allow_localhost" {
                return Err(StoreError::invalid(format!(
                    "invalid compute.local.network_policy: {}",
                    local.network_policy
                )));
            }
            if local.timeout_sec == 0 {
                return Err(StoreError::invalid(
                    "compute.local.timeout_sec must be greater than zero",
                ));
            }
        }
        Ok(())
    }

    pub fn to_toml(&self) -> Result<String, StoreError> {
        self.validate()?;
        let mut out = String::new();
        out.push_str(&format!("schema_version = {}\n\n", self.schema_version));
        out.push_str("[workspace]\n");
        out.push_str(&format!("id = {}\n", toml_quote(&self.workspace.id)));
        out.push_str(&format!("name = {}\n", toml_quote(&self.workspace.name)));
        out.push_str(&format!(
            "default_target = {}\n",
            toml_quote(&self.workspace.default_target)
        ));

        if let Some(ref spatial) = self.spatial {
            out.push_str("\n[spatial]\n");
            out.push_str(&format!("aoi_name = {}\n", toml_quote(&spatial.aoi_name)));
            if let Some(bbox) = spatial.bbox {
                out.push_str(&format!(
                    "bbox = [{}, {}, {}, {}]\n",
                    bbox[0], bbox[1], bbox[2], bbox[3]
                ));
            }
            if let Some(ref rel) = spatial.aoi_geojson_rel {
                out.push_str(&format!("aoi_geojson_rel = {}\n", toml_quote(rel)));
            }
            if let Some(ref tr) = spatial.time_range {
                out.push_str(&format!(
                    "time_range = {{ start = {}, end = {} }}\n",
                    toml_quote(&tr.start),
                    toml_quote(&tr.end)
                ));
            }
        }

        out.push_str("\n[paths]\n");
        out.push_str(&format!(
            "scripts_dir = {}\n",
            toml_quote(&self.paths.scripts_dir)
        ));
        out.push_str(&format!(
            "scratch_dir = {}\n",
            toml_quote(&self.paths.scratch_dir)
        ));
        out.push_str(&format!(
            "outputs_dir = {}\n",
            toml_quote(&self.paths.outputs_dir)
        ));
        out.push_str(&format!(
            "lineage_log = {}\n",
            toml_quote(&self.paths.lineage_log)
        ));

        for mount in &self.mounts {
            out.push_str("\n[[mounts]]\n");
            out.push_str(&format!("alias = {}\n", toml_quote(&mount.alias)));
            out.push_str(&format!("uri = {}\n", toml_quote(&mount.uri)));
            out.push_str(&format!("access = {}\n", toml_quote(mount.access.as_str())));
            if let Some(ref hint) = mount.media_hint {
                out.push_str(&format!("media_hint = {}\n", toml_quote(hint)));
            }
            if let Some(ref note) = mount.note {
                out.push_str(&format!("note = {}\n", toml_quote(note)));
            }
        }

        if let Some(ref local) = self.compute_local {
            out.push_str("\n[compute.local]\n");
            if let Some(ref conda_env) = local.conda_env {
                out.push_str(&format!("conda_env = {}\n", toml_quote(conda_env)));
            }
            out.push_str(&format!(
                "network_policy = {}\n",
                toml_quote(&local.network_policy)
            ));
            out.push_str(&format!("timeout_sec = {}\n", local.timeout_sec));
        }

        Ok(out)
    }

    /// Parses the strict TOML v1 subset emitted for `.eostage/workspace.toml`.
    pub fn from_toml(input: &str) -> Result<Self, StoreError> {
        if input.len() > MAX_MANIFEST_BYTES {
            return Err(StoreError::invalid("workspace manifest exceeds size limit"));
        }
        enum Section {
            Root,
            Workspace,
            Spatial,
            Paths,
            Mount,
            ComputeLocal,
        }

        let mut section = Section::Root;
        let mut schema_version: Option<u32> = None;
        let mut ws_id: Option<String> = None;
        let mut ws_name: Option<String> = None;
        let mut ws_target: Option<String> = None;

        let mut has_spatial = false;
        let mut sp_aoi_name = String::new();
        let mut sp_bbox: Option<[f64; 4]> = None;
        let mut sp_geojson_rel: Option<String> = None;
        let mut sp_time_range: Option<WorkspaceManifestTimeRange> = None;

        #[derive(Default)]
        struct PendingMount {
            alias: Option<String>,
            uri: Option<String>,
            access: Option<DataMountAccessMode>,
            media_hint: Option<String>,
            note: Option<String>,
        }

        let mut paths = WorkspaceManifestPaths::default();
        let mut mounts: Vec<WorkspaceManifestMount> = Vec::new();
        let mut current_mount: Option<PendingMount> = None;

        let mut has_compute_local = false;
        let mut compute_local = WorkspaceManifestLocalCompute::default();

        let flush_mount = |pending: &mut Option<PendingMount>,
                           out: &mut Vec<WorkspaceManifestMount>|
         -> Result<(), StoreError> {
            if let Some(m) = pending.take() {
                out.push(WorkspaceManifestMount {
                    alias: m
                        .alias
                        .ok_or_else(|| StoreError::invalid("[[mounts]] entry missing alias"))?,
                    uri: m
                        .uri
                        .ok_or_else(|| StoreError::invalid("[[mounts]] entry missing uri"))?,
                    access: m
                        .access
                        .ok_or_else(|| StoreError::invalid("[[mounts]] entry missing access"))?,
                    media_hint: m.media_hint,
                    note: m.note,
                });
            }
            Ok(())
        };

        for (line_idx, raw_line) in input.lines().enumerate() {
            let line = strip_toml_comment(raw_line).trim();
            if line.is_empty() {
                continue;
            }
            if line.starts_with("[[") && line.ends_with("]]") {
                flush_mount(&mut current_mount, &mut mounts)?;
                let name = line[2..line.len() - 2].trim();
                if name == "mounts" {
                    section = Section::Mount;
                    current_mount = Some(PendingMount::default());
                } else {
                    return Err(StoreError::invalid(format!(
                        "unsupported array table [[{name}]] at line {}",
                        line_idx + 1
                    )));
                }
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                flush_mount(&mut current_mount, &mut mounts)?;
                let name = line[1..line.len() - 1].trim();
                section = match name {
                    "workspace" => Section::Workspace,
                    "spatial" => {
                        has_spatial = true;
                        Section::Spatial
                    }
                    "paths" => Section::Paths,
                    "compute.local" => {
                        has_compute_local = true;
                        Section::ComputeLocal
                    }
                    other => {
                        return Err(StoreError::invalid(format!(
                            "unsupported table [{other}] at line {}",
                            line_idx + 1
                        )));
                    }
                };
                continue;
            }
            let Some((raw_key, raw_val)) = line.split_once('=') else {
                return Err(StoreError::invalid(format!(
                    "expected key = value at line {}",
                    line_idx + 1
                )));
            };
            let key = raw_key.trim();
            let val = raw_val.trim();
            match section {
                Section::Root => {
                    if key == "schema_version" {
                        schema_version = Some(val.parse::<u32>().map_err(|_| {
                            StoreError::invalid(format!(
                                "invalid schema_version at line {}",
                                line_idx + 1
                            ))
                        })?);
                    } else {
                        return Err(StoreError::invalid(format!(
                            "unexpected root key '{key}' at line {}",
                            line_idx + 1
                        )));
                    }
                }
                Section::Workspace => match key {
                    "id" => ws_id = Some(toml_unquote(val)?),
                    "name" => ws_name = Some(toml_unquote(val)?),
                    "default_target" => ws_target = Some(toml_unquote(val)?),
                    other => {
                        return Err(StoreError::invalid(format!(
                            "unexpected [workspace] key '{other}' at line {}",
                            line_idx + 1
                        )));
                    }
                },
                Section::Spatial => match key {
                    "aoi_name" => sp_aoi_name = toml_unquote(val)?,
                    "bbox" => sp_bbox = Some(parse_toml_bbox(val)?),
                    "aoi_geojson_rel" => sp_geojson_rel = Some(toml_unquote(val)?),
                    "time_range" => sp_time_range = Some(parse_toml_time_range(val)?),
                    other => {
                        return Err(StoreError::invalid(format!(
                            "unexpected [spatial] key '{other}' at line {}",
                            line_idx + 1
                        )));
                    }
                },
                Section::Paths => match key {
                    "scripts_dir" => paths.scripts_dir = toml_unquote(val)?,
                    "scratch_dir" => paths.scratch_dir = toml_unquote(val)?,
                    "outputs_dir" => paths.outputs_dir = toml_unquote(val)?,
                    "lineage_log" => paths.lineage_log = toml_unquote(val)?,
                    other => {
                        return Err(StoreError::invalid(format!(
                            "unexpected [paths] key '{other}' at line {}",
                            line_idx + 1
                        )));
                    }
                },
                Section::Mount => {
                    let entry = current_mount
                        .as_mut()
                        .ok_or_else(|| StoreError::invalid("mount entry missing header"))?;
                    match key {
                        "alias" => entry.alias = Some(toml_unquote(val)?),
                        "uri" => entry.uri = Some(toml_unquote(val)?),
                        "access" => {
                            entry.access = Some(DataMountAccessMode::parse(&toml_unquote(val)?)?);
                        }
                        "media_hint" => entry.media_hint = Some(toml_unquote(val)?),
                        "note" => entry.note = Some(toml_unquote(val)?),
                        other => {
                            return Err(StoreError::invalid(format!(
                                "unexpected [[mounts]] key '{other}' at line {}",
                                line_idx + 1
                            )));
                        }
                    }
                }
                Section::ComputeLocal => match key {
                    "conda_env" => compute_local.conda_env = Some(toml_unquote(val)?),
                    "network_policy" => compute_local.network_policy = toml_unquote(val)?,
                    "timeout_sec" => {
                        compute_local.timeout_sec = val.parse::<u64>().map_err(|_| {
                            StoreError::invalid(format!(
                                "invalid timeout_sec at line {}",
                                line_idx + 1
                            ))
                        })?;
                    }
                    other => {
                        return Err(StoreError::invalid(format!(
                            "unexpected [compute.local] key '{other}' at line {}",
                            line_idx + 1
                        )));
                    }
                },
            }
        }
        flush_mount(&mut current_mount, &mut mounts)?;

        let manifest = Self {
            schema_version: schema_version
                .ok_or_else(|| StoreError::invalid("workspace manifest missing schema_version"))?,
            workspace: WorkspaceManifestSection {
                id: ws_id.ok_or_else(|| {
                    StoreError::invalid("workspace manifest missing [workspace].id")
                })?,
                name: ws_name.ok_or_else(|| {
                    StoreError::invalid("workspace manifest missing [workspace].name")
                })?,
                default_target: ws_target.unwrap_or_else(|| DEFAULT_WORKSPACE_TARGET_ID.to_owned()),
            },
            spatial: has_spatial.then_some(WorkspaceManifestSpatial {
                aoi_name: sp_aoi_name,
                bbox: sp_bbox,
                aoi_geojson_rel: sp_geojson_rel,
                time_range: sp_time_range,
            }),
            paths,
            mounts,
            compute_local: has_compute_local.then_some(compute_local),
        };
        manifest.validate()?;
        Ok(manifest)
    }
}

pub fn sha256_hex_of_str(content: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(content.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

pub fn write_workspace_manifest_atomic(
    root_dir: &Path,
    manifest: &WorkspaceManifest,
) -> Result<String, StoreError> {
    let serialized = manifest.to_toml()?;
    let sha = sha256_hex_of_str(&serialized);
    let target = root_dir.join(WORKSPACE_MANIFEST_REL_PATH);
    let parent = target
        .parent()
        .ok_or_else(|| StoreError::invalid("invalid workspace manifest path"))?;
    fs::create_dir_all(parent).map_err(StoreError::Filesystem)?;
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = MANIFEST_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(
        "workspace.toml.tmp.{}.{}.{}",
        std::process::id(),
        nonce,
        seq
    ));
    let write_res = (|| -> Result<(), std::io::Error> {
        let mut file = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        file.write_all(serialized.as_bytes())?;
        file.sync_all()?;
        drop(file);
        replace_manifest_file_atomic(&tmp, &target)?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(StoreError::Filesystem(err));
    }
    Ok(sha)
}

#[cfg(windows)]
fn replace_manifest_file_atomic(tmp: &Path, target: &Path) -> Result<(), std::io::Error> {
    const BACKOFF_MS: [u64; 5] = [10, 20, 40, 80, 120];
    let mut last_err = None;
    for attempt in 0..=BACKOFF_MS.len() {
        match fs::rename(tmp, target) {
            Ok(()) => return Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
                if let Ok(meta) = fs::metadata(target) {
                    let mut perms = meta.permissions();
                    if perms.readonly() {
                        // Windows FILE_ATTRIBUTE_READONLY has no Unix world-writable bit semantics.
                        #[allow(clippy::permissions_set_readonly_false)]
                        perms.set_readonly(false);
                        let _ = fs::set_permissions(target, perms);
                    }
                }
                last_err = Some(err);
                if let Some(&delay_ms) = BACKOFF_MS.get(attempt) {
                    std::thread::sleep(std::time::Duration::from_millis(delay_ms));
                }
            }
            Err(err) => return Err(err),
        }
    }
    Err(last_err.unwrap_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "failed to replace workspace manifest",
        )
    }))
}

#[cfg(not(windows))]
fn replace_manifest_file_atomic(tmp: &Path, target: &Path) -> Result<(), std::io::Error> {
    fs::rename(tmp, target)
}

pub fn read_workspace_manifest(
    root_dir: &Path,
) -> Result<Option<(WorkspaceManifest, String)>, StoreError> {
    let path = root_dir.join(WORKSPACE_MANIFEST_REL_PATH);
    if !path.is_file() {
        return Ok(None);
    }
    let metadata = fs::metadata(&path).map_err(StoreError::Filesystem)?;
    if metadata.len() as usize > MAX_MANIFEST_BYTES {
        return Err(StoreError::invalid("workspace manifest exceeds size limit"));
    }
    let content = fs::read_to_string(&path).map_err(StoreError::Filesystem)?;
    let sha = sha256_hex_of_str(&content);
    let manifest = WorkspaceManifest::from_toml(&content)?;
    Ok(Some((manifest, sha)))
}

fn mirror_default_spatial_to_legacy_context_tx(
    tx: &Transaction<'_>,
    ctx: &WorkspaceSpatialContext,
) -> Result<(), StoreError> {
    // Always read the live slot=1 row first so post-migration project/region
    // changes made via legacy APIs are never clobbered by a stale snapshot.
    let live_raw: Option<String> = tx
        .query_row(
            "SELECT context_json FROM workspace_context WHERE slot = 1",
            [],
            |row| row.get(0),
        )
        .optional()?;
    let candidate_json = if let Some(raw) = live_raw {
        serde_json::from_str::<Value>(&raw).ok()
    } else {
        let extra: Value = serde_json::from_str(&ctx.extra_context_json).unwrap_or(Value::Null);
        extra
            .get("legacy_workspace_context")
            .filter(|v| v.is_object())
            .cloned()
    };
    let Some(candidate) = candidate_json else {
        return Ok(());
    };
    let Ok(mut state) = serde_json::from_value::<insar_core::WorkspaceContextState>(candidate)
    else {
        // Never write an invalid or non-canonical object into workspace_context(slot=1).
        return Ok(());
    };
    state.updated_at = ctx.updated_at.clone();
    if let Some(region_id) = state.region_id.as_deref() {
        let next_name = ctx.aoi_name.trim();
        if !next_name.is_empty() {
            state.region_name = Some(next_name.to_owned());
            for project in &mut state.projects {
                for region in &mut project.regions {
                    if region.region_id == region_id {
                        region.region_name = next_name.to_owned();
                    }
                }
            }
            for region in &mut state.regions {
                if region.region_id == region_id {
                    region.region_name = next_name.to_owned();
                }
            }
        }
    }
    state.validate().map_err(StoreError::invalid)?;
    crate::repository::validate_workspace_context_hierarchy(&state)?;
    let encoded = serde_json::to_string(&state).map_err(StoreError::Corrupt)?;
    tx.execute(
        "INSERT INTO workspace_context(slot, context_json) VALUES (1, ?1)
         ON CONFLICT(slot) DO UPDATE SET context_json = excluded.context_json",
        [encoded],
    )?;
    Ok(())
}

fn has_legacy_experiment_import_marker(
    tx: &Transaction<'_>,
    default_ws_id: &str,
) -> Result<bool, StoreError> {
    let extra_raw: Option<String> = tx
        .query_row(
            "SELECT extra_context_json FROM workspace_spatial_contexts WHERE workspace_id = ?1",
            [default_ws_id],
            |row| row.get(0),
        )
        .optional()?;
    let Some(raw) = extra_raw else {
        return Ok(false);
    };
    let Ok(parsed) = serde_json::from_str::<Value>(&raw) else {
        return Ok(false);
    };
    Ok(parsed
        .get(LEGACY_EXPERIMENT_IMPORT_MARKER_KEY)
        .and_then(Value::as_str)
        .is_some_and(|ts| !ts.trim().is_empty()))
}

fn mark_legacy_experiment_import_completed_tx(
    tx: &Transaction<'_>,
    default_ws_id: &str,
    now: &str,
) -> Result<(), StoreError> {
    let existing: Option<String> = tx
        .query_row(
            "SELECT extra_context_json FROM workspace_spatial_contexts WHERE workspace_id = ?1",
            [default_ws_id],
            |row| row.get(0),
        )
        .optional()?;
    match existing {
        Some(raw) => {
            let mut map = match serde_json::from_str::<Value>(&raw) {
                Ok(Value::Object(obj)) => obj,
                _ => serde_json::Map::new(),
            };
            map.insert(
                LEGACY_EXPERIMENT_IMPORT_MARKER_KEY.to_owned(),
                Value::String(now.to_owned()),
            );
            let encoded = Value::Object(map).to_string();
            tx.execute(
                "UPDATE workspace_spatial_contexts SET extra_context_json = ?1 WHERE workspace_id = ?2",
                params![encoded, default_ws_id],
            )?;
        }
        None => {
            let extra = json!({
                LEGACY_EXPERIMENT_IMPORT_MARKER_KEY: now,
            })
            .to_string();
            tx.execute(
                "INSERT INTO workspace_spatial_contexts (
                     workspace_id, aoi_name, aoi_bbox_json, aoi_geometry_json,
                     time_range_json, active_basemap, viewport_json, extra_context_json, updated_at
                 ) VALUES (?1, '', NULL, NULL, NULL, ?2, NULL, ?3, ?4)",
                params![default_ws_id, DEFAULT_BASEMAP_ID, extra, now],
            )?;
        }
    }
    Ok(())
}

fn parse_bbox_json(raw: &str) -> Option<[f64; 4]> {
    let val = serde_json::from_str::<Value>(raw).ok()?;
    if let Some(arr) = val.as_array() {
        if arr.len() == 4 {
            let bbox = [
                arr[0].as_f64()?,
                arr[1].as_f64()?,
                arr[2].as_f64()?,
                arr[3].as_f64()?,
            ];
            return bbox.iter().all(|v| v.is_finite()).then_some(bbox);
        }
    }
    let bbox = [
        val.get("west")?.as_f64()?,
        val.get("south")?.as_f64()?,
        val.get("east")?.as_f64()?,
        val.get("north")?.as_f64()?,
    ];
    bbox.iter().all(|v| v.is_finite()).then_some(bbox)
}

fn bboxes_semantically_equal(a: Option<[f64; 4]>, b: Option<[f64; 4]>) -> bool {
    const EPSILON: f64 = 1e-9;
    match (a, b) {
        (Some(lhs), Some(rhs)) => lhs
            .iter()
            .zip(rhs.iter())
            .all(|(x, y)| (x - y).abs() <= EPSILON),
        _ => false,
    }
}

fn import_legacy_experiment_projects_in_tx(
    tx: &Transaction<'_>,
    store_parent: Option<&Path>,
    default_ws_id: &str,
    legacy_db_path: &Path,
    now: &str,
) -> Result<(LegacyExperimentImportReport, Vec<PathBuf>), StoreError> {
    if !legacy_db_path.is_file() {
        return Ok((LegacyExperimentImportReport::default(), Vec::new()));
    }

    let legacy = Connection::open_with_flags(legacy_db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let _ = legacy.busy_timeout(std::time::Duration::from_secs(2));
    if !table_exists(&legacy, "experiment_projects")? {
        return Ok((LegacyExperimentImportReport::default(), Vec::new()));
    }

    struct LegacyProject {
        project_id: String,
        title: String,
        aoi_display_name: Option<String>,
        aoi_bbox_json: Option<String>,
        aoi_geojson: Option<String>,
        created_at: String,
        updated_at: String,
    }
    struct LegacyItem {
        item_id: String,
        project_id: String,
        task_id: String,
        provider_id: String,
        dataset_id: String,
        task_type: Option<String>,
        output_root: String,
        primary_artifact_path: String,
        provenance_path: Option<String>,
        size_bytes: i64,
        sha256: String,
        bbox_json: Option<String>,
        license_id: String,
        added_at: String,
    }

    let mut report = LegacyExperimentImportReport::default();
    let mut created_scratch_dirs: Vec<PathBuf> = Vec::new();

    let mut projects: Vec<LegacyProject> = Vec::new();
    {
        let mut stmt = legacy.prepare(
            "SELECT project_id, title, aoi_display_name, aoi_bbox_json, aoi_geojson, created_at, updated_at
             FROM experiment_projects ORDER BY created_at ASC, project_id ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(LegacyProject {
                project_id: row.get(0)?,
                title: row.get(1)?,
                aoi_display_name: row.get(2)?,
                aoi_bbox_json: row.get(3)?,
                aoi_geojson: row.get(4)?,
                created_at: row.get(5)?,
                updated_at: row.get(6)?,
            })
        })?;
        for row_res in rows {
            match row_res {
                Ok(proj) => projects.push(proj),
                Err(err) => {
                    eprintln!(
                        "[insar-store] warning: skipping unreadable legacy experiment project row: {err}"
                    );
                    report.projects_skipped_malformed += 1;
                }
            }
        }
    }

    let mut items: Vec<LegacyItem> = Vec::new();
    if table_exists(&legacy, "experiment_project_items")? {
        let mut stmt = legacy.prepare(
            "SELECT item_id, project_id, task_id, provider_id, dataset_id, task_type,
                    output_root, primary_artifact_path, provenance_path, size_bytes,
                    sha256, bbox_json, license_id, added_at
             FROM experiment_project_items
             ORDER BY project_id ASC, added_at ASC, item_id ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(LegacyItem {
                item_id: row.get(0)?,
                project_id: row.get(1)?,
                task_id: row.get(2)?,
                provider_id: row.get(3)?,
                dataset_id: row.get(4)?,
                task_type: row.get(5)?,
                output_root: row.get(6)?,
                primary_artifact_path: row.get(7)?,
                provenance_path: row.get(8)?,
                size_bytes: row.get(9)?,
                sha256: row.get(10)?,
                bbox_json: row.get(11)?,
                license_id: row.get(12)?,
                added_at: row.get(13)?,
            })
        })?;
        for row_res in rows {
            match row_res {
                Ok(item) => items.push(item),
                Err(err) => {
                    eprintln!(
                        "[insar-store] warning: skipping unreadable legacy experiment item row: {err}"
                    );
                    report.items_skipped_malformed += 1;
                }
            }
        }
    }
    drop(legacy);

    let mut used_slugs: HashSet<String> = {
        let mut stmt = tx.prepare("SELECT slug FROM workspaces")?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        rows.into_iter().map(|s| s.to_ascii_lowercase()).collect()
    };

    for proj in &projects {
        if proj.project_id.trim().is_empty()
            || proj.project_id.chars().any(char::is_control)
            || proj.title.trim().is_empty()
            || proj.title.chars().any(char::is_control)
        {
            eprintln!(
                "[insar-store] warning: skipping malformed legacy experiment project row (id={:?})",
                proj.project_id
            );
            report.projects_skipped_malformed += 1;
            continue;
        }
        let safe_title: String = proj.title.trim().chars().take(MAX_NAME_LEN).collect();
        let safe_created_at =
            if proj.created_at.trim().is_empty() || proj.created_at.chars().any(char::is_control) {
                now
            } else {
                proj.created_at.trim()
            };
        let safe_updated_at =
            if proj.updated_at.trim().is_empty() || proj.updated_at.chars().any(char::is_control) {
                safe_created_at
            } else {
                proj.updated_at.trim()
            };

        tx.execute_batch("SAVEPOINT legacy_exp_project")?;
        let row_result: Result<Option<(String, Option<PathBuf>)>, StoreError> = (|| {
            let mut newly_inserted: Option<(String, Option<PathBuf>)> = None;
            let target_ws_id = if proj.project_id == crate::DEFAULT_EXPERIMENT_PROJECT_ID {
                default_ws_id.to_owned()
            } else {
                let ws_id = format!("ws-exp-{}", sanitize_identifier(&proj.project_id));
                let exists_ws: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM workspaces WHERE workspace_id = ?1)",
                    [&ws_id],
                    |row| row.get(0),
                )?;
                if !exists_ws {
                    let base_slug = format!("exp-{}", sanitize_slug(&proj.project_id));
                    let slug = pick_unique_slug(&base_slug, &used_slugs);
                    let scratch = store_parent
                        .map(|p| p.join("workspaces").join(&ws_id).join("scratch"))
                        .unwrap_or_else(|| {
                            PathBuf::from("workspaces").join(&ws_id).join("scratch")
                        });
                    let scratch_str = scratch.to_string_lossy().into_owned();
                    let scratch_uri = local_path_to_file_uri(&scratch);
                    let scratch_mount_id = format!("mount-{ws_id}-scratch");
                    tx.execute(
                        "INSERT INTO workspaces (
                             workspace_id, name, slug, root_dir, scratch_root, default_target_id,
                             manifest_sha256, is_default, archived, created_at, updated_at
                         ) VALUES (?1, ?2, ?3, NULL, ?4, ?5, NULL, 0, 0, ?6, ?7)",
                        params![
                            ws_id,
                            safe_title,
                            slug,
                            scratch_str,
                            DEFAULT_WORKSPACE_TARGET_ID,
                            safe_created_at,
                            safe_updated_at,
                        ],
                    )?;
                    tx.execute(
                        "INSERT OR IGNORE INTO workspace_data_mounts (
                             mount_id, workspace_id, alias, uri, access_mode, media_hint, note, created_at, updated_at
                         ) VALUES (?1, ?2, ?3, ?4, 'scratch_root', NULL, 'Default writable scratch root', ?5, ?6)",
                        params![
                            scratch_mount_id,
                            ws_id,
                            DEFAULT_SCRATCH_MOUNT_ALIAS,
                            scratch_uri,
                            safe_created_at,
                            safe_updated_at,
                        ],
                    )?;
                    let disk_scratch = store_parent.map(|_| scratch);
                    newly_inserted = Some((slug, disk_scratch));
                }
                ws_id
            };

            let has_spatial_row: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM workspace_spatial_contexts WHERE workspace_id = ?1)",
                [&target_ws_id],
                |row| row.get(0),
            )?;
            if !has_spatial_row
                && (proj.aoi_display_name.is_some()
                    || proj.aoi_bbox_json.is_some()
                    || proj.aoi_geojson.is_some())
            {
                let extra = json!({
                    "migrated_from_legacy_exp_at": now,
                    "legacy_project_id": proj.project_id,
                })
                .to_string();
                tx.execute(
                    "INSERT INTO workspace_spatial_contexts (
                         workspace_id, aoi_name, aoi_bbox_json, aoi_geometry_json,
                         time_range_json, active_basemap, viewport_json, extra_context_json, updated_at
                     ) VALUES (?1, ?2, ?3, ?4, NULL, ?5, NULL, ?6, ?7)",
                    params![
                        target_ws_id,
                        proj.aoi_display_name.clone().unwrap_or_default(),
                        proj.aoi_bbox_json,
                        proj.aoi_geojson,
                        DEFAULT_BASEMAP_ID,
                        extra,
                        safe_updated_at,
                    ],
                )?;
            }
            Ok(newly_inserted)
        })();
        match row_result {
            Ok(newly_inserted) => {
                tx.execute_batch("RELEASE SAVEPOINT legacy_exp_project")?;
                if let Some((slug, disk_scratch)) = newly_inserted {
                    used_slugs.insert(slug.to_ascii_lowercase());
                    if let Some(dir) = disk_scratch {
                        created_scratch_dirs.push(dir);
                    }
                    report.projects_imported += 1;
                }
            }
            Err(err) => {
                let _ = tx.execute_batch(
                    "ROLLBACK TO SAVEPOINT legacy_exp_project; RELEASE SAVEPOINT legacy_exp_project;",
                );
                eprintln!(
                    "[insar-store] warning: skipping malformed legacy experiment project {}: {err}",
                    proj.project_id
                );
                report.projects_skipped_malformed += 1;
            }
        }
    }

    // Import every valid item without any 32-item truncation cap.
    let mut used_aliases_by_ws: BTreeMap<String, HashSet<String>> = BTreeMap::new();
    for item in &items {
        if item.item_id.trim().is_empty() || item.item_id.chars().any(char::is_control) {
            eprintln!(
                "[insar-store] warning: skipping malformed legacy experiment item row (id={:?})",
                item.item_id
            );
            report.items_skipped_malformed += 1;
            continue;
        }

        let uri = match normalize_legacy_artifact_uri(&item.primary_artifact_path) {
            Ok(uri) => uri,
            Err(err) => {
                eprintln!(
                    "[insar-store] warning: skipping malformed legacy experiment item {} ({:?}): {err}",
                    item.item_id, item.primary_artifact_path
                );
                report.items_skipped_malformed += 1;
                continue;
            }
        };

        let candidate_ws_id = if item.project_id == crate::DEFAULT_EXPERIMENT_PROJECT_ID
            || item.project_id.trim().is_empty()
            || item.project_id.chars().any(char::is_control)
        {
            default_ws_id.to_owned()
        } else {
            format!("ws-exp-{}", sanitize_identifier(&item.project_id))
        };
        let ws_exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM workspaces WHERE workspace_id = ?1)",
            [&candidate_ws_id],
            |row| row.get(0),
        )?;
        let target_ws_id = if ws_exists {
            candidate_ws_id
        } else {
            // Preserve orphaned legacy items under the default workspace rather
            // than tripping workspace_data_mounts foreign-key checks.
            default_ws_id.to_owned()
        };

        let mount_id = format!("mount-exp-{}", sanitize_identifier(&item.item_id));
        let exists_mount: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM workspace_data_mounts WHERE mount_id = ?1)",
            [&mount_id],
            |row| row.get(0),
        )?;
        if exists_mount {
            report.items_skipped_existing += 1;
            continue;
        }

        let safe_added_at =
            if item.added_at.trim().is_empty() || item.added_at.chars().any(char::is_control) {
                now
            } else {
                item.added_at.trim()
            };

        let used = used_aliases_by_ws
            .entry(target_ws_id.clone())
            .or_insert_with(|| {
                let mut set = HashSet::new();
                if let Ok(mut stmt) =
                    tx.prepare("SELECT alias FROM workspace_data_mounts WHERE workspace_id = ?1")
                {
                    if let Ok(rows) = stmt.query_map([&target_ws_id], |row| row.get::<_, String>(0))
                    {
                        for alias in rows.flatten() {
                            set.insert(alias);
                        }
                    }
                }
                set
            });
        let base_alias = format!("exp_{}", sanitize_alias(&item.task_id));
        let alias = pick_unique_alias(&base_alias, used);

        let note = json!({
            "legacy_project_id": item.project_id,
            "legacy_item_id": item.item_id,
            "task_id": item.task_id,
            "provider_id": item.provider_id,
            "dataset_id": item.dataset_id,
            "task_type": item.task_type,
            "output_root": item.output_root,
            "provenance_path": item.provenance_path,
            "size_bytes": item.size_bytes,
            "sha256": item.sha256,
            "bbox_json": item.bbox_json,
            "license_id": item.license_id,
            "migrated_from_legacy_exp_at": now,
        })
        .to_string();

        tx.execute_batch("SAVEPOINT legacy_exp_item")?;
        let insert_res = tx.execute(
            "INSERT INTO workspace_data_mounts (
                 mount_id, workspace_id, alias, uri, access_mode, media_hint, note, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, 'read_only_mount', ?5, ?6, ?7, ?7)",
            params![
                mount_id,
                target_ws_id,
                alias,
                uri,
                item.task_type,
                note,
                safe_added_at,
            ],
        );
        match insert_res {
            Ok(_) => {
                tx.execute_batch("RELEASE SAVEPOINT legacy_exp_item")?;
                used.insert(alias);
                report.items_imported += 1;
            }
            Err(err) => {
                let _ = tx.execute_batch(
                    "ROLLBACK TO SAVEPOINT legacy_exp_item; RELEASE SAVEPOINT legacy_exp_item;",
                );
                eprintln!(
                    "[insar-store] warning: skipping malformed legacy experiment item {}: {err}",
                    item.item_id
                );
                report.items_skipped_malformed += 1;
            }
        }
    }

    Ok((report, created_scratch_dirs))
}

#[derive(Debug, PartialEq, Eq)]
enum WindowsPathClassification<'a> {
    Local(&'a str),
    Unc,
    DeviceNamespace,
}

fn classify_and_strip_windows_verbatim(raw: &str) -> WindowsPathClassification<'_> {
    // Handle Windows verbatim UNC prefix: `\\?\UNC\...` or `//?/UNC/...` (case-insensitive UNC).
    if let Some(rest) = raw
        .strip_prefix(r"\\?\")
        .or_else(|| raw.strip_prefix("//?/"))
    {
        let rest_bytes = rest.as_bytes();
        if rest_bytes.len() >= 4
            && rest_bytes[..3].eq_ignore_ascii_case(b"UNC")
            && matches!(rest_bytes[3], b'\\' | b'/')
        {
            return WindowsPathClassification::Unc;
        }
        // Verbatim drive path: `\\?\C:\...` or `\\?\C:` or `//?/C:/...`.
        if rest_bytes.len() >= 2
            && rest_bytes[0].is_ascii_alphabetic()
            && rest_bytes[1] == b':'
            && (rest_bytes.len() == 2 || matches!(rest_bytes[2], b'\\' | b'/'))
        {
            return WindowsPathClassification::Local(rest);
        }
        return WindowsPathClassification::DeviceNamespace;
    }
    if raw.starts_with(r"\\.\") || raw.starts_with("//./") {
        return WindowsPathClassification::DeviceNamespace;
    }
    if raw.starts_with(r"\\") || raw.starts_with("//") {
        return WindowsPathClassification::Unc;
    }
    WindowsPathClassification::Local(raw)
}

fn strip_windows_verbatim_path_buf(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    match classify_and_strip_windows_verbatim(&raw) {
        WindowsPathClassification::Local(stripped) if stripped.len() != raw.len() => {
            PathBuf::from(stripped)
        }
        _ => path.to_path_buf(),
    }
}

fn percent_encode_file_uri_path(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '/' | '-' | '_' | '.' | '~' | ':') {
            out.push(ch);
        } else {
            let mut buf = [0u8; 4];
            for byte in ch.encode_utf8(&mut buf).bytes() {
                use std::fmt::Write as _;
                let _ = write!(out, "%{byte:02X}");
            }
        }
    }
    out
}

fn default_scratch_root_for_store_path(store_path: Option<&Path>) -> PathBuf {
    match store_path.and_then(Path::parent) {
        Some(parent) if !parent.as_os_str().is_empty() => strip_windows_verbatim_path_buf(parent)
            .join("workspaces")
            .join(DEFAULT_WORKSPACE_ID)
            .join("scratch"),
        _ => PathBuf::from("workspaces")
            .join(DEFAULT_WORKSPACE_ID)
            .join("scratch"),
    }
}

fn local_path_to_file_uri(path: &Path) -> String {
    let raw_str = path.to_string_lossy();
    let stripped = match classify_and_strip_windows_verbatim(&raw_str) {
        WindowsPathClassification::Local(s) => s,
        _ => raw_str.as_ref(),
    };
    let raw = stripped.replace('\\', "/");
    let encoded = percent_encode_file_uri_path(&raw);
    if encoded.starts_with('/') {
        format!("file://{encoded}")
    } else {
        format!("file:///{encoded}")
    }
}

fn map_workspace_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<WorkspaceRecord> {
    Ok(WorkspaceRecord {
        workspace_id: row.get(0)?,
        name: row.get(1)?,
        slug: row.get(2)?,
        root_dir: row.get(3)?,
        scratch_root: row.get(4)?,
        default_target_id: row.get(5)?,
        manifest_sha256: row.get(6)?,
        is_default: row.get::<_, i64>(7)? == 1,
        archived: row.get::<_, i64>(8)? == 1,
        created_at: row.get(9)?,
        updated_at: row.get(10)?,
    })
}

fn map_mount_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<WorkspaceDataMount> {
    let mode_raw: String = row.get(4)?;
    let access_mode = match mode_raw.as_str() {
        "scratch_root" => DataMountAccessMode::ScratchRoot,
        _ => DataMountAccessMode::ReadOnlyMount,
    };
    Ok(WorkspaceDataMount {
        mount_id: row.get(0)?,
        workspace_id: row.get(1)?,
        alias: row.get(2)?,
        uri: row.get(3)?,
        access_mode,
        media_hint: row.get(5)?,
        note: row.get(6)?,
        created_at: row.get(7)?,
        updated_at: row.get(8)?,
    })
}

fn map_spatial_context_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<WorkspaceSpatialContext> {
    Ok(WorkspaceSpatialContext {
        workspace_id: row.get(0)?,
        aoi_name: row.get(1)?,
        aoi_bbox_json: row.get(2)?,
        aoi_geometry_json: row.get(3)?,
        time_range_json: row.get(4)?,
        active_basemap: row.get(5)?,
        viewport_json: row.get(6)?,
        extra_context_json: row.get(7)?,
        updated_at: row.get(8)?,
    })
}

fn table_exists(connection: &Connection, name: &str) -> Result<bool, StoreError> {
    connection
        .query_row(
            "SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = ?1",
            [name],
            |_| Ok(()),
        )
        .optional()
        .map(|row| row.is_some())
        .map_err(StoreError::from)
}

fn validate_non_empty_text<'a>(
    raw: &'a str,
    field: &str,
    max_len: usize,
) -> Result<&'a str, StoreError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > max_len || trimmed.chars().any(char::is_control) {
        return Err(StoreError::invalid(format!("invalid workspace {field}")));
    }
    Ok(trimmed)
}

fn validate_id<'a>(raw: &'a str, field: &str) -> Result<&'a str, StoreError> {
    let trimmed = validate_non_empty_text(raw, field, 128)?;
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
    {
        return Err(StoreError::invalid(format!(
            "invalid characters in workspace {field}"
        )));
    }
    if trimmed.contains("..") {
        return Err(StoreError::invalid(format!(
            "workspace {field} must not contain '..'"
        )));
    }
    Ok(trimmed)
}

fn validate_name(raw: &str) -> Result<&str, StoreError> {
    validate_non_empty_text(raw, "name", MAX_NAME_LEN)
}

fn validate_slug(raw: &str) -> Result<&str, StoreError> {
    let trimmed = validate_non_empty_text(raw, "slug", MAX_SLUG_LEN)?;
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
    {
        return Err(StoreError::invalid(
            "workspace slug must use lowercase ASCII letters, digits, '-' or '_'",
        ));
    }
    Ok(trimmed)
}

fn validate_mount_alias(raw: &str) -> Result<&str, StoreError> {
    let trimmed = validate_non_empty_text(raw, "mount alias", MAX_ALIAS_LEN)?;
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(StoreError::invalid(
            "workspace mount alias must use ASCII letters, digits, '_' or '-'",
        ));
    }
    Ok(trimmed)
}

fn uri_hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn reject_encoded_controls_uri(input: &str) -> Result<(), StoreError> {
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (uri_hex_val(bytes[i + 1]), uri_hex_val(bytes[i + 2])) {
                let decoded = (hi << 4) | lo;
                if decoded <= 0x1F || decoded == 0x7F {
                    return Err(StoreError::invalid(
                        "workspace mount uri contains percent-encoded control character",
                    ));
                }
                i += 3;
                continue;
            }
        }
        i += 1;
    }
    Ok(())
}

fn strict_percent_decode_file_uri_segment(seg: &str) -> Result<String, StoreError> {
    let bytes = seg.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(StoreError::invalid(
                    "file mount uri contains malformed percent-encoding escape",
                ));
            }
            let (Some(hi), Some(lo)) = (uri_hex_val(bytes[i + 1]), uri_hex_val(bytes[i + 2]))
            else {
                return Err(StoreError::invalid(
                    "file mount uri contains malformed percent-encoding escape",
                ));
            };
            let decoded = (hi << 4) | lo;
            if decoded <= 0x1F || decoded == 0x7F || decoded == b'/' || decoded == b'\\' {
                return Err(StoreError::invalid(
                    "workspace mount uri contains percent-encoded control or separator character",
                ));
            }
            out.push(decoded);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    let decoded = String::from_utf8(out).map_err(|_| {
        StoreError::invalid("file mount uri percent-decoded path is not valid UTF-8")
    })?;
    if decoded.chars().any(char::is_control) {
        return Err(StoreError::invalid(
            "file mount uri decoded path contains control characters",
        ));
    }
    if decoded == ".." {
        return Err(StoreError::invalid(
            "workspace mount uri must not contain path traversal segments",
        ));
    }
    Ok(decoded)
}

fn decode_valid_uri_percent_once(seg: &str) -> Result<(String, bool), StoreError> {
    let bytes = seg.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut changed = false;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (uri_hex_val(bytes[i + 1]), uri_hex_val(bytes[i + 2])) {
                let decoded = (hi << 4) | lo;
                if decoded <= 0x1F || decoded == 0x7F || decoded == b'/' || decoded == b'\\' {
                    return Err(StoreError::invalid(
                        "workspace mount uri contains percent-encoded control or separator character",
                    ));
                }
                out.push(decoded);
                changed = true;
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    Ok((String::from_utf8_lossy(&out).into_owned(), changed))
}

fn reject_encoded_and_traversal_uri_segment(seg: &str) -> Result<(), StoreError> {
    if seg == ".." {
        return Err(StoreError::invalid(
            "workspace mount uri must not contain path traversal segments",
        ));
    }
    let mut current = seg.to_owned();
    for _ in 0..MAX_URI_DECODE_SECURITY_ROUNDS {
        let (next, changed) = decode_valid_uri_percent_once(&current)?;
        if next == ".." {
            return Err(StoreError::invalid(
                "workspace mount uri must not contain path traversal segments",
            ));
        }
        if !changed {
            return Ok(());
        }
        current = next;
    }
    Err(StoreError::invalid(
        "workspace mount uri contains excessive nested percent-encoding",
    ))
}

fn reject_encoded_and_traversal_uri(path: &str) -> Result<(), StoreError> {
    reject_encoded_controls_uri(path)?;
    for seg in path.split(['/', '\\']) {
        reject_encoded_and_traversal_uri_segment(seg)?;
    }
    Ok(())
}

fn validate_mount_uri(raw: &str) -> Result<&str, StoreError> {
    let trimmed = validate_non_empty_text(raw, "mount uri", MAX_URI_LEN)?;
    let Some((scheme, rest)) = trimmed.split_once("://") else {
        return Err(StoreError::invalid(
            "workspace mount uri must include a scheme (file://, s3://, https://, ssh://, gee://)",
        ));
    };
    let scheme_lower = scheme.to_ascii_lowercase();
    if !ALLOWED_URI_SCHEMES.contains(&scheme_lower.as_str()) {
        return Err(StoreError::invalid(format!(
            "unsupported workspace mount uri scheme: {scheme}"
        )));
    }
    if rest.is_empty() {
        return Err(StoreError::invalid("workspace mount uri body is empty"));
    }
    reject_encoded_controls_uri(rest)?;
    if scheme_lower == "file" {
        let path_part = if let Some(stripped) = rest.strip_prefix("localhost/") {
            format!("/{stripped}")
        } else if rest.starts_with('/') {
            rest.to_owned()
        } else {
            return Err(StoreError::invalid(
                "file mount uri must use an empty or localhost authority",
            ));
        };
        let normalized = path_part.replace('\\', "/");
        if normalized.starts_with("//") || normalized == "/" {
            return Err(StoreError::invalid(
                "file mount uri must not use UNC/remote paths or be empty",
            ));
        }
        reject_encoded_and_traversal_uri(&normalized)?;
        let mut decoded_segments = Vec::new();
        for seg in normalized.split('/') {
            let decoded = strict_percent_decode_file_uri_segment(seg)?;
            reject_encoded_and_traversal_uri_segment(&decoded)?;
            decoded_segments.push(decoded);
        }
        let decoded_path = decoded_segments.join("/");
        if decoded_path.starts_with("//") || decoded_path == "/" || decoded_path.trim().is_empty() {
            return Err(StoreError::invalid(
                "file mount uri must not use UNC/remote paths or be empty",
            ));
        }
        return Ok(trimmed);
    }
    let without_frag = rest.split('#').next().unwrap_or(rest);
    let path_part = without_frag.split('?').next().unwrap_or(without_frag);
    if scheme_lower == "ssh" {
        let Some((authority, remote_path)) = path_part.split_once('/') else {
            return Err(StoreError::invalid("ssh mount uri is missing remote path"));
        };
        if remote_path.trim().is_empty() {
            return Err(StoreError::invalid("ssh mount uri remote path is empty"));
        }
        let (user_opt, host_port) = match authority.split_once('@') {
            Some((u, hp)) => (Some(u), hp),
            None => (None, authority),
        };
        if let Some(user) = user_opt {
            if user.is_empty()
                || user.starts_with('-')
                || !user
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
            {
                return Err(StoreError::invalid("ssh mount uri user is invalid"));
            }
        }
        let host = match host_port.rsplit_once(':') {
            Some((h, _)) if !host_port.ends_with(']') => h,
            _ => host_port,
        };
        let valid_host =
            if let Some(inner) = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
                !inner.is_empty()
                    && inner
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() || matches!(b, b':' | b'.'))
            } else {
                !host.is_empty()
                    && !host.starts_with('-')
                    && host
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
            };
        if !valid_host {
            return Err(StoreError::invalid("ssh mount uri host is invalid"));
        }
        reject_encoded_and_traversal_uri(remote_path)?;
        return Ok(trimmed);
    }
    reject_encoded_and_traversal_uri(path_part)?;
    Ok(trimmed)
}

fn normalize_legacy_artifact_uri(raw_path: &str) -> Result<String, StoreError> {
    let trimmed = validate_non_empty_text(raw_path, "legacy artifact path", MAX_URI_LEN)?;
    if let Some((scheme, rest)) = trimmed.split_once("://") {
        let scheme_lower = scheme.to_ascii_lowercase();
        if scheme_lower == "file" {
            validate_mount_uri(trimmed)?;
            let path_part = if let Some(stripped) = rest.strip_prefix("localhost/") {
                format!("/{stripped}")
            } else {
                rest.to_owned()
            };
            let normalized = path_part.replace('\\', "/");
            let mut decoded_segments = Vec::new();
            for seg in normalized.split('/') {
                decoded_segments.push(strict_percent_decode_file_uri_segment(seg)?);
            }
            let decoded_path = decoded_segments.join("/");
            let decoded_bytes = decoded_path.as_bytes();
            let clean_local = if decoded_bytes.len() == 3
                && decoded_bytes[0] == b'/'
                && decoded_bytes[1].is_ascii_alphabetic()
                && decoded_bytes[2] == b':'
            {
                format!("{}/", &decoded_path[1..])
            } else if decoded_bytes.len() >= 4
                && decoded_bytes[0] == b'/'
                && decoded_bytes[1].is_ascii_alphabetic()
                && decoded_bytes[2] == b':'
                && decoded_bytes[3] == b'/'
            {
                decoded_path[1..].to_owned()
            } else {
                decoded_path
            };
            let canonical = local_path_to_file_uri(Path::new(&clean_local));
            validate_mount_uri(&canonical)?;
            return Ok(canonical);
        }
        validate_mount_uri(trimmed)?;
        return Ok(trimmed.to_owned());
    }

    let stripped = match classify_and_strip_windows_verbatim(trimmed) {
        WindowsPathClassification::Local(local) => local,
        WindowsPathClassification::Unc => {
            return Err(StoreError::invalid(
                "legacy artifact path must not use a UNC share path",
            ));
        }
        WindowsPathClassification::DeviceNamespace => {
            return Err(StoreError::invalid(
                "legacy artifact path must not use a Windows device namespace path",
            ));
        }
    };

    let normalized = stripped.replace('\\', "/");
    let is_abs = normalized.starts_with('/');
    let bytes = normalized.as_bytes();
    let (win_drive, rest) = if bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes.len() == 2 || bytes[2] == b'/')
    {
        (Some(&normalized[..2]), &normalized[2..])
    } else {
        (None, normalized.as_str())
    };
    if !is_abs && win_drive.is_none() {
        return Err(StoreError::invalid(
            "legacy artifact path must be an absolute path",
        ));
    }

    let mut stack: Vec<&str> = Vec::new();
    for seg in rest.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            if stack.pop().is_none() {
                return Err(StoreError::invalid(
                    "legacy artifact path contains unresolvable '..' traversal",
                ));
            }
            continue;
        }
        stack.push(seg);
    }

    let clean = if let Some(drive) = win_drive {
        if stack.is_empty() {
            format!("{drive}/")
        } else {
            format!("{drive}/{}", stack.join("/"))
        }
    } else {
        if stack.is_empty() {
            return Err(StoreError::invalid("legacy artifact path is empty"));
        }
        format!("/{}", stack.join("/"))
    };

    let uri = local_path_to_file_uri(Path::new(&clean));
    validate_mount_uri(&uri)?;
    Ok(uri)
}

fn pick_unique_slug(base: &str, used_lower: &HashSet<String>) -> String {
    let clipped: String = base.chars().take(MAX_SLUG_LEN).collect();
    if !used_lower.contains(&clipped.to_ascii_lowercase()) {
        return clipped;
    }
    for suffix in 2..=100_000 {
        let suffix_str = format!("-{suffix}");
        let prefix_len = MAX_SLUG_LEN.saturating_sub(suffix_str.len());
        let candidate = format!(
            "{}{}",
            clipped.chars().take(prefix_len).collect::<String>(),
            suffix_str
        );
        if !used_lower.contains(&candidate.to_ascii_lowercase()) {
            return candidate;
        }
    }
    clipped
}

fn validate_safe_relative_path(raw: &str, field: &str) -> Result<(), StoreError> {
    let trimmed = validate_non_empty_text(raw, field, 256)?;
    if trimmed.starts_with('/') || trimmed.starts_with('\\') || trimmed.contains(':') {
        return Err(StoreError::invalid(format!(
            "workspace manifest {field} must be a relative path"
        )));
    }
    if trimmed.split(['/', '\\']).any(|seg| seg == "..") {
        return Err(StoreError::invalid(format!(
            "workspace manifest {field} must not contain '..'"
        )));
    }
    Ok(())
}

fn sanitize_identifier(raw: &str) -> String {
    let mut out = String::new();
    let mut altered = false;
    for ch in raw.chars() {
        if out.len() >= 96 {
            altered = true;
            break;
        }
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch);
        } else {
            out.push('_');
            altered = true;
        }
    }
    if out.is_empty() {
        return "item".to_owned();
    }
    if altered {
        // Append an 8-hex deterministic SHA-256 suffix whenever non-ASCII or
        // special characters are replaced (or truncated) so equal-length CJK
        // IDs like "武汉实验" and "林芝实验" never collide into "ws-exp-____".
        let suffix = &sha256_hex_of_str(raw)[..8];
        out.truncate(87);
        out.push('-');
        out.push_str(suffix);
    }
    out
}

fn sanitize_slug(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push('-');
        }
        if out.len() >= 96 {
            break;
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        "project".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn sanitize_alias(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push('_');
        }
        if out.len() >= 48 {
            break;
        }
    }
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        "item".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn pick_unique_alias(base: &str, used: &HashSet<String>) -> String {
    let clipped: String = base.chars().take(MAX_ALIAS_LEN).collect();
    if !used.contains(&clipped) {
        return clipped;
    }
    for suffix in 2..=100_000 {
        let suffix_str = format!("_{suffix}");
        let prefix_len = MAX_ALIAS_LEN.saturating_sub(suffix_str.len());
        let candidate = format!(
            "{}{}",
            clipped.chars().take(prefix_len).collect::<String>(),
            suffix_str
        );
        if !used.contains(&candidate) {
            return candidate;
        }
    }
    clipped
}

fn toml_quote(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('"');
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn toml_unquote(raw: &str) -> Result<String, StoreError> {
    let trimmed = raw.trim();
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        let inner = &trimmed[1..trimmed.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                match chars.next() {
                    Some('\\') => out.push('\\'),
                    Some('"') => out.push('"'),
                    Some('n') => out.push('\n'),
                    Some('r') => out.push('\r'),
                    Some('t') => out.push('\t'),
                    Some(other) => {
                        return Err(StoreError::invalid(format!(
                            "unsupported TOML escape sequence \\{other}"
                        )));
                    }
                    None => {
                        return Err(StoreError::invalid("unterminated escape sequence in TOML"));
                    }
                }
            } else {
                out.push(ch);
            }
        }
        Ok(out)
    } else if trimmed.len() >= 2 && trimmed.starts_with('\'') && trimmed.ends_with('\'') {
        Ok(trimmed[1..trimmed.len() - 1].to_owned())
    } else {
        Err(StoreError::invalid(format!(
            "expected quoted TOML string, got: {trimmed}"
        )))
    }
}

fn strip_toml_comment(line: &str) -> &str {
    let mut in_double = false;
    let mut in_single = false;
    let mut escape = false;
    for (idx, ch) in line.char_indices() {
        if escape {
            escape = false;
            continue;
        }
        if in_double {
            if ch == '\\' {
                escape = true;
            } else if ch == '"' {
                in_double = false;
            }
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            continue;
        }
        match ch {
            '"' => in_double = true,
            '\'' => in_single = true,
            '#' => return &line[..idx],
            _ => {}
        }
    }
    line
}

fn parse_toml_bbox(raw: &str) -> Result<[f64; 4], StoreError> {
    let trimmed = raw.trim();
    if !trimmed.starts_with('[') || !trimmed.ends_with(']') {
        return Err(StoreError::invalid("spatial.bbox must be a TOML array"));
    }
    let parts: Vec<&str> = trimmed[1..trimmed.len() - 1]
        .split(',')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    if parts.len() != 4 {
        return Err(StoreError::invalid(
            "spatial.bbox must contain exactly 4 numbers",
        ));
    }
    let mut bbox = [0.0_f64; 4];
    for (i, part) in parts.iter().enumerate() {
        bbox[i] = part
            .parse::<f64>()
            .map_err(|_| StoreError::invalid("spatial.bbox contains a non-numeric value"))?;
    }
    Ok(bbox)
}

fn split_toml_inline_entries(inner: &str) -> Vec<&str> {
    let mut entries = Vec::new();
    let mut in_double = false;
    let mut in_single = false;
    let mut escape = false;
    let mut start = 0;
    for (idx, ch) in inner.char_indices() {
        if escape {
            escape = false;
            continue;
        }
        if in_double {
            if ch == '\\' {
                escape = true;
            } else if ch == '"' {
                in_double = false;
            }
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            continue;
        }
        match ch {
            '"' => in_double = true,
            '\'' => in_single = true,
            ',' => {
                entries.push(&inner[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    entries.push(&inner[start..]);
    entries
}

fn parse_toml_time_range(raw: &str) -> Result<WorkspaceManifestTimeRange, StoreError> {
    let trimmed = raw.trim();
    if !trimmed.starts_with('{') || !trimmed.ends_with('}') {
        return Err(StoreError::invalid(
            "spatial.time_range must be an inline TOML table",
        ));
    }
    let mut start: Option<String> = None;
    let mut end: Option<String> = None;
    for pair in split_toml_inline_entries(&trimmed[1..trimmed.len() - 1]) {
        let pair = pair.trim();
        if pair.is_empty() {
            continue;
        }
        let Some((k, v)) = pair.split_once('=') else {
            return Err(StoreError::invalid(
                "invalid entry in spatial.time_range inline table",
            ));
        };
        match k.trim() {
            "start" => start = Some(toml_unquote(v)?),
            "end" => end = Some(toml_unquote(v)?),
            other => {
                return Err(StoreError::invalid(format!(
                    "unexpected key '{other}' in spatial.time_range"
                )));
            }
        }
    }
    Ok(WorkspaceManifestTimeRange {
        start: start.ok_or_else(|| StoreError::invalid("spatial.time_range missing start"))?,
        end: end.ok_or_else(|| StoreError::invalid("spatial.time_range missing end"))?,
    })
}

#[cfg(test)]
mod unit_tests {
    use super::*;

    #[test]
    fn local_path_to_file_uri_percent_encodes_cjk_spaces_and_special_chars() {
        assert_eq!(
            local_path_to_file_uri(Path::new(
                "/mnt/researcher/林芝滑坡研究区/My EO Research/data#1?v=2_100%.tif"
            )),
            "file:///mnt/researcher/%E6%9E%97%E8%8A%9D%E6%BB%91%E5%9D%A1%E7%A0%94%E7%A9%B6%E5%8C%BA/My%20EO%20Research/data%231%3Fv%3D2_100%25.tif"
        );
        assert_eq!(
            local_path_to_file_uri(Path::new(r"\\?\C:\科研\武汉 2026\dem.tif")),
            "file:///C:/%E7%A7%91%E7%A0%94/%E6%AD%A6%E6%B1%89%202026/dem.tif"
        );
    }

    #[test]
    fn normalize_legacy_artifact_uri_strips_windows_verbatim_and_rejects_unc_and_traversal() {
        assert_eq!(
            normalize_legacy_artifact_uri(r"\\?\C:\科研\武汉 2026\scene.tif").unwrap(),
            "file:///C:/%E7%A7%91%E7%A0%94/%E6%AD%A6%E6%B1%89%202026/scene.tif"
        );
        assert_eq!(
            normalize_legacy_artifact_uri(r"//?/D:/My Research/sub/../dem.tif").unwrap(),
            "file:///D:/My%20Research/dem.tif"
        );
        assert_eq!(
            normalize_legacy_artifact_uri("file:///mnt/researcher/My Research/林芝.tif").unwrap(),
            "file:///mnt/researcher/My%20Research/%E6%9E%97%E8%8A%9D.tif"
        );
        assert_eq!(
            normalize_legacy_artifact_uri(
                "file:///mnt/researcher/My%20Research/%E6%9E%97%E8%8A%9D.tif"
            )
            .unwrap(),
            "file:///mnt/researcher/My%20Research/%E6%9E%97%E8%8A%9D.tif"
        );
        // Must reject UNC, verbatim UNC, device paths, drive-root escape, and relative paths.
        for bad in [
            r"\\?\UNC\server\share\scene.tif",
            r"//?/UNC/server/share/scene.tif",
            r"\\server\share\scene.tif",
            r"\\.\PhysicalDrive0",
            r"C:\..\Windows\evil.tif",
            "../../escape.tif",
            "outputs/scene.tif",
            "a/b/../dem.tif",
            r"C:relative\dem.tif",
            "   ",
        ] {
            assert!(
                normalize_legacy_artifact_uri(bad).is_err(),
                "expected rejection for legacy artifact path: {bad}"
            );
        }
    }

    #[test]
    fn validate_mount_uri_rejects_double_encoded_traversal_and_malformed_percent() {
        for bad in [
            "file:///safe/%252e%252e/etc/passwd",
            "file:///safe/%252fetc/passwd",
            "file:///safe/%2500.tif",
            "file:///safe/bad%2.tif",
            "file:///safe/bad%ZZ.tif",
            "file:///safe/%FF%FE.tif",
        ] {
            assert!(
                validate_mount_uri(bad).is_err(),
                "expected rejection for mount URI: {bad}"
            );
        }
        assert!(validate_mount_uri("file:///safe/report_100%25.tif").is_ok());
        assert!(
            validate_mount_uri("file:///C:/%E7%A7%91%E7%A0%94/%E6%AD%A6%E6%B1%89%202026/data")
                .is_ok()
        );
    }

    #[test]
    fn migrate_v46_to_v47_in_memory_does_not_fail_or_create_relative_dir() {
        let mut conn = Connection::open_in_memory().unwrap();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        let pending_dirs = migrate_v46_to_v47(&tx, None).unwrap();
        assert!(pending_dirs.is_empty());
        verify_workspace_schema(&tx).unwrap();
        tx.commit().unwrap();
    }
}
