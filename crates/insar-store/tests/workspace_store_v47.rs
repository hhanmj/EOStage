use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use insar_store::{
    read_workspace_manifest, write_workspace_manifest_atomic, CreateWorkspaceRequest,
    DataMountAccessMode, ExperimentProjectStore, ExperimentProjectUpsertItem, TaskStore,
    UpsertDataMountRequest, WorkspaceManifest, WorkspaceManifestLocalCompute,
    WorkspaceManifestMount, WorkspaceManifestPaths, WorkspaceManifestSection,
    WorkspaceManifestSpatial, WorkspaceManifestTimeRange, WorkspaceSpatialContext,
    DEFAULT_EXPERIMENT_PROJECT_ID, DEFAULT_SCRATCH_MOUNT_ALIAS, DEFAULT_WORKSPACE_ID,
    STORE_SCHEMA_VERSION, WORKSPACE_MANIFEST_REL_PATH, WORKSPACE_MANIFEST_SCHEMA_VERSION,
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
    assert!(
        Path::new(&default_ws.scratch_root).is_dir(),
        "default Zone-W scratch directory must be created on disk during v47 bootstrap: {}",
        default_ws.scratch_root
    );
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

    // Open the v47 store first so this test exercises the explicit public
    // `import_legacy_experiment_projects_into_workspaces` API and its idempotency
    // counters directly (auto-import during v46->v47 upgrade is tested separately).
    let mut store = TaskStore::open(&store_path).unwrap();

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

#[test]
fn mount_uri_rejects_encoded_traversal_unc_and_ssh_injection() {
    let dir = TempDir::new("uri-hardening");
    let db_path = dir.path().join("store.sqlite3");
    let mut store = TaskStore::open(&db_path).unwrap();

    for (idx, bad_uri) in [
        "file:///safe/%2e%2e/etc/passwd",
        "file:///safe/%2E%2E/etc/passwd",
        "file:///safe/..%2fetc/passwd",
        "file:///safe/..%5cetc/passwd",
        "file:///safe/file%00.tif",
        "file://remote-host/share/a.tif",
        "file:////remote-host/share/a.tif",
        "file://localhost//remote-host/share/a.tif",
        "s3://bucket/a/%2e%2e/secret",
        "https://example.org/a/%2e%2e/b",
        "ssh://-oProxyCommand=id@host.example.org/tmp/x",
        "ssh://-oProxyCommand=id/tmp/x",
        "gee://project/%2e%2e/secret",
    ]
    .iter()
    .enumerate()
    {
        let res = store.upsert_workspace_mount(&UpsertDataMountRequest {
            mount_id: format!("mount-bad-{idx}"),
            workspace_id: DEFAULT_WORKSPACE_ID.to_owned(),
            alias: format!("bad_{idx}"),
            uri: (*bad_uri).to_owned(),
            access_mode: DataMountAccessMode::ReadOnlyMount,
            media_hint: None,
            note: String::new(),
            timestamp: "2026-11-16T00:00:00Z".to_owned(),
        });
        assert!(res.is_err(), "expected rejection for URI: {bad_uri}");
    }
}

#[test]
fn manifest_rejects_scratch_root_reserved_alias_case_collisions_and_syncs_spatial() {
    let dir = TempDir::new("manifest-hardening");
    let ws_root = dir.path().join("repo");
    fs::create_dir_all(&ws_root).unwrap();

    let base_toml = WorkspaceManifest {
        schema_version: WORKSPACE_MANIFEST_SCHEMA_VERSION,
        workspace: WorkspaceManifestSection {
            id: "ws-sync".to_owned(),
            name: "Sync Workspace".to_owned(),
            default_target: "local".to_owned(),
        },
        spatial: Some(WorkspaceManifestSpatial {
            aoi_name: "Synced Basin".to_owned(),
            bbox: Some([110.0, 30.0, 111.0, 31.0]),
            aoi_geojson_rel: None,
            time_range: Some(WorkspaceManifestTimeRange {
                start: "2024-01-01,T0".to_owned(),
                end: "2025-12-31".to_owned(),
            }),
        }),
        paths: WorkspaceManifestPaths::default(),
        mounts: vec![WorkspaceManifestMount {
            alias: "Raw_1".to_owned(),
            uri: "file:///mnt/archive/raw1".to_owned(),
            access: DataMountAccessMode::ReadOnlyMount,
            media_hint: Some("sar_safe".to_owned()),
            note: None,
        }],
        compute_local: Some(WorkspaceManifestLocalCompute::default()),
    };

    // Comma inside quoted inline time_range value round-trips cleanly.
    let serialized = base_toml.to_toml().unwrap();
    assert_eq!(
        WorkspaceManifest::from_toml(&serialized).unwrap(),
        base_toml
    );

    // Reject access = "scratch_root".
    let writable_mount = serialized.replace("read_only_mount", "scratch_root");
    assert!(WorkspaceManifest::from_toml(&writable_mount).is_err());

    // Reject reserved alias "scratch" (case-insensitive).
    let reserved_alias = serialized.replace("alias = \"Raw_1\"", "alias = \"SCRATCH\"");
    assert!(WorkspaceManifest::from_toml(&reserved_alias).is_err());

    // Reject case-colliding mount aliases ("Raw_1" vs "raw_1").
    let dup_case = format!(
        "{serialized}\n[[mounts]]\nalias = \"raw_1\"\nuri = \"file:///mnt/archive/raw2\"\naccess = \"read_only_mount\"\n"
    );
    assert!(WorkspaceManifest::from_toml(&dup_case).is_err());

    // Sync [spatial] from disk: preserve aoi_geometry_json when bbox is unchanged,
    // clear stale aoi_geometry_json when bbox changes or becomes None, and clear
    // AOI/time-range fields when [spatial] is removed while preserving basemap,
    // viewport, and extra_context_json.
    let db_path = dir.path().join("store.sqlite3");
    let mut store = TaskStore::open(&db_path).unwrap();
    store
        .create_workspace(&CreateWorkspaceRequest {
            workspace_id: "ws-sync".to_owned(),
            name: "Before Sync".to_owned(),
            slug: "ws-sync".to_owned(),
            root_dir: Some(ws_root.to_string_lossy().into_owned()),
            scratch_root: ws_root.join("scratch").to_string_lossy().into_owned(),
            default_target_id: None,
            timestamp: "2026-11-16T00:00:00Z".to_owned(),
        })
        .unwrap();
    let poly = sample_polygon_geojson();
    store
        .save_workspace_spatial_context(&WorkspaceSpatialContext {
            workspace_id: "ws-sync".to_owned(),
            aoi_name: "Initial AOI".to_owned(),
            aoi_bbox_json: Some("[110.0, 30.0, 111.0, 31.0]".to_owned()),
            aoi_geometry_json: Some(poly.clone()),
            time_range_json: None,
            active_basemap: "arcgisSatellite".to_owned(),
            viewport_json: Some(r#"{"zoom":9}"#.to_owned()),
            extra_context_json:
                r#"{"note":"keep","legacy_experiment_projects_imported_at":"2026-11-15T00:00:00Z"}"#
                    .to_owned(),
            updated_at: "2026-11-16T00:00:30Z".to_owned(),
        })
        .unwrap();

    write_workspace_manifest_atomic(&ws_root, &base_toml).unwrap();
    assert!(store
        .sync_workspace_manifest_from_disk("ws-sync", "2026-11-16T00:05:00Z")
        .unwrap());
    let synced = store
        .get_workspace_spatial_context("ws-sync")
        .unwrap()
        .unwrap();
    assert_eq!(synced.aoi_name, "Synced Basin");
    assert_eq!(synced.aoi_geometry_json.as_deref(), Some(poly.as_str()));
    assert_eq!(synced.active_basemap, "arcgisSatellite");
    assert_eq!(synced.viewport_json.as_deref(), Some(r#"{"zoom":9}"#));
    assert_eq!(
        synced.extra_context_json,
        r#"{"note":"keep","legacy_experiment_projects_imported_at":"2026-11-15T00:00:00Z"}"#
    );
    assert!(synced.aoi_bbox_json.is_some());
    assert!(synced.time_range_json.is_some());

    // Changing [spatial].bbox must clear stale aoi_geometry_json so new bbox and old polygon never mismatch.
    let mut changed_bbox_manifest = base_toml.clone();
    if let Some(ref mut sp) = changed_bbox_manifest.spatial {
        sp.bbox = Some([113.7, 29.9, 115.1, 31.4]);
    }
    write_workspace_manifest_atomic(&ws_root, &changed_bbox_manifest).unwrap();
    assert!(store
        .sync_workspace_manifest_from_disk("ws-sync", "2026-11-16T00:06:00Z")
        .unwrap());
    let synced_changed = store
        .get_workspace_spatial_context("ws-sync")
        .unwrap()
        .unwrap();
    assert_eq!(synced_changed.aoi_geometry_json, None);
    assert!(synced_changed
        .aoi_bbox_json
        .as_deref()
        .is_some_and(|raw| raw.contains("113.7")));
    assert_eq!(synced_changed.active_basemap, "arcgisSatellite");
    assert_eq!(
        synced_changed.viewport_json.as_deref(),
        Some(r#"{"zoom":9}"#)
    );

    // Re-seed geometry, then drop bbox inside [spatial]: aoi_geometry_json must be cleared.
    let mut with_geom = synced_changed.clone();
    with_geom.aoi_geometry_json = Some(poly.clone());
    with_geom.updated_at = "2026-11-16T00:06:30Z".to_owned();
    store.save_workspace_spatial_context(&with_geom).unwrap();
    let mut no_bbox_manifest = base_toml.clone();
    if let Some(ref mut sp) = no_bbox_manifest.spatial {
        sp.bbox = None;
    }
    write_workspace_manifest_atomic(&ws_root, &no_bbox_manifest).unwrap();
    assert!(store
        .sync_workspace_manifest_from_disk("ws-sync", "2026-11-16T00:07:00Z")
        .unwrap());
    let synced_no_bbox = store
        .get_workspace_spatial_context("ws-sync")
        .unwrap()
        .unwrap();
    assert_eq!(synced_no_bbox.aoi_bbox_json, None);
    assert_eq!(synced_no_bbox.aoi_geometry_json, None);

    // Re-seed full AOI, then remove the entire [spatial] section: AOI & time_range clear,
    // while active_basemap, viewport_json, and extra_context_json remain intact.
    let mut before_remove = synced_no_bbox;
    before_remove.aoi_name = "To Clear".to_owned();
    before_remove.aoi_bbox_json = Some("[110.0, 30.0, 111.0, 31.0]".to_owned());
    before_remove.aoi_geometry_json = Some(poly);
    before_remove.time_range_json = Some(r#"{"start":"2026-01-01","end":"2026-06-30"}"#.to_owned());
    before_remove.updated_at = "2026-11-16T00:07:30Z".to_owned();
    store
        .save_workspace_spatial_context(&before_remove)
        .unwrap();
    let mut without_spatial_manifest = base_toml.clone();
    without_spatial_manifest.spatial = None;
    write_workspace_manifest_atomic(&ws_root, &without_spatial_manifest).unwrap();
    assert!(store
        .sync_workspace_manifest_from_disk("ws-sync", "2026-11-16T00:08:00Z")
        .unwrap());
    let synced_cleared = store
        .get_workspace_spatial_context("ws-sync")
        .unwrap()
        .unwrap();
    assert_eq!(synced_cleared.aoi_name, "");
    assert_eq!(synced_cleared.aoi_bbox_json, None);
    assert_eq!(synced_cleared.aoi_geometry_json, None);
    assert_eq!(synced_cleared.time_range_json, None);
    assert_eq!(synced_cleared.active_basemap, "arcgisSatellite");
    assert_eq!(
        synced_cleared.viewport_json.as_deref(),
        Some(r#"{"zoom":9}"#)
    );
    assert_eq!(
        synced_cleared.extra_context_json,
        r#"{"note":"keep","legacy_experiment_projects_imported_at":"2026-11-15T00:00:00Z"}"#
    );
}

#[test]
fn dual_write_shim_preserves_live_context_and_v47_migrates_region_aoi_state() {
    let dir = TempDir::new("dual-write-region-aoi");
    let db_path = dir.path().join("store.sqlite3");

    {
        let _store = TaskStore::open(&db_path).unwrap();
    }

    let poly = sample_polygon_geojson();
    let legacy_ctx = sample_legacy_workspace_context("Initial Region", "2026-10-01T12:00:00Z");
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
        // Store polygon AOI strictly in region_aoi_state (no standalone_aoi_state row).
        conn.execute(
            "INSERT INTO region_aoi_state(
                 workspace_id, region_id, revision, source_kind, geometry_json, bbox_json,
                 crs, display_name, bound_at, updated_at
             ) VALUES (?1, 'region-legacy-1', 1, 'manual_polygon', ?2, ?3, 'EPSG:4326', 'Region Polygon', '2026-10-03T08:00:00Z', '2026-10-03T09:00:00Z')",
            params![
                DEFAULT_WORKSPACE_ID,
                &poly,
                "[112.9, 39.75, 113.85, 40.35]",
            ],
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 46).unwrap();
    }

    let store = TaskStore::open_existing(&db_path).unwrap();
    let migrated = store
        .get_workspace_spatial_context(DEFAULT_WORKSPACE_ID)
        .unwrap()
        .expect("region_aoi_state should migrate into workspace_spatial_contexts");
    assert_eq!(migrated.aoi_name, "Region Polygon");
    assert_eq!(migrated.aoi_geometry_json.as_deref(), Some(poly.as_str()));

    // Simulate post-migration project/region additions written directly to slot=1.
    let live_ctx = json!({
        "schema_version": 1,
        "workspace_id": DEFAULT_WORKSPACE_ID,
        "workspace_root": "",
        "workspace_name": "Legacy Workspace",
        "project_id": "project-live-2",
        "project_name": "Live Project 2",
        "region_id": "region-live-2",
        "region_name": "Live Region 2",
        "revision": 9,
        "updated_at": "2026-11-10T00:00:00Z",
        "projects": [{
            "workspace_id": DEFAULT_WORKSPACE_ID,
            "project_id": "project-live-2",
            "project_name": "Live Project 2",
            "safe_name": "live-project-2",
            "regions": [{
                "project_id": "project-live-2",
                "region_id": "region-live-2",
                "region_name": "Live Region 2",
                "safe_name": "live-region-2"
            }]
        }],
        "regions": [{
            "project_id": "project-live-2",
            "region_id": "region-live-2",
            "region_name": "Live Region 2",
            "safe_name": "live-region-2"
        }]
    })
    .to_string();
    drop(store);
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute(
            "UPDATE workspace_context SET context_json = ?1 WHERE slot = 1",
            [&live_ctx],
        )
        .unwrap();
    }

    // Saving spatial context containing stale extra["legacy_workspace_context"] must
    // preserve live project-live-2 / revision 9 AND keep core_restore() healthy.
    let mut store = TaskStore::open_existing(&db_path).unwrap();
    let mut updated = migrated;
    updated.aoi_name = "Live Region Renamed".to_owned();
    updated.updated_at = "2026-11-18T12:00:00Z".to_owned();
    store.save_workspace_spatial_context(&updated).unwrap();

    let live_after = store.load_workspace_context().unwrap().unwrap();
    assert_eq!(live_after.project_id.as_deref(), Some("project-live-2"));
    assert_eq!(live_after.revision, 9);
    assert_eq!(
        live_after.region_name.as_deref(),
        Some("Live Region Renamed")
    );
    assert_eq!(live_after.regions[0].region_name, "Live Region Renamed");
    assert_eq!(
        live_after.projects[0].regions[0].region_name,
        "Live Region Renamed"
    );
    let _restored = store.core_restore(true).unwrap();
}

#[test]
fn legacy_experiment_import_handles_case_colliding_project_slugs_without_fk_failure() {
    let dir = TempDir::new("legacy-slug-collision");
    let store_path = dir.path().join("store.sqlite3");
    let legacy_path = ExperimentProjectStore::sibling_path_for_task_store(&store_path);

    let mut store = TaskStore::open(&store_path).unwrap();
    {
        let _legacy = ExperimentProjectStore::open(&legacy_path).unwrap();
    }
    {
        let conn = Connection::open(&legacy_path).unwrap();
        for (pid, title, item_id) in [
            ("Proj-A", "Project Upper", "item-upper"),
            ("proj-a", "Project Lower", "item-lower"),
        ] {
            conn.execute(
                "INSERT INTO experiment_projects(project_id, title, aoi_display_name, aoi_bbox_json, aoi_geojson, created_at, updated_at)
                 VALUES (?1, ?2, 'AOI', NULL, NULL, '2026-10-01T00:00:00Z', '2026-10-01T00:00:00Z')",
                params![pid, title],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO experiment_project_items (
                     item_id, project_id, task_id, provider_id, dataset_id, task_type,
                     output_root, primary_artifact_path, provenance_path, size_bytes,
                     sha256, bbox_json, license_id, added_at
                 ) VALUES (?1, ?2, ?1, 'MPC', 'sentinel-2-l2a', 'cog_raster', 'out', '/data/sub/../scene.tif', NULL, 2048, 'sha', NULL, 'CC-BY-4.0', '2026-10-02T00:00:00Z')",
                params![item_id, pid],
            )
            .unwrap();
        }
    }

    let report = store
        .import_legacy_experiment_projects_into_workspaces(&legacy_path, "2026-11-18T00:00:00Z")
        .unwrap();
    assert_eq!(report.projects_imported, 2);
    assert_eq!(report.items_imported, 2);

    let ws_upper = store.get_workspace("ws-exp-Proj-A").unwrap().unwrap();
    let ws_lower = store.get_workspace("ws-exp-proj-a").unwrap().unwrap();
    assert_ne!(ws_upper.slug, ws_lower.slug);

    let mounts = store.list_workspace_mounts("ws-exp-Proj-A").unwrap();
    assert_eq!(mounts.len(), 2);
    assert!(
        mounts.iter().any(|m| {
            m.mount_id == "mount-ws-exp-Proj-A-scratch"
                && m.alias == DEFAULT_SCRATCH_MOUNT_ALIAS
                && m.access_mode == DataMountAccessMode::ScratchRoot
        }),
        "migrated ws-exp-* workspace must include its Zone-W scratch_root mount"
    );
    assert!(
        std::path::Path::new(&ws_upper.scratch_root).is_dir(),
        "migrated ws-exp-* scratch directory must exist on disk"
    );
    assert!(
        std::path::Path::new(&ws_lower.scratch_root).is_dir(),
        "migrated ws-exp-* scratch directory must exist on disk"
    );
    let ro_mounts: Vec<_> = mounts
        .iter()
        .filter(|m| m.access_mode == DataMountAccessMode::ReadOnlyMount)
        .collect();
    assert_eq!(ro_mounts.len(), 1);
    assert_eq!(ro_mounts[0].uri, "file:///data/scene.tif");
}

#[test]
fn manifest_sync_generates_collision_free_mount_ids_for_similar_and_long_aliases() {
    let dir = TempDir::new("manifest-mount-id-collision");
    let ws_root = dir.path().join("repo");
    fs::create_dir_all(&ws_root).unwrap();

    let long_prefix = "a".repeat(48);
    let long_a = format!("{long_prefix}_alpha");
    let long_b = format!("{long_prefix}_bravo");
    let manifest = WorkspaceManifest {
        schema_version: WORKSPACE_MANIFEST_SCHEMA_VERSION,
        workspace: WorkspaceManifestSection {
            id: "ws-alias-collision".to_owned(),
            name: "Alias Collision".to_owned(),
            default_target: "local".to_owned(),
        },
        spatial: None,
        paths: WorkspaceManifestPaths::default(),
        mounts: vec![
            WorkspaceManifestMount {
                alias: "raw".to_owned(),
                uri: "file:///mnt/archive/raw".to_owned(),
                access: DataMountAccessMode::ReadOnlyMount,
                media_hint: None,
                note: None,
            },
            WorkspaceManifestMount {
                alias: "_raw".to_owned(),
                uri: "file:///mnt/archive/underscore_raw".to_owned(),
                access: DataMountAccessMode::ReadOnlyMount,
                media_hint: None,
                note: None,
            },
            WorkspaceManifestMount {
                alias: long_a.clone(),
                uri: "file:///mnt/archive/long_a".to_owned(),
                access: DataMountAccessMode::ReadOnlyMount,
                media_hint: None,
                note: None,
            },
            WorkspaceManifestMount {
                alias: long_b.clone(),
                uri: "file:///mnt/archive/long_b".to_owned(),
                access: DataMountAccessMode::ReadOnlyMount,
                media_hint: None,
                note: None,
            },
        ],
        compute_local: Some(WorkspaceManifestLocalCompute::default()),
    };
    write_workspace_manifest_atomic(&ws_root, &manifest).unwrap();

    let db_path = dir.path().join("store.sqlite3");
    let mut store = TaskStore::open(&db_path).unwrap();
    store
        .create_workspace(&CreateWorkspaceRequest {
            workspace_id: "ws-alias-collision".to_owned(),
            name: "Initial".to_owned(),
            slug: "alias-collision".to_owned(),
            root_dir: Some(ws_root.to_string_lossy().into_owned()),
            scratch_root: ws_root.join("scratch").to_string_lossy().into_owned(),
            default_target_id: None,
            timestamp: "2026-11-18T00:00:00Z".to_owned(),
        })
        .unwrap();

    assert!(store
        .sync_workspace_manifest_from_disk("ws-alias-collision", "2026-11-18T00:01:00Z")
        .unwrap());
    let mounts = store.list_workspace_mounts("ws-alias-collision").unwrap();
    assert_eq!(mounts.len(), 4);
    let ids: std::collections::HashSet<_> = mounts.iter().map(|m| m.mount_id.as_str()).collect();
    assert_eq!(ids.len(), 4);
    assert!(mounts.iter().any(|m| m.alias == "raw"));
    assert!(mounts.iter().any(|m| m.alias == "_raw"));
    assert!(mounts.iter().any(|m| m.alias == long_a));
    assert!(mounts.iter().any(|m| m.alias == long_b));
}

#[test]
fn write_workspace_manifest_preserves_custom_paths_and_compute_local() {
    let dir = TempDir::new("manifest-preserve-settings");
    let ws_root = dir.path().join("repo");
    fs::create_dir_all(&ws_root).unwrap();

    let custom_paths = WorkspaceManifestPaths {
        scripts_dir: "workflows/py".to_owned(),
        scratch_dir: "work/tmp".to_owned(),
        outputs_dir: "work/results".to_owned(),
        lineage_log: ".eostage/custom-lineage.jsonl".to_owned(),
    };
    let custom_compute = WorkspaceManifestLocalCompute {
        conda_env: Some("insar-py312".to_owned()),
        network_policy: "allow_localhost".to_owned(),
        timeout_sec: 1800,
    };
    let initial = WorkspaceManifest {
        schema_version: WORKSPACE_MANIFEST_SCHEMA_VERSION,
        workspace: WorkspaceManifestSection {
            id: "ws-preserve".to_owned(),
            name: "Preserve Settings".to_owned(),
            default_target: "local".to_owned(),
        },
        spatial: Some(WorkspaceManifestSpatial {
            aoi_name: "Initial Basin".to_owned(),
            bbox: Some([110.0, 30.0, 111.0, 31.0]),
            aoi_geojson_rel: Some(".eostage/custom-aoi.geojson".to_owned()),
            time_range: Some(WorkspaceManifestTimeRange {
                start: "2024-01-01".to_owned(),
                end: "2024-12-31".to_owned(),
            }),
        }),
        paths: custom_paths.clone(),
        mounts: vec![WorkspaceManifestMount {
            alias: "dem".to_owned(),
            uri: "s3://dem-bucket/cop30/".to_owned(),
            access: DataMountAccessMode::ReadOnlyMount,
            media_hint: Some("cog_raster".to_owned()),
            note: None,
        }],
        compute_local: Some(custom_compute.clone()),
    };
    write_workspace_manifest_atomic(&ws_root, &initial).unwrap();

    let db_path = dir.path().join("store.sqlite3");
    let mut store = TaskStore::open(&db_path).unwrap();
    store
        .create_workspace(&CreateWorkspaceRequest {
            workspace_id: "ws-preserve".to_owned(),
            name: "Before Sync".to_owned(),
            slug: "ws-preserve".to_owned(),
            root_dir: Some(ws_root.to_string_lossy().into_owned()),
            scratch_root: ws_root.join("scratch").to_string_lossy().into_owned(),
            default_target_id: None,
            timestamp: "2026-11-18T00:00:00Z".to_owned(),
        })
        .unwrap();

    assert!(store
        .sync_workspace_manifest_from_disk("ws-preserve", "2026-11-18T00:01:00Z")
        .unwrap());
    let mut sp = store
        .get_workspace_spatial_context("ws-preserve")
        .unwrap()
        .unwrap();
    sp.aoi_name = "Updated Basin".to_owned();
    sp.updated_at = "2026-11-18T00:02:00Z".to_owned();
    store.save_workspace_spatial_context(&sp).unwrap();

    store
        .write_workspace_manifest_for_workspace("ws-preserve", "2026-11-18T00:03:00Z")
        .unwrap();
    let (rewritten, _) = read_workspace_manifest(&ws_root).unwrap().unwrap();
    assert_eq!(rewritten.paths, custom_paths);
    assert_eq!(rewritten.compute_local, Some(custom_compute));
    let sp_after = rewritten.spatial.unwrap();
    assert_eq!(sp_after.aoi_name, "Updated Basin");
    assert_eq!(
        sp_after.aoi_geojson_rel.as_deref(),
        Some(".eostage/custom-aoi.geojson")
    );
}

#[test]
fn manifest_sync_on_default_workspace_mirrors_spatial_to_legacy_context() {
    let dir = TempDir::new("manifest-sync-default-mirror");
    let ws_root = dir.path().join("default-repo");
    fs::create_dir_all(&ws_root).unwrap();

    let db_path = dir.path().join("store.sqlite3");
    let store = TaskStore::open(&db_path).unwrap();
    let legacy_ctx = sample_legacy_workspace_context("Original Region", "2026-10-01T12:00:00Z");
    drop(store);
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute(
            "INSERT INTO workspace_context(slot, context_json) VALUES (1, ?1)
             ON CONFLICT(slot) DO UPDATE SET context_json = excluded.context_json",
            [&legacy_ctx],
        )
        .unwrap();
    }

    let mut store = TaskStore::open_existing(&db_path).unwrap();
    store
        .update_workspace(&insar_store::UpdateWorkspaceRequest {
            workspace_id: DEFAULT_WORKSPACE_ID.to_owned(),
            name: None,
            slug: None,
            root_dir: Some(Some(ws_root.to_string_lossy().into_owned())),
            scratch_root: None,
            default_target_id: None,
            manifest_sha256: None,
            updated_at: "2026-11-18T00:00:00Z".to_owned(),
        })
        .unwrap();

    let manifest = WorkspaceManifest {
        schema_version: WORKSPACE_MANIFEST_SCHEMA_VERSION,
        workspace: WorkspaceManifestSection {
            id: DEFAULT_WORKSPACE_ID.to_owned(),
            name: "Default Workspace".to_owned(),
            default_target: "local".to_owned(),
        },
        spatial: Some(WorkspaceManifestSpatial {
            aoi_name: "Manifest Mirrored Region".to_owned(),
            bbox: Some([112.9, 39.75, 113.85, 40.35]),
            aoi_geojson_rel: None,
            time_range: None,
        }),
        paths: WorkspaceManifestPaths::default(),
        mounts: Vec::new(),
        compute_local: Some(WorkspaceManifestLocalCompute::default()),
    };
    write_workspace_manifest_atomic(&ws_root, &manifest).unwrap();

    assert!(store
        .sync_workspace_manifest_from_disk(DEFAULT_WORKSPACE_ID, "2026-11-18T00:10:00Z")
        .unwrap());
    let mirrored = store.load_workspace_context().unwrap().unwrap();
    assert_eq!(
        mirrored.region_name.as_deref(),
        Some("Manifest Mirrored Region")
    );
    assert_eq!(mirrored.updated_at, "2026-11-18T00:10:00Z");
    assert_eq!(mirrored.regions[0].region_name, "Manifest Mirrored Region");
    assert_eq!(
        mirrored.projects[0].regions[0].region_name,
        "Manifest Mirrored Region"
    );
}

#[test]
fn v46_to_v47_upgrade_losslessly_imports_cjk_verbatim_legacy_projects_skips_malformed_and_never_resurrects_deleted(
) {
    let base = TempDir::new("v46-lossless-upgrade");
    // Place the Store inside a directory with Chinese characters and spaces to
    // verify RFC 8089 percent-encoding on default scratch mount URI + on-disk dir creation.
    let app_dir = base.path().join("林芝滑坡研究区").join("My EO Research");
    fs::create_dir_all(&app_dir).unwrap();
    let db_path = app_dir.join("tasks.sqlite3");
    let legacy_path = ExperimentProjectStore::sibling_path_for_task_store(&db_path);

    // Bootstrap then downgrade to simulate an existing v0.1.4 / v0.1.5 schema v46 database.
    {
        let _store = TaskStore::open(&db_path).unwrap();
    }
    let default_scratch_dir = app_dir
        .join("workspaces")
        .join(DEFAULT_WORKSPACE_ID)
        .join("scratch");
    if default_scratch_dir.exists() {
        fs::remove_dir_all(&default_scratch_dir).unwrap();
    }
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "DROP TABLE IF EXISTS workspace_spatial_contexts;
             DROP TABLE IF EXISTS workspace_data_mounts;
             DROP TABLE IF EXISTS workspaces;",
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 46).unwrap();
    }

    // Seed sibling legacy experiment_projects.sqlite3 with CJK/space projects,
    // Windows \\?\C:\... verbatim paths, a malformed UNC row, a traversal row,
    // a malformed project row, and an orphan item row.
    {
        let _legacy = ExperimentProjectStore::open(&legacy_path).unwrap();
    }
    {
        let conn = Connection::open(&legacy_path).unwrap();
        conn.execute(
            "INSERT INTO experiment_projects(project_id, title, aoi_display_name, aoi_bbox_json, aoi_geojson, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, NULL, ?5, ?5)",
            params![
                "linzhi-2026",
                "林芝滑坡研究区 My Research",
                "林芝东久",
                r#"{"west":94.1,"south":29.4,"east":94.8,"north":30.1}"#,
                "2026-10-01T00:00:00Z",
            ],
        )
        .unwrap();
        // Malformed project row with empty title must be skipped without aborting upgrade.
        conn.execute(
            "INSERT INTO experiment_projects(project_id, title, aoi_display_name, aoi_bbox_json, aoi_geojson, created_at, updated_at)
             VALUES (?1, ?2, NULL, NULL, NULL, ?3, ?3)",
            params!["bad-empty-title", "   ", "2026-10-01T00:00:00Z"],
        )
        .unwrap();

        // Valid Windows verbatim C:\ path with CJK and spaces.
        conn.execute(
            "INSERT INTO experiment_project_items (
                 item_id, project_id, task_id, provider_id, dataset_id, task_type,
                 output_root, primary_artifact_path, provenance_path, size_bytes,
                 sha256, bbox_json, license_id, added_at
             ) VALUES ('item-win-verbatim', 'linzhi-2026', 'task-win', 'ASF', 'sentinel1', 'sar_safe', 'out', ?1, NULL, 4096, 'sha-win', NULL, 'CC-BY-4.0', '2026-10-02T00:00:00Z')",
            params![r"\\?\C:\科研\武汉 2026\scene#1.tif"],
        )
        .unwrap();
        // Valid Unix CJK + space path.
        conn.execute(
            "INSERT INTO experiment_project_items (
                 item_id, project_id, task_id, provider_id, dataset_id, task_type,
                 output_root, primary_artifact_path, provenance_path, size_bytes,
                 sha256, bbox_json, license_id, added_at
             ) VALUES ('item-unix-cjk', 'linzhi-2026', 'task-unix', 'MPC', 'sentinel-2-l2a', 'cog_raster', 'out', ?1, NULL, 2048, 'sha-unix', NULL, 'CC-BY-4.0', '2026-10-02T00:01:00Z')",
            params!["/mnt/researcher/武汉 沉降/林芝滑坡研究区/dem.tif"],
        )
        .unwrap();
        // Malformed verbatim UNC item must be logged & skipped rather than aborting transaction.
        conn.execute(
            "INSERT INTO experiment_project_items (
                 item_id, project_id, task_id, provider_id, dataset_id, task_type,
                 output_root, primary_artifact_path, provenance_path, size_bytes,
                 sha256, bbox_json, license_id, added_at
             ) VALUES ('item-bad-unc', 'linzhi-2026', 'task-bad-unc', 'ASF', 'sentinel1', 'sar_safe', 'out', ?1, NULL, 1024, 'sha-bad', NULL, 'CC-BY-4.0', '2026-10-02T00:02:00Z')",
            params![r"\\?\UNC\fileserver\share\scene.tif"],
        )
        .unwrap();
        // Malformed traversal item must be logged & skipped.
        conn.execute(
            "INSERT INTO experiment_project_items (
                 item_id, project_id, task_id, provider_id, dataset_id, task_type,
                 output_root, primary_artifact_path, provenance_path, size_bytes,
                 sha256, bbox_json, license_id, added_at
             ) VALUES ('item-bad-traversal', 'linzhi-2026', 'task-bad-trav', 'ASF', 'sentinel1', 'sar_safe', 'out', '../../escape.tif', NULL, 1024, 'sha-trav', NULL, 'CC-BY-4.0', '2026-10-02T00:03:00Z')",
            [],
        )
        .unwrap();
        // Orphan item referencing non-existent project_id (e.g., from a legacy DB
        // edited without FK enforcement) must fall back to default workspace without FK error.
        conn.pragma_update(None, "foreign_keys", false).unwrap();
        conn.execute(
            "INSERT INTO experiment_project_items (
                 item_id, project_id, task_id, provider_id, dataset_id, task_type,
                 output_root, primary_artifact_path, provenance_path, size_bytes,
                 sha256, bbox_json, license_id, added_at
             ) VALUES ('item-orphan', 'missing-project-id', 'task-orphan', 'ASF', 'dem', 'cog_raster', 'out', '/data/orphan_dem.tif', NULL, 512, 'sha-orphan', NULL, 'CC-BY-4.0', '2026-10-02T00:04:00Z')",
            [],
        )
        .unwrap();
    }

    // Production upgrade entrypoint: TaskStore::open_existing upgrades v46 -> v47 automatically.
    let mut store = TaskStore::open_existing(&db_path).unwrap();
    assert_eq!(store.health().unwrap().schema_version, 47);

    // 1. Default Zone-W scratch directory exists on disk & its mount URI is properly percent-encoded.
    let default_ws = store.get_default_workspace().unwrap();
    assert!(
        Path::new(&default_ws.scratch_root).is_dir(),
        "v46->v47 upgrade must create workspace-default/scratch on disk"
    );
    let default_mounts = store.list_workspace_mounts(DEFAULT_WORKSPACE_ID).unwrap();
    let scratch_mount = default_mounts
        .iter()
        .find(|m| m.access_mode == DataMountAccessMode::ScratchRoot)
        .expect("default scratch mount must exist");
    assert!(
        scratch_mount
            .uri
            .contains("%E6%9E%97%E8%8A%9D%E6%BB%91%E5%9D%A1%E7%A0%94%E7%A9%B6%E5%8C%BA")
            && scratch_mount.uri.contains("My%20EO%20Research"),
        "default scratch mount URI must percent-encode CJK and spaces, got {}",
        scratch_mount.uri
    );

    // 2. Valid CJK/space legacy project and valid artifacts imported cleanly; malformed skipped.
    let imported_ws = store
        .get_workspace("ws-exp-linzhi-2026")
        .unwrap()
        .expect("valid legacy project must be auto-imported during v46->v47 upgrade");
    assert_eq!(imported_ws.name, "林芝滑坡研究区 My Research");
    assert!(
        store
            .get_workspace("ws-exp-bad-empty-title")
            .unwrap()
            .is_none(),
        "malformed empty-title project row must be skipped"
    );

    let ws_mounts = store.list_workspace_mounts("ws-exp-linzhi-2026").unwrap();
    assert_eq!(
        ws_mounts.len(),
        3,
        "migrated workspace should have 1 Zone-W scratch_root mount plus the 2 valid read_only items"
    );
    assert!(
        ws_mounts.iter().any(|m| {
            m.mount_id == "mount-ws-exp-linzhi-2026-scratch"
                && m.alias == DEFAULT_SCRATCH_MOUNT_ALIAS
                && m.access_mode == DataMountAccessMode::ScratchRoot
        }),
        "migrated ws-exp-linzhi-2026 must have Zone-W scratch_root mount"
    );
    assert!(
        std::path::Path::new(&imported_ws.scratch_root).is_dir(),
        "migrated ws-exp-linzhi-2026 scratch dir must exist on disk for Code Runner"
    );
    let win_mount = ws_mounts
        .iter()
        .find(|m| m.mount_id == "mount-exp-item-win-verbatim")
        .expect("Windows verbatim item must be imported");
    assert_eq!(
        win_mount.uri, "file:///C:/%E7%A7%91%E7%A0%94/%E6%AD%A6%E6%B1%89%202026/scene%231.tif",
        "Windows verbatim prefix must be stripped and CJK/space/# percent-encoded"
    );
    assert!(
        !win_mount.uri.contains("file:///?/"),
        "must never emit corrupt file:///?/ URI"
    );
    let unix_mount = ws_mounts
        .iter()
        .find(|m| m.mount_id == "mount-exp-item-unix-cjk")
        .expect("Unix CJK item must be imported");
    assert_eq!(
        unix_mount.uri,
        "file:///mnt/researcher/%E6%AD%A6%E6%B1%89%20%E6%B2%89%E9%99%8D/%E6%9E%97%E8%8A%9D%E6%BB%91%E5%9D%A1%E7%A0%94%E7%A9%B6%E5%8C%BA/dem.tif"
    );

    // Orphan item was preserved under default workspace with zero FK violation.
    assert!(
        default_mounts.iter().any(
            |m| m.mount_id == "mount-exp-item-orphan" && m.uri == "file:///data/orphan_dem.tif"
        ),
        "orphan item must fall back to default workspace cleanly"
    );

    // Legacy DB remains intact on disk.
    assert!(legacy_path.is_file());

    // 3. Delete the imported workspace, close & reopen — deleted workspace must NOT be resurrected!
    store.delete_workspace("ws-exp-linzhi-2026").unwrap();
    assert!(store.get_workspace("ws-exp-linzhi-2026").unwrap().is_none());
    drop(store);

    let reopened = TaskStore::open_existing(&db_path).unwrap();
    assert!(
        reopened.get_workspace("ws-exp-linzhi-2026").unwrap().is_none(),
        "already-upgraded v47 store must never resurrect a user-deleted legacy workspace on restart"
    );
    // Even if user_version were ever re-evaluated against the idempotency marker,
    // the persisted marker in workspace_spatial_contexts.extra_context_json prevents re-import.
    let spatial = reopened
        .get_workspace_spatial_context(DEFAULT_WORKSPACE_ID)
        .unwrap()
        .expect("idempotency marker row must exist");
    let extra: Value = serde_json::from_str(&spatial.extra_context_json).unwrap();
    assert!(
        extra
            .get("legacy_experiment_projects_imported_at")
            .and_then(Value::as_str)
            .is_some(),
        "idempotency marker must be persisted"
    );
}

#[test]
fn legacy_experiment_import_prevents_equal_length_cjk_project_id_collision() {
    let dir = TempDir::new("legacy-cjk-collision");
    let store_path = dir.path().join("store.sqlite3");
    let legacy_path = ExperimentProjectStore::sibling_path_for_task_store(&store_path);
    let mut store = TaskStore::open(&store_path).unwrap();

    {
        let _legacy = ExperimentProjectStore::open(&legacy_path).unwrap();
    }
    {
        let conn = Connection::open(&legacy_path).unwrap();
        for (pid, title, item_id, artifact) in [
            (
                "武汉实验",
                "武汉沉降监测",
                "武汉产物",
                "/data/wuhan/scene.tif",
            ),
            (
                "林芝实验",
                "林芝滑坡监测",
                "林芝产物",
                "/data/linzhi/scene.tif",
            ),
        ] {
            conn.execute(
                "INSERT INTO experiment_projects(project_id, title, aoi_display_name, aoi_bbox_json, aoi_geojson, created_at, updated_at)
                 VALUES (?1, ?2, ?2, NULL, NULL, '2026-10-01T00:00:00Z', '2026-10-01T00:00:00Z')",
                params![pid, title],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO experiment_project_items (
                     item_id, project_id, task_id, provider_id, dataset_id, task_type,
                     output_root, primary_artifact_path, provenance_path, size_bytes,
                     sha256, bbox_json, license_id, added_at
                 ) VALUES (?1, ?2, 'task-1', 'MPC', 'sentinel-2-l2a', 'cog_raster', 'out', ?3, NULL, 1024, 'sha', NULL, 'CC-BY-4.0', '2026-10-02T00:00:00Z')",
                params![item_id, pid, artifact],
            )
            .unwrap();
        }
    }

    let report = store
        .import_legacy_experiment_projects_into_workspaces(&legacy_path, "2026-11-18T00:00:00Z")
        .unwrap();
    assert_eq!(report.projects_imported, 2);
    assert_eq!(report.items_imported, 2);

    let imported: Vec<_> = store
        .list_workspaces(true)
        .unwrap()
        .into_iter()
        .filter(|w| w.workspace_id.starts_with("ws-exp-"))
        .collect();
    assert_eq!(imported.len(), 2, "equal-length CJK IDs must not collide");
    assert_ne!(imported[0].workspace_id, imported[1].workspace_id);
    for ws in &imported {
        assert!(
            Path::new(&ws.scratch_root).is_dir(),
            "migrated CJK workspace scratch dir must exist on disk"
        );
        let mounts = store.list_workspace_mounts(&ws.workspace_id).unwrap();
        assert_eq!(
            mounts.len(),
            2,
            "each CJK workspace must have its own scratch_root + 1 read_only_mount"
        );
        assert!(mounts
            .iter()
            .any(|m| m.access_mode == DataMountAccessMode::ScratchRoot));
        assert!(mounts
            .iter()
            .any(|m| m.access_mode == DataMountAccessMode::ReadOnlyMount));
    }
}

#[test]
fn v46_to_v47_retries_legacy_experiment_import_after_transient_unreadable_db() {
    let dir = TempDir::new("legacy-wal-retry");
    let db_path = dir.path().join("tasks.sqlite3");
    let legacy_path = ExperimentProjectStore::sibling_path_for_task_store(&db_path);

    // Prepare a v46 tasks.sqlite3.
    {
        let _store = TaskStore::open(&db_path).unwrap();
    }
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "DROP TABLE IF EXISTS workspace_spatial_contexts;
             DROP TABLE IF EXISTS workspace_data_mounts;
             DROP TABLE IF EXISTS workspaces;
             PRAGMA user_version = 46;",
        )
        .unwrap();
    }

    // Simulate a transiently unreadable/corrupt legacy DB during the v46->v47 upgrade.
    fs::write(&legacy_path, b"not-a-valid-sqlite-header-during-lock").unwrap();

    {
        let store = TaskStore::open_existing(&db_path).unwrap();
        assert_eq!(store.health().unwrap().schema_version, 47);
        let spatial = store
            .get_workspace_spatial_context(DEFAULT_WORKSPACE_ID)
            .unwrap();
        let has_marker = spatial.as_ref().is_some_and(|ctx| {
            serde_json::from_str::<Value>(&ctx.extra_context_json)
                .ok()
                .and_then(|v| v.get("legacy_experiment_projects_imported_at").cloned())
                .is_some()
        });
        assert!(
            !has_marker,
            "failed legacy import must NOT persist legacy_experiment_projects_imported_at"
        );
    }

    // Now replace with a valid readable legacy DB (simulating cleared WAL/lock) and reopen.
    let _ = fs::remove_file(&legacy_path);
    {
        let _legacy = ExperimentProjectStore::open(&legacy_path).unwrap();
    }
    {
        let conn = Connection::open(&legacy_path).unwrap();
        conn.execute(
            "INSERT INTO experiment_projects(project_id, title, aoi_display_name, aoi_bbox_json, aoi_geojson, created_at, updated_at)
             VALUES ('retry-proj', 'Retry Project', NULL, NULL, NULL, '2026-10-01T00:00:00Z', '2026-10-01T00:00:00Z')",
            [],
        )
        .unwrap();
    }

    {
        let mut store = TaskStore::open_existing(&db_path).unwrap();
        let ws = store
            .get_workspace("ws-exp-retry-proj")
            .unwrap()
            .expect("second open must retry and import pending legacy project");
        assert!(
            Path::new(&ws.scratch_root).is_dir(),
            "retried legacy workspace scratch dir must be created on disk"
        );
        assert!(store
            .list_workspace_mounts("ws-exp-retry-proj")
            .unwrap()
            .iter()
            .any(|m| m.access_mode == DataMountAccessMode::ScratchRoot));
        let spatial = store
            .get_workspace_spatial_context(DEFAULT_WORKSPACE_ID)
            .unwrap()
            .expect("marker row must exist after successful retry");
        let extra: Value = serde_json::from_str(&spatial.extra_context_json).unwrap();
        assert!(extra
            .get("legacy_experiment_projects_imported_at")
            .and_then(Value::as_str)
            .is_some());

        // Delete the imported workspace and verify a 3rd open does not resurrect it.
        store.delete_workspace("ws-exp-retry-proj").unwrap();
    }

    let reopened = TaskStore::open_existing(&db_path).unwrap();
    assert!(
        reopened
            .get_workspace("ws-exp-retry-proj")
            .unwrap()
            .is_none(),
        "once marker is persisted, subsequent opens must never resurrect deleted workspaces"
    );
}
