use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use insar_store::{
    read_workspace_manifest, write_workspace_manifest_atomic, CreateWorkspaceRequest,
    DataMountAccessMode, ExperimentProjectStore, ExperimentProjectUpsertItem, TaskStore,
    UpsertDataMountRequest, WorkspaceManifest, WorkspaceManifestLocalCompute,
    WorkspaceManifestMount, WorkspaceManifestPaths, WorkspaceManifestSection,
    WorkspaceManifestSpatial, WorkspaceManifestTimeRange, WorkspaceSpatialContext,
    DEFAULT_EXPERIMENT_PROJECT_ID, DEFAULT_WORKSPACE_ID, STORE_SCHEMA_VERSION,
    WORKSPACE_MANIFEST_REL_PATH, WORKSPACE_MANIFEST_SCHEMA_VERSION,
};
use rusqlite::{params, Connection};
use serde_json::{json, Value};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(1);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "insar-store-ws-v47-{label}-{}-{id}-{nonce}",
            std::process::id()
        ));
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn sample_polygon_geojson() -> String {
    json!({
        "type": "Polygon",
        "coordinates": [[
            [112.90, 39.75],
            [113.85, 39.75],
            [113.85, 40.35],
            [112.90, 40.35],
            [112.90, 39.75]
        ]]
    })
    .to_string()
}

fn sample_legacy_workspace_context(region_name: &str, updated_at: &str) -> String {
    json!({
        "schema_version": 1,
        "workspace_id": DEFAULT_WORKSPACE_ID,
        "workspace_root": "",
        "workspace_name": "Legacy Workspace",
        "project_id": "project-legacy-1",
        "project_name": "Legacy Project",
        "region_id": "region-legacy-1",
        "region_name": region_name,
        "revision": 3,
        "updated_at": updated_at,
        "projects": [{
            "workspace_id": DEFAULT_WORKSPACE_ID,
            "project_id": "project-legacy-1",
            "project_name": "Legacy Project",
            "safe_name": "legacy-project",
            "regions": [{
                "project_id": "project-legacy-1",
                "region_id": "region-legacy-1",
                "region_name": region_name,
                "safe_name": "legacy-region"
            }]
        }],
        "regions": [{
            "project_id": "project-legacy-1",
            "region_id": "region-legacy-1",
            "region_name": region_name,
            "safe_name": "legacy-region"
        }]
    })
    .to_string()
}

#[test]
fn fresh_store_initializes_v47_with_default_workspace_and_scratch_mount() {
    let dir = TempDir::new("fresh");
    let db_path = dir.path().join("store.sqlite3");
    let store = TaskStore::open(&db_path).unwrap();

    assert_eq!(STORE_SCHEMA_VERSION, 47);
    assert_eq!(store.health().unwrap().schema_version, 47);

    let tables = store.table_names().unwrap();
    for required in [
        "workspaces",
        "workspace_data_mounts",
        "workspace_spatial_contexts",
    ] {
        assert!(
            tables.iter().any(|t| t == required),
            "missing table {required}"
        );
    }

    let default_ws = store.get_default_workspace().unwrap();
    assert_eq!(default_ws.workspace_id, DEFAULT_WORKSPACE_ID);
    assert_eq!(default_ws.slug, "default");
    assert!(default_ws.is_default);
    assert!(!default_ws.archived);
    assert_eq!(
        store.default_workspace_scratch_root().unwrap(),
        default_ws.scratch_root
    );

    let mounts = store
        .list_workspace_mounts(&default_ws.workspace_id)
        .unwrap();
    assert_eq!(mounts.len(), 1);
    assert_eq!(mounts[0].alias, "scratch");
    assert_eq!(mounts[0].access_mode, DataMountAccessMode::ScratchRoot);
}

#[test]
fn upgrade_from_v46_migrates_spatial_state_and_keeps_dual_write_shim() {
    let dir = TempDir::new("upgrade-v46");
    let db_path = dir.path().join("store.sqlite3");

    {
        let _store = TaskStore::open(&db_path).unwrap();
    }

    // Downgrade fixture to simulate a pre-v47 database holding legacy singleton rows.
    let raw_polygon = sample_polygon_geojson();
    let legacy_ctx = sample_legacy_workspace_context("Datong Basin", "2026-10-01T12:00:00Z");
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "DROP TABLE IF EXISTS workspace_spatial_contexts;
             DROP TABLE IF EXISTS workspace_data_mounts;
             DROP TABLE IF EXISTS workspaces;",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO workspace_context(slot, context_json) VALUES (1, ?1)
             ON CONFLICT(slot) DO UPDATE SET context_json = excluded.context_json",
            [&legacy_ctx],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO standalone_aoi_state(
                 slot, revision, source_kind, geometry_json, west, south, east, north, crs, display_name, updated_at
             ) VALUES (1, 2, 'manual_polygon', ?1, 112.90, 39.75, 113.85, 40.35, 'EPSG:4326', 'Datong Polygon', '2026-10-02T08:30:00Z')
             ON CONFLICT(slot) DO UPDATE SET
                 geometry_json = excluded.geometry_json,
                 display_name = excluded.display_name,
                 updated_at = excluded.updated_at",
            [&raw_polygon],
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 46).unwrap();
    }

    let mut store = TaskStore::open_existing(&db_path).unwrap();
    assert_eq!(store.health().unwrap().schema_version, 47);

    let migrated = store
        .get_workspace_spatial_context(DEFAULT_WORKSPACE_ID)
        .unwrap()
        .expect("spatial context should be migrated");
    assert_eq!(migrated.aoi_name, "Datong Polygon");
    assert_eq!(
        migrated.aoi_geometry_json.as_deref(),
        Some(raw_polygon.as_str())
    );
    let extra: Value = serde_json::from_str(&migrated.extra_context_json).unwrap();
    assert_eq!(
        extra["legacy_workspace_context"]["region_name"],
        "Datong Basin"
    );

    // Dual-write shim mirrors default workspace spatial updates back to workspace_context(slot=1).
    let mut updated = migrated.clone();
    updated.aoi_name = "Datong Updated".to_owned();
    updated.updated_at = "2026-11-15T09:00:00Z".to_owned();
    store.save_workspace_spatial_context(&updated).unwrap();
    drop(store);

    let conn = Connection::open(&db_path).unwrap();
    let mirrored: String = conn
        .query_row(
            "SELECT context_json FROM workspace_context WHERE slot = 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let parsed: Value = serde_json::from_str(&mirrored).unwrap();
    assert_eq!(parsed["region_name"], "Datong Updated");
    assert_eq!(parsed["updated_at"], "2026-11-15T09:00:00Z");
}

#[test]
fn legacy_experiment_projects_import_exceeds_32_item_cap_and_is_idempotent() {
    let dir = TempDir::new("legacy-exp");
    let store_path = dir.path().join("store.sqlite3");
    let legacy_path = ExperimentProjectStore::sibling_path_for_task_store(&store_path);

    // Create a legacy experiment_projects.sqlite3 containing 45 items across 2 projects
    // (surpassing the historical 32-item hard cap).
    {
        let _legacy = ExperimentProjectStore::open(&legacy_path).unwrap();
    }
    {
        let conn = Connection::open(&legacy_path).unwrap();
        conn.execute(
            "INSERT INTO experiment_projects(project_id, title, aoi_display_name, aoi_bbox_json, aoi_geojson, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, NULL, ?5, ?5)",
            params![
                DEFAULT_EXPERIMENT_PROJECT_ID,
                "Legacy Default",
                "Site Alpha",
                r#"{"west":110.0,"south":30.0,"east":111.0,"north":31.0}"#,
                "2026-10-01T00:00:00Z",
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO experiment_projects(project_id, title, aoi_display_name, aoi_bbox_json, aoi_geojson, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, NULL, ?5, ?5)",
            params![
                "proj-two",
                "Secondary Project",
                "Site Beta",
                r#"{"west":115.0,"south":35.0,"east":116.0,"north":36.0}"#,
                "2026-10-02T00:00:00Z",
            ],
        )
        .unwrap();

        for i in 0..45_usize {
            let proj_id = if i < 35 {
                DEFAULT_EXPERIMENT_PROJECT_ID
            } else {
                "proj-two"
            };
            conn.execute(
                "INSERT INTO experiment_project_items (
                     item_id, project_id, task_id, provider_id, dataset_id, task_type,
                     output_root, primary_artifact_path, provenance_path, size_bytes,
                     sha256, bbox_json, license_id, added_at
                 ) VALUES (?1, ?2, ?3, 'MPC', 'sentinel-2-l2a', 'cog_raster', ?4, ?5, NULL, ?6, ?7, NULL, 'CC-BY-4.0', ?8)",
                params![
                    format!("legacy-item-{i}"),
                    proj_id,
                    format!("task-{i}"),
                    "outputs",
                    format!("/data/archive/scene-{i}.tif"),
                    1024_i64 + i as i64,
                    format!("sha-{i:064}"),
                    format!("2026-10-03T00:00:{:02}Z", i % 60),
                ],
            )
            .unwrap();
        }
    }

    let mut store = TaskStore::open(&store_path).unwrap();
    let report_first = store
        .import_legacy_experiment_projects_into_workspaces(&legacy_path, "2026-11-16T00:00:00Z")
        .unwrap();
    assert_eq!(report_first.projects_imported, 1);
    assert_eq!(report_first.items_imported, 45);
    assert_eq!(report_first.items_skipped_existing, 0);

    let default_ro_mounts = store
        .list_workspace_mounts(DEFAULT_WORKSPACE_ID)
        .unwrap()
        .into_iter()
        .filter(|m| m.access_mode == DataMountAccessMode::ReadOnlyMount)
        .count();
    let proj_two_ro_mounts = store
        .list_workspace_mounts("ws-exp-proj-two")
        .unwrap()
        .into_iter()
        .filter(|m| m.access_mode == DataMountAccessMode::ReadOnlyMount)
        .count();
    assert_eq!(default_ro_mounts, 35);
    assert_eq!(proj_two_ro_mounts, 10);

    // Re-running import is strictly idempotent and leaves the legacy DB intact.
    let report_second = store
        .import_legacy_experiment_projects_into_workspaces(&legacy_path, "2026-11-16T01:00:00Z")
        .unwrap();
    assert_eq!(report_second.projects_imported, 0);
    assert_eq!(report_second.items_imported, 0);
    assert_eq!(report_second.items_skipped_existing, 45);
    assert!(
        legacy_path.is_file(),
        "legacy sqlite3 file must not be deleted"
    );

    // Verify helper crate type reference compiles cleanly.
    let _unused = ExperimentProjectUpsertItem {
        item_id: String::new(),
        project_id: String::new(),
        task_id: String::new(),
        provider_id: String::new(),
        dataset_id: String::new(),
        task_type: None,
        output_root: String::new(),
        primary_artifact_path: String::new(),
        provenance_path: None,
        size_bytes: 0,
        sha256: String::new(),
        bbox_json: None,
        license_id: String::new(),
        timestamp: String::new(),
    };
}

#[test]
fn workspace_manifest_toml_roundtrips_detects_sha_changes_and_rejects_bad_inputs() {
    let dir = TempDir::new("manifest");
    let ws_root = dir.path().join("repo");
    fs::create_dir_all(&ws_root).unwrap();

    let manifest = WorkspaceManifest {
        schema_version: WORKSPACE_MANIFEST_SCHEMA_VERSION,
        workspace: WorkspaceManifestSection {
            id: "ws-basin-2026".to_owned(),
            name: "Basin Subsidence".to_owned(),
            default_target: "local".to_owned(),
        },
        spatial: Some(WorkspaceManifestSpatial {
            aoi_name: "North Basin".to_owned(),
            bbox: Some([112.9, 39.75, 113.85, 40.35]),
            aoi_geojson_rel: Some(".eostage/aoi.geojson".to_owned()),
            time_range: Some(WorkspaceManifestTimeRange {
                start: "2024-01-01".to_owned(),
                end: "2025-12-31".to_owned(),
            }),
        }),
        paths: WorkspaceManifestPaths::default(),
        mounts: vec![
            WorkspaceManifestMount {
                alias: "raw_s1_slc".to_owned(),
                uri: "file:///mnt/archive/s1_iw".to_owned(),
                access: DataMountAccessMode::ReadOnlyMount,
                media_hint: Some("sar_safe".to_owned()),
                note: Some("Read-only SLC archive".to_owned()),
            },
            WorkspaceManifestMount {
                alias: "dem_cop30".to_owned(),
                uri: "s3://copernicus-dem-30m/".to_owned(),
                access: DataMountAccessMode::ReadOnlyMount,
                media_hint: Some("cog_raster".to_owned()),
                note: None,
            },
        ],
        compute_local: Some(WorkspaceManifestLocalCompute {
            conda_env: Some("geo-py311".to_owned()),
            network_policy: "deny".to_owned(),
            timeout_sec: 600,
        }),
    };

    let sha1 = write_workspace_manifest_atomic(&ws_root, &manifest).unwrap();
    assert!(ws_root.join(WORKSPACE_MANIFEST_REL_PATH).is_file());
    let (loaded, sha_read) = read_workspace_manifest(&ws_root).unwrap().unwrap();
    assert_eq!(sha1, sha_read);
    assert_eq!(loaded, manifest);

    // Sync into SQLite detects new SHA, then reports no-op when unchanged.
    let db_path = dir.path().join("store.sqlite3");
    let mut store = TaskStore::open(&db_path).unwrap();
    store
        .create_workspace(&CreateWorkspaceRequest {
            workspace_id: "ws-basin-2026".to_owned(),
            name: "Initial Name".to_owned(),
            slug: "basin-2026".to_owned(),
            root_dir: Some(ws_root.to_string_lossy().into_owned()),
            scratch_root: ws_root.join("scratch").to_string_lossy().into_owned(),
            default_target_id: None,
            timestamp: "2026-11-16T00:00:00Z".to_owned(),
        })
        .unwrap();
    assert!(store
        .sync_workspace_manifest_from_disk("ws-basin-2026", "2026-11-16T00:01:00Z")
        .unwrap());
    assert!(!store
        .sync_workspace_manifest_from_disk("ws-basin-2026", "2026-11-16T00:02:00Z")
        .unwrap());
    let synced_ws = store.get_workspace("ws-basin-2026").unwrap().unwrap();
    assert_eq!(synced_ws.name, "Basin Subsidence");
    assert_eq!(synced_ws.manifest_sha256.as_deref(), Some(sha1.as_str()));
    assert_eq!(
        store.list_workspace_mounts("ws-basin-2026").unwrap().len(),
        2
    );

    // Reject invalid access mode and path traversal.
    let bad_access = manifest
        .to_toml()
        .unwrap()
        .replace("read_only_mount", "full_write");
    assert!(WorkspaceManifest::from_toml(&bad_access).is_err());

    let bad_traversal = manifest
        .to_toml()
        .unwrap()
        .replace("file:///mnt/archive/s1_iw", "file:///mnt/../etc/passwd");
    assert!(WorkspaceManifest::from_toml(&bad_traversal).is_err());

    let bad_rel = manifest
        .to_toml()
        .unwrap()
        .replace(".eostage/aoi.geojson", "../outside.geojson");
    assert!(WorkspaceManifest::from_toml(&bad_rel).is_err());
}

#[test]
fn multi_workspace_isolation_prevents_mount_and_spatial_leakage() {
    let dir = TempDir::new("isolation");
    let db_path = dir.path().join("store.sqlite3");
    let mut store = TaskStore::open(&db_path).unwrap();

    for (id, slug, name) in [
        ("ws-alpha", "alpha", "Alpha Study"),
        ("ws-beta", "beta", "Beta Study"),
    ] {
        store
            .create_workspace(&CreateWorkspaceRequest {
                workspace_id: id.to_owned(),
                name: name.to_owned(),
                slug: slug.to_owned(),
                root_dir: None,
                scratch_root: dir.path().join(id).to_string_lossy().into_owned(),
                default_target_id: None,
                timestamp: "2026-11-16T00:00:00Z".to_owned(),
            })
            .unwrap();
    }

    store
        .upsert_workspace_mount(&UpsertDataMountRequest {
            mount_id: "mount-alpha-dem".to_owned(),
            workspace_id: "ws-alpha".to_owned(),
            alias: "dem".to_owned(),
            uri: "s3://alpha-dem/dem.tif".to_owned(),
            access_mode: DataMountAccessMode::ReadOnlyMount,
            media_hint: Some("cog_raster".to_owned()),
            note: String::new(),
            timestamp: "2026-11-16T00:01:00Z".to_owned(),
        })
        .unwrap();
    store
        .upsert_workspace_mount(&UpsertDataMountRequest {
            mount_id: "mount-beta-sar".to_owned(),
            workspace_id: "ws-beta".to_owned(),
            alias: "sar".to_owned(),
            uri: "file:///mnt/beta/s1".to_owned(),
            access_mode: DataMountAccessMode::ReadOnlyMount,
            media_hint: Some("sar_safe".to_owned()),
            note: String::new(),
            timestamp: "2026-11-16T00:01:00Z".to_owned(),
        })
        .unwrap();

    store
        .save_workspace_spatial_context(&WorkspaceSpatialContext {
            workspace_id: "ws-alpha".to_owned(),
            aoi_name: "Alpha Valley".to_owned(),
            aoi_bbox_json: Some(
                r#"{"west":10.0,"south":20.0,"east":11.0,"north":21.0}"#.to_owned(),
            ),
            aoi_geometry_json: None,
            time_range_json: None,
            active_basemap: "arcgisSatellite".to_owned(),
            viewport_json: None,
            extra_context_json: "{}".to_owned(),
            updated_at: "2026-11-16T00:02:00Z".to_owned(),
        })
        .unwrap();
    store
        .save_workspace_spatial_context(&WorkspaceSpatialContext {
            workspace_id: "ws-beta".to_owned(),
            aoi_name: "Beta Ridge".to_owned(),
            aoi_bbox_json: Some(
                r#"{"west":120.0,"south":40.0,"east":121.0,"north":41.0}"#.to_owned(),
            ),
            aoi_geometry_json: None,
            time_range_json: None,
            active_basemap: "arcgisSatellite".to_owned(),
            viewport_json: None,
            extra_context_json: "{}".to_owned(),
            updated_at: "2026-11-16T00:02:00Z".to_owned(),
        })
        .unwrap();

    let alpha_mounts = store.list_workspace_mounts("ws-alpha").unwrap();
    let beta_mounts = store.list_workspace_mounts("ws-beta").unwrap();
    assert_eq!(alpha_mounts.len(), 1);
    assert_eq!(alpha_mounts[0].alias, "dem");
    assert_eq!(beta_mounts.len(), 1);
    assert_eq!(beta_mounts[0].alias, "sar");

    assert_eq!(
        store
            .get_workspace_spatial_context("ws-alpha")
            .unwrap()
            .unwrap()
            .aoi_name,
        "Alpha Valley"
    );
    assert_eq!(
        store
            .get_workspace_spatial_context("ws-beta")
            .unwrap()
            .unwrap()
            .aoi_name,
        "Beta Ridge"
    );

    // Deleting a non-default workspace cascades mounts and spatial context cleanly.
    store.delete_workspace("ws-beta").unwrap();
    assert!(store.list_workspace_mounts("ws-beta").unwrap().is_empty());
    assert!(store
        .get_workspace_spatial_context("ws-beta")
        .unwrap()
        .is_none());
    assert!(store.delete_workspace(DEFAULT_WORKSPACE_ID).is_err());
    assert_eq!(store.list_workspace_mounts("ws-alpha").unwrap().len(), 1);
}
