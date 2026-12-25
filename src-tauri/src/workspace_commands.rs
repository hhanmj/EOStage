//! Fail-closed Tauri IPC bridge for SQLite v47 Workspaces, Zone R/W DataMounts,
//! WorkspaceSpatialContext, three-channel SteerQueue, and session pinned
//! constraints.
//!
//! All filesystem checks fail closed with zero side effects before rejection.
//! Removing a mount or deleting a workspace never deletes user files on disk.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::Utc;
use insar_agent::data_uri::DataURI;
use insar_agent::history::PinnedConstraint;
use insar_agent::session::StoreAccess;
use insar_agent::steer::{SteerChannel, SteerItem};
use insar_agent::{
    read_workspace_manifest, sha256_hex_of_str, write_workspace_manifest_atomic,
    CreateWorkspaceRequest, DataMountAccessMode, TaskStore, UpdateWorkspaceRequest,
    UpsertDataMountRequest, WorkspaceDataMount, WorkspaceRecord, WorkspaceSpatialContext,
    DEFAULT_BASEMAP_ID, DEFAULT_SCRATCH_MOUNT_ALIAS, DEFAULT_WORKSPACE_TARGET_ID,
    WORKSPACE_MANIFEST_REL_PATH,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{AppHandle, Manager, WebviewWindow};
use tauri_plugin_dialog::DialogExt;

use crate::agent::{agent_error, AgentHostState};
use crate::commands::validate_application_window;
use crate::error::ShellError;

const ACTIVE_WORKSPACE_FILE: &str = "active_workspace_id";
const MAX_DIR_PATH_LEN: usize = 4096;
const MAX_ALIAS_LEN: usize = 64;
const MAX_NOTE_LEN: usize = 2048;
static ID_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSummaryView {
    pub workspace: WorkspaceRecord,
    pub mount_count: usize,
    pub ro_mount_count: usize,
    pub has_spatial_context: bool,
    pub manifest_in_sync: bool,
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceDataMountView {
    pub mount: WorkspaceDataMount,
    pub resolved_local_path: Option<String>,
    pub exists_on_disk: bool,
    /// `"W"` (`scratch_root`) or `"R"` (`read_only_mount`).
    pub zone: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PythonEnvView {
    pub kind: String,
    pub name: String,
    pub python_version: String,
    pub package_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceDetailView {
    pub workspace: WorkspaceRecord,
    pub mounts: Vec<WorkspaceDataMountView>,
    pub spatial_context: Option<WorkspaceSpatialContext>,
    pub detected_python_envs: Vec<PythonEnvView>,
    pub manifest_path: Option<String>,
    pub manifest_synced: bool,
    pub active: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct WorkspaceMountInput {
    pub alias: String,
    pub uri_or_path: String,
    #[serde(default)]
    pub access_mode: Option<String>,
    #[serde(default)]
    pub media_hint: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct WorkspaceSpatialUpdatePayload {
    #[serde(default)]
    pub aoi_name: String,
    #[serde(default)]
    pub bbox_wgs84: Option<[f64; 4]>,
    #[serde(default)]
    pub aoi_geometry_json: Option<String>,
    #[serde(default)]
    pub preferred_crs: Option<String>,
    #[serde(default)]
    pub time_range: Option<(String, String)>,
    #[serde(default)]
    pub active_basemap: Option<String>,
    #[serde(default)]
    pub viewport_json: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct WorkspaceCreatePayload {
    pub name: String,
    pub root_dir: String,
    #[serde(default)]
    pub scratch_root: Option<String>,
    #[serde(default)]
    pub default_target_id: Option<String>,
    #[serde(default)]
    pub initial_spatial: Option<WorkspaceSpatialUpdatePayload>,
    #[serde(default)]
    pub initial_conda_env: Option<String>,
    #[serde(default)]
    pub initial_mounts: Vec<WorkspaceMountInput>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct WorkspaceUpdatePayload {
    pub workspace_id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub default_target_id: Option<String>,
    #[serde(default)]
    pub conda_env: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct WorkspaceMountUpsertPayload {
    pub workspace_id: String,
    pub alias: String,
    pub uri_or_path: String,
    #[serde(default)]
    pub access_mode: Option<String>,
    #[serde(default)]
    pub media_hint: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
}

fn ws_err(code: &'static str, detail: impl Into<String>) -> ShellError {
    let mut err = ShellError::with_code(code, "workspace.error");
    err.context = Some(detail.into());
    err
}

fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn new_id(prefix: &str) -> String {
    let seq = ID_SEQ.fetch_add(1, Ordering::Relaxed);
    let ts = Utc::now().timestamp_millis();
    format!("{prefix}-{ts:x}-{seq:x}")
}

fn derive_slug(name: &str) -> String {
    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in name.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
    }
    let trimmed = slug.trim_matches('-').to_owned();
    if trimmed.is_empty() {
        format!("ws-{}", &sha256_hex_of_str(name)[..8])
    } else if trimmed.len() > 80 {
        trimmed[..80].trim_end_matches('-').to_owned()
    } else {
        trimmed
    }
}

fn is_unc_path(raw: &str) -> bool {
    raw.starts_with(r"\\") || raw.starts_with("//")
}

fn is_windows_system_dir_str(raw: &str) -> bool {
    let normalized = raw.trim().replace('/', "\\").to_ascii_lowercase();
    let trimmed = normalized.trim_end_matches('\\');
    if trimmed.len() == 2 && trimmed.as_bytes()[1] == b':' {
        // Drive root (e.g. C:\)
        return true;
    }
    const BLOCKED_WIN: &[&str] = &[
        r"c:\windows",
        r"c:\program files",
        r"c:\program files (x86)",
        r"c:\programdata",
        r"c:\system volume information",
        r"c:\$recycle.bin",
    ];
    BLOCKED_WIN
        .iter()
        .any(|prefix| trimmed == *prefix || trimmed.starts_with(&format!("{prefix}\\")))
}

fn is_unix_system_dir(path: &Path) -> bool {
    if path == Path::new("/") {
        return true;
    }
    const BLOCKED_UNIX: &[&str] = &[
        "/etc",
        "/private/etc",
        "/system",
        "/library",
        "/usr",
        "/bin",
        "/sbin",
        "/var",
        "/private/var",
        "/dev",
        "/proc",
        "/sys",
        "/boot",
        "/root",
    ];
    let lower = path.to_string_lossy().to_ascii_lowercase();
    let trimmed = lower.trim_end_matches('/');
    BLOCKED_UNIX
        .iter()
        .any(|prefix| trimmed == *prefix || trimmed.starts_with(&format!("{prefix}/")))
}

fn is_absolute_cross_platform(raw: &str) -> bool {
    if raw.starts_with('/') {
        return true;
    }
    let bytes = raw.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
}

/// Strictly validates a user-supplied workspace or mount directory path without
/// creating directories or mutating state on disk.
pub fn validate_canonical_directory_path(raw: &str, field: &str) -> Result<PathBuf, ShellError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_DIR_PATH_LEN {
        return Err(ws_err(
            "WORKSPACE_INVALID_PATH",
            format!("{field} is empty or too long"),
        ));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(ws_err(
            "WORKSPACE_INVALID_PATH",
            format!("{field} contains control characters"),
        ));
    }
    if is_unc_path(trimmed) {
        return Err(ws_err(
            "WORKSPACE_UNC_PATH_REJECTED",
            format!("{field} must not be a UNC network path"),
        ));
    }
    if is_windows_system_dir_str(trimmed) {
        return Err(ws_err(
            "WORKSPACE_SYSTEM_DIR_REJECTED",
            format!("{field} points to a protected system directory"),
        ));
    }
    let path = Path::new(trimmed);
    for comp in path.components() {
        if matches!(comp, Component::ParentDir) {
            return Err(ws_err(
                "WORKSPACE_TRAVERSAL_REJECTED",
                format!("{field} must not contain '..' traversal segments"),
            ));
        }
    }
    if !path.is_absolute() && !is_absolute_cross_platform(trimmed) {
        return Err(ws_err(
            "WORKSPACE_INVALID_PATH",
            format!("{field} must be an absolute directory path"),
        ));
    }
    // Check symlink status on the literal path BEFORE canonicalizing.
    let meta = fs::symlink_metadata(path).map_err(|err| {
        ws_err(
            "WORKSPACE_PATH_UNAVAILABLE",
            format!("{field} does not exist or is unreadable: {err}"),
        )
    })?;
    if meta.file_type().is_symlink() {
        return Err(ws_err(
            "WORKSPACE_SYMLINK_REJECTED",
            format!("{field} must not be a symlink"),
        ));
    }
    if !meta.is_dir() {
        return Err(ws_err(
            "WORKSPACE_NOT_A_DIRECTORY",
            format!("{field} must refer to an existing directory"),
        ));
    }
    let canonical = fs::canonicalize(path).map_err(|err| {
        ws_err(
            "WORKSPACE_PATH_UNAVAILABLE",
            format!("failed to canonicalize {field}: {err}"),
        )
    })?;
    let canon_str = canonical.to_string_lossy();
    if is_unix_system_dir(&canonical) || is_windows_system_dir_str(&canon_str) {
        return Err(ws_err(
            "WORKSPACE_SYSTEM_DIR_REJECTED",
            format!("{field} resolves to a protected system directory"),
        ));
    }
    Ok(canonical)
}

pub fn validate_mount_alias_input(
    alias: &str,
    mode: DataMountAccessMode,
) -> Result<String, ShellError> {
    let trimmed = alias.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_ALIAS_LEN {
        return Err(ws_err(
            "WORKSPACE_INVALID_MOUNT_ALIAS",
            "mount alias must be 1..=64 ASCII characters",
        ));
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return Err(ws_err(
            "WORKSPACE_INVALID_MOUNT_ALIAS",
            "mount alias must match ^[A-Za-z0-9_-]{1,64}$",
        ));
    }
    if mode == DataMountAccessMode::ReadOnlyMount
        && trimmed.eq_ignore_ascii_case(DEFAULT_SCRATCH_MOUNT_ALIAS)
    {
        return Err(ws_err(
            "WORKSPACE_RESERVED_MOUNT_ALIAS",
            "alias 'scratch' is reserved for the writable Zone W root",
        ));
    }
    Ok(trimmed.to_owned())
}

fn path_to_file_uri(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    let encoded: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '/' | '-' | '_' | '.' | '~' | ':') {
                c.to_string()
            } else {
                let mut buf = [0u8; 4];
                c.encode_utf8(&mut buf)
                    .bytes()
                    .map(|b| format!("%{b:02X}"))
                    .collect()
            }
        })
        .collect();
    if encoded.starts_with('/') {
        format!("file://{encoded}")
    } else {
        format!("file:///{encoded}")
    }
}

/// Normalizes a local directory path or remote URI into a validated DataURI string.
pub fn normalize_and_validate_mount_uri(
    uri_or_path: &str,
    require_existing_local: bool,
) -> Result<String, ShellError> {
    let trimmed = uri_or_path.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_DIR_PATH_LEN {
        return Err(ws_err(
            "WORKSPACE_INVALID_MOUNT_URI",
            "mount uri_or_path is empty or too long",
        ));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(ws_err(
            "WORKSPACE_INVALID_MOUNT_URI",
            "mount uri_or_path contains control characters",
        ));
    }
    let has_scheme = trimmed.contains("://");
    let normalized = if has_scheme {
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("file://") {
            let parsed = DataURI::parse(trimmed).map_err(|err| {
                ws_err(
                    "WORKSPACE_INVALID_MOUNT_URI",
                    format!("invalid file URI: {err}"),
                )
            })?;
            let DataURI::File { path } = parsed else {
                return Err(ws_err("WORKSPACE_INVALID_MOUNT_URI", "expected file URI"));
            };
            let path_str = path.to_string_lossy();
            if is_unc_path(&path_str) {
                return Err(ws_err(
                    "WORKSPACE_UNC_PATH_REJECTED",
                    "mount URI must not point to a UNC path",
                ));
            }
            if is_unix_system_dir(&path) || is_windows_system_dir_str(&path_str) {
                return Err(ws_err(
                    "WORKSPACE_SYSTEM_DIR_REJECTED",
                    "mount URI points to a protected system directory",
                ));
            }
            if require_existing_local {
                let canon = validate_canonical_directory_path(&path_str, "mount path")?;
                path_to_file_uri(&canon)
            } else {
                path_to_file_uri(&path)
            }
        } else {
            let _ = DataURI::parse(trimmed).map_err(|err| {
                ws_err(
                    "WORKSPACE_INVALID_MOUNT_URI",
                    format!("invalid DataURI: {err}"),
                )
            })?;
            trimmed.to_owned()
        }
    } else {
        let canon = validate_canonical_directory_path(trimmed, "mount path")?;
        path_to_file_uri(&canon)
    };
    // Final strict DataURI parse confirmation.
    let _ = DataURI::parse(&normalized).map_err(|err| {
        ws_err(
            "WORKSPACE_INVALID_MOUNT_URI",
            format!("invalid normalized URI: {err}"),
        )
    })?;
    Ok(normalized)
}

fn enrich_mount_view(mount: WorkspaceDataMount) -> WorkspaceDataMountView {
    let zone = if mount.access_mode == DataMountAccessMode::ScratchRoot {
        "W".to_owned()
    } else {
        "R".to_owned()
    };
    let resolved_local_path = match DataURI::parse(&mount.uri) {
        Ok(DataURI::File { path }) => Some(path),
        _ => None,
    };
    let exists_on_disk = resolved_local_path.as_ref().is_some_and(|p| p.exists());
    WorkspaceDataMountView {
        mount,
        resolved_local_path: resolved_local_path.map(|p| p.to_string_lossy().into_owned()),
        exists_on_disk,
        zone,
    }
}

fn read_active_workspace_id(data_root: Option<&Path>, store: &TaskStore) -> String {
    if let Some(root) = data_root {
        let path = root.join(ACTIVE_WORKSPACE_FILE);
        if let Ok(raw) = fs::read_to_string(path) {
            let candidate = raw.trim();
            if !candidate.is_empty()
                && store
                    .get_workspace(candidate)
                    .ok()
                    .flatten()
                    .is_some_and(|w| !w.archived)
            {
                return candidate.to_owned();
            }
        }
    }
    store
        .get_default_workspace()
        .map(|w| w.workspace_id)
        .unwrap_or_else(|_| insar_agent::DEFAULT_WORKSPACE_ID.to_owned())
}

fn write_active_workspace_id_atomic(
    data_root: &Path,
    workspace_id: &str,
) -> Result<(), ShellError> {
    fs::create_dir_all(data_root).map_err(|err| {
        ws_err(
            "WORKSPACE_IO_ERROR",
            format!("mkdir data_root failed: {err}"),
        )
    })?;
    let target = data_root.join(ACTIVE_WORKSPACE_FILE);
    let tmp = data_root.join(format!(
        ".{ACTIVE_WORKSPACE_FILE}.tmp-{}-{}",
        std::process::id(),
        ID_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&tmp)
        .map_err(|err| ws_err("WORKSPACE_IO_ERROR", format!("create tmp failed: {err}")))?;
    let write_res = (|| -> std::io::Result<()> {
        file.write_all(workspace_id.as_bytes())?;
        file.sync_all()?;
        Ok(())
    })();
    drop(file);
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(ws_err(
            "WORKSPACE_IO_ERROR",
            format!("write active ws failed: {err}"),
        ));
    }
    if let Err(err) = fs::rename(&tmp, &target) {
        let _ = fs::remove_file(&tmp);
        return Err(ws_err(
            "WORKSPACE_IO_ERROR",
            format!("rename active ws failed: {err}"),
        ));
    }
    Ok(())
}

fn check_manifest_in_sync(ws: &WorkspaceRecord) -> bool {
    let Some(ref root_dir) = ws.root_dir else {
        return true;
    };
    match read_workspace_manifest(Path::new(root_dir)) {
        Ok(Some((_, sha))) => ws.manifest_sha256.as_deref() == Some(sha.as_str()),
        Ok(None) => false,
        Err(_) => false,
    }
}

fn build_spatial_context_from_payload(
    workspace_id: &str,
    payload: &WorkspaceSpatialUpdatePayload,
    updated_at: &str,
) -> Result<WorkspaceSpatialContext, ShellError> {
    let aoi_bbox_json = match payload.bbox_wgs84 {
        Some(bbox) => {
            if !bbox.iter().all(|v| v.is_finite()) {
                return Err(ws_err(
                    "WORKSPACE_INVALID_SPATIAL",
                    "bbox_wgs84 must be finite",
                ));
            }
            Some(
                json!({
                    "west": bbox[0],
                    "south": bbox[1],
                    "east": bbox[2],
                    "north": bbox[3],
                    "crs": "EPSG:4326",
                })
                .to_string(),
            )
        }
        None => None,
    };
    let time_range_json = match payload.time_range {
        Some((ref start, ref end)) => {
            Some(json!({ "start": start.trim(), "end": end.trim() }).to_string())
        }
        None => None,
    };
    let mut extra = serde_json::Map::new();
    if let Some(ref crs) = payload.preferred_crs {
        let trimmed = crs.trim();
        if !trimmed.is_empty() {
            extra.insert(
                "preferred_crs".to_owned(),
                Value::String(trimmed.to_owned()),
            );
        }
    }
    let active_basemap = payload
        .active_basemap
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_BASEMAP_ID)
        .to_owned();
    Ok(WorkspaceSpatialContext {
        workspace_id: workspace_id.to_owned(),
        aoi_name: payload.aoi_name.trim().to_owned(),
        aoi_bbox_json,
        aoi_geometry_json: payload.aoi_geometry_json.clone(),
        time_range_json,
        active_basemap,
        viewport_json: payload.viewport_json.clone(),
        extra_context_json: Value::Object(extra).to_string(),
        updated_at: updated_at.to_owned(),
    })
}

fn ensure_unique_slug(store: &TaskStore, base: &str) -> String {
    let Ok(existing) = store.list_workspaces(true) else {
        return base.to_owned();
    };
    if !existing.iter().any(|w| w.slug == base) {
        return base.to_owned();
    }
    for i in 2..=999 {
        let candidate = format!("{base}-{i}");
        if !existing.iter().any(|w| w.slug == candidate) {
            return candidate;
        }
    }
    format!("{base}-{}", &new_id("s")[2..])
}

fn list_mounts_sorted(
    store: &TaskStore,
    workspace_id: &str,
) -> Result<Vec<WorkspaceDataMountView>, ShellError> {
    let mut views: Vec<WorkspaceDataMountView> = store
        .list_workspace_mounts(workspace_id)
        .map_err(|err| ws_err("WORKSPACE_STORE_ERROR", err.to_string()))?
        .into_iter()
        .map(enrich_mount_view)
        .collect();
    // Always sort Zone W (`scratch_root`) first, then Zone R by alias.
    views.sort_by(|a, b| {
        let rank = |v: &WorkspaceDataMountView| if v.zone == "W" { 0u8 } else { 1u8 };
        rank(a)
            .cmp(&rank(b))
            .then_with(|| a.mount.alias.cmp(&b.mount.alias))
    });
    Ok(views)
}

fn build_detail_view(
    store: &mut TaskStore,
    data_root: Option<&Path>,
    workspace_id: &str,
    run_sync: bool,
) -> Result<WorkspaceDetailView, ShellError> {
    if run_sync {
        let _ = store.sync_workspace_manifest_from_disk(workspace_id, &now_iso());
    }
    let ws = store
        .get_workspace(workspace_id)
        .map_err(|err| ws_err("WORKSPACE_STORE_ERROR", err.to_string()))?
        .ok_or_else(|| {
            ws_err(
                "WORKSPACE_NOT_FOUND",
                format!("workspace '{workspace_id}' not found"),
            )
        })?;
    let mounts = list_mounts_sorted(store, workspace_id)?;
    let spatial_context = store
        .get_workspace_spatial_context(workspace_id)
        .map_err(|err| ws_err("WORKSPACE_STORE_ERROR", err.to_string()))?;
    let manifest_synced = check_manifest_in_sync(&ws);
    let manifest_path = ws.root_dir.as_deref().map(|r| {
        Path::new(r)
            .join(WORKSPACE_MANIFEST_REL_PATH)
            .to_string_lossy()
            .into_owned()
    });
    let active = read_active_workspace_id(data_root, store) == ws.workspace_id;
    let detected_python_envs = data_root
        .map(|root| {
            crate::compute_local::discover_python_environments(
                root,
                ws.root_dir.as_deref().map(Path::new),
            )
            .into_iter()
            .map(|e| PythonEnvView {
                kind: e.kind,
                name: e.name,
                python_version: e.python_version,
                package_count: e.key_packages.len(),
            })
            .collect()
        })
        .unwrap_or_default();
    Ok(WorkspaceDetailView {
        workspace: ws,
        mounts,
        spatial_context,
        detected_python_envs,
        manifest_path,
        manifest_synced,
        active,
    })
}

/// Core testable implementation of `workspace_v2_create`.
pub fn create_workspace_core(
    store: &mut TaskStore,
    data_root: Option<&Path>,
    payload: WorkspaceCreatePayload,
) -> Result<WorkspaceDetailView, ShellError> {
    let name = payload.name.trim();
    if name.is_empty() || name.chars().count() > 256 || name.chars().any(char::is_control) {
        return Err(ws_err(
            "WORKSPACE_INVALID_NAME",
            "workspace name is invalid",
        ));
    }
    // Fail-closed validation with ZERO disk or DB side effects before rejection.
    let root_canon = validate_canonical_directory_path(&payload.root_dir, "root_dir")?;
    let scratch_path = match payload.scratch_root.as_deref() {
        Some(raw) if !raw.trim().is_empty() => {
            validate_canonical_directory_path(raw, "scratch_root")?
        }
        _ => root_canon.join("scratch"),
    };
    let mut validated_mounts = Vec::with_capacity(payload.initial_mounts.len());
    for m in &payload.initial_mounts {
        let mode = match m.access_mode.as_deref() {
            Some(raw) if !raw.trim().is_empty() => DataMountAccessMode::parse(raw)
                .map_err(|err| ws_err("WORKSPACE_INVALID_MOUNT_MODE", err.to_string()))?,
            _ => DataMountAccessMode::ReadOnlyMount,
        };
        if mode == DataMountAccessMode::ScratchRoot {
            return Err(ws_err(
                "WORKSPACE_RESERVED_MOUNT_ALIAS",
                "initial mounts must be read_only_mount",
            ));
        }
        let alias = validate_mount_alias_input(&m.alias, mode)?;
        let uri = normalize_and_validate_mount_uri(&m.uri_or_path, true)?;
        let note = m.note.clone().unwrap_or_default();
        if note.len() > MAX_NOTE_LEN || note.chars().any(char::is_control) {
            return Err(ws_err(
                "WORKSPACE_INVALID_MOUNT_NOTE",
                "mount note is invalid",
            ));
        }
        validated_mounts.push((alias, uri, mode, m.media_hint.clone(), note));
    }

    // Check if an existing `.eostage/workspace.toml` already exists for non-destructive auto-import.
    let existing_manifest = read_workspace_manifest(&root_canon)
        .map_err(|err| ws_err("WORKSPACE_MANIFEST_INVALID", err.to_string()))?;

    // Scaffold standard Dual-Zone directory structure.
    for sub in ["scripts", "scratch", "scratch/outputs", ".eostage"] {
        fs::create_dir_all(root_canon.join(sub)).map_err(|err| {
            ws_err(
                "WORKSPACE_IO_ERROR",
                format!("failed to scaffold {sub}: {err}"),
            )
        })?;
    }

    let now = now_iso();
    let workspace_id = new_id("ws");
    let slug = ensure_unique_slug(store, &derive_slug(name));
    let default_target = payload
        .default_target_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            existing_manifest
                .as_ref()
                .map(|(m, _)| m.workspace.default_target.as_str())
        })
        .unwrap_or(DEFAULT_WORKSPACE_TARGET_ID)
        .to_owned();

    store
        .create_workspace(&CreateWorkspaceRequest {
            workspace_id: workspace_id.clone(),
            name: name.to_owned(),
            slug,
            root_dir: Some(root_canon.to_string_lossy().into_owned()),
            scratch_root: scratch_path.to_string_lossy().into_owned(),
            default_target_id: Some(default_target),
            timestamp: now.clone(),
        })
        .map_err(|err| ws_err("WORKSPACE_STORE_ERROR", err.to_string()))?;

    // Create default Zone W scratch mount.
    store
        .upsert_workspace_mount(&UpsertDataMountRequest {
            mount_id: format!("mount-{workspace_id}-scratch"),
            workspace_id: workspace_id.clone(),
            alias: DEFAULT_SCRATCH_MOUNT_ALIAS.to_owned(),
            uri: path_to_file_uri(&scratch_path),
            access_mode: DataMountAccessMode::ScratchRoot,
            media_hint: None,
            note: "Default writable scratch root".to_owned(),
            timestamp: now.clone(),
        })
        .map_err(|err| ws_err("WORKSPACE_STORE_ERROR", err.to_string()))?;

    // Non-destructively import mounts from existing workspace.toml first (if any).
    if let Some((ref existing, _)) = existing_manifest {
        for em in &existing.mounts {
            if em.access == DataMountAccessMode::ReadOnlyMount {
                let _ = store.upsert_workspace_mount(&UpsertDataMountRequest {
                    mount_id: new_id("mnt"),
                    workspace_id: workspace_id.clone(),
                    alias: em.alias.clone(),
                    uri: em.uri.clone(),
                    access_mode: DataMountAccessMode::ReadOnlyMount,
                    media_hint: em.media_hint.clone(),
                    note: em.note.clone().unwrap_or_default(),
                    timestamp: now.clone(),
                });
            }
        }
        if payload.initial_spatial.is_none() {
            if let Some(ref sp) = existing.spatial {
                let imported = WorkspaceSpatialUpdatePayload {
                    aoi_name: sp.aoi_name.clone(),
                    bbox_wgs84: sp.bbox,
                    aoi_geometry_json: None,
                    preferred_crs: None,
                    time_range: sp
                        .time_range
                        .as_ref()
                        .map(|tr| (tr.start.clone(), tr.end.clone())),
                    active_basemap: None,
                    viewport_json: None,
                };
                if let Ok(ctx) = build_spatial_context_from_payload(&workspace_id, &imported, &now)
                {
                    let _ = store.save_workspace_spatial_context(&ctx);
                }
            }
        }
    }

    // Apply caller-supplied Zone R mounts.
    for (alias, uri, mode, media_hint, note) in validated_mounts {
        store
            .upsert_workspace_mount(&UpsertDataMountRequest {
                mount_id: new_id("mnt"),
                workspace_id: workspace_id.clone(),
                alias,
                uri,
                access_mode: mode,
                media_hint,
                note,
                timestamp: now.clone(),
            })
            .map_err(|err| ws_err("WORKSPACE_STORE_ERROR", err.to_string()))?;
    }

    // Apply caller-supplied initial spatial context.
    if let Some(ref spatial_payload) = payload.initial_spatial {
        let ctx = build_spatial_context_from_payload(&workspace_id, spatial_payload, &now)?;
        store
            .save_workspace_spatial_context(&ctx)
            .map_err(|err| ws_err("WORKSPACE_STORE_ERROR", err.to_string()))?;
    }

    // Atomically write `.eostage/workspace.toml` preserving user customizations.
    if existing_manifest.is_none() {
        let mut manifest = store
            .export_workspace_manifest(&workspace_id)
            .map_err(|err| ws_err("WORKSPACE_STORE_ERROR", err.to_string()))?;
        if let Some(ref conda_env) = payload.initial_conda_env {
            let trimmed = conda_env.trim();
            if !trimmed.is_empty() {
                if let Some(ref mut local) = manifest.compute_local {
                    local.conda_env = Some(trimmed.to_owned());
                }
            }
        }
        let _ = write_workspace_manifest_atomic(&root_canon, &manifest);
    }
    let _ = store.write_workspace_manifest_for_workspace(&workspace_id, &now);

    build_detail_view(store, data_root, &workspace_id, false)
}

/// Core testable implementation of `workspace_v2_mount_upsert`.
pub fn upsert_mount_core(
    store: &mut TaskStore,
    payload: WorkspaceMountUpsertPayload,
) -> Result<WorkspaceDataMountView, ShellError> {
    let mode = match payload.access_mode.as_deref() {
        Some(raw) if !raw.trim().is_empty() => DataMountAccessMode::parse(raw)
            .map_err(|err| ws_err("WORKSPACE_INVALID_MOUNT_MODE", err.to_string()))?,
        _ => DataMountAccessMode::ReadOnlyMount,
    };
    if mode == DataMountAccessMode::ScratchRoot {
        return Err(ws_err(
            "WORKSPACE_RESERVED_MOUNT_ALIAS",
            "cannot overwrite Zone W scratch_root mount via mount_upsert",
        ));
    }
    let alias = validate_mount_alias_input(&payload.alias, mode)?;
    if alias.eq_ignore_ascii_case(DEFAULT_SCRATCH_MOUNT_ALIAS) {
        return Err(ws_err(
            "WORKSPACE_RESERVED_MOUNT_ALIAS",
            "alias 'scratch' is reserved for the writable Zone W root",
        ));
    }
    let uri = normalize_and_validate_mount_uri(&payload.uri_or_path, true)?;
    let note = payload.note.unwrap_or_default();
    if note.len() > MAX_NOTE_LEN || note.chars().any(char::is_control) {
        return Err(ws_err(
            "WORKSPACE_INVALID_MOUNT_NOTE",
            "mount note is invalid",
        ));
    }
    let now = now_iso();
    let mount = store
        .upsert_workspace_mount(&UpsertDataMountRequest {
            mount_id: new_id("mnt"),
            workspace_id: payload.workspace_id.clone(),
            alias,
            uri,
            access_mode: mode,
            media_hint: payload.media_hint,
            note,
            timestamp: now.clone(),
        })
        .map_err(|err| ws_err("WORKSPACE_STORE_ERROR", err.to_string()))?;

    if store
        .get_workspace(&payload.workspace_id)
        .ok()
        .flatten()
        .is_some_and(|w| w.root_dir.is_some())
    {
        let _ = store.write_workspace_manifest_for_workspace(&payload.workspace_id, &now);
    }
    Ok(enrich_mount_view(mount))
}

/// Core testable implementation of `workspace_v2_mount_remove`.
/// Never deletes files on disk and refuses to remove the Zone W `scratch_root` mount.
pub fn remove_mount_core(
    store: &mut TaskStore,
    workspace_id: &str,
    alias_or_mount_id: &str,
) -> Result<bool, ShellError> {
    let target = alias_or_mount_id.trim();
    if target.is_empty() {
        return Err(ws_err(
            "WORKSPACE_INVALID_MOUNT_ALIAS",
            "alias_or_mount_id must not be empty",
        ));
    }
    let mounts = store
        .list_workspace_mounts(workspace_id)
        .map_err(|err| ws_err("WORKSPACE_STORE_ERROR", err.to_string()))?;
    if let Some(found) = mounts
        .iter()
        .find(|m| m.alias == target || m.mount_id == target)
    {
        if found.access_mode == DataMountAccessMode::ScratchRoot {
            return Err(ws_err(
                "WORKSPACE_CANNOT_REMOVE_SCRATCH",
                "cannot remove the active Zone W scratch_root mount",
            ));
        }
    }
    let removed = store
        .remove_workspace_mount(workspace_id, target)
        .map_err(|err| ws_err("WORKSPACE_STORE_ERROR", err.to_string()))?;
    if removed
        && store
            .get_workspace(workspace_id)
            .ok()
            .flatten()
            .is_some_and(|w| w.root_dir.is_some())
    {
        let _ = store.write_workspace_manifest_for_workspace(workspace_id, &now_iso());
    }
    Ok(removed)
}

#[tauri::command]
pub async fn workspace_v2_list(
    window: WebviewWindow,
    include_archived: Option<bool>,
) -> Result<Vec<WorkspaceSummaryView>, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AgentHostState>();
        let data_root = state.application().data_root();
        let include = include_archived.unwrap_or(false);
        let out = state
            .application()
            .with_store(|store| {
                let active_id = read_active_workspace_id(data_root.as_deref(), store);
                let records = store
                    .list_workspaces(include)
                    .map_err(|err| ws_err("WORKSPACE_STORE_ERROR", err.to_string()))?;
                let mut out = Vec::with_capacity(records.len());
                for ws in records {
                    let mounts = store
                        .list_workspace_mounts(&ws.workspace_id)
                        .unwrap_or_default();
                    let ro_mount_count = mounts
                        .iter()
                        .filter(|m| m.access_mode == DataMountAccessMode::ReadOnlyMount)
                        .count();
                    let has_spatial_context = store
                        .get_workspace_spatial_context(&ws.workspace_id)
                        .ok()
                        .flatten()
                        .is_some();
                    let manifest_in_sync = check_manifest_in_sync(&ws);
                    let active = ws.workspace_id == active_id;
                    out.push(WorkspaceSummaryView {
                        workspace: ws,
                        mount_count: mounts.len(),
                        ro_mount_count,
                        has_spatial_context,
                        manifest_in_sync,
                        active,
                    });
                }
                Ok::<_, ShellError>(out)
            })
            .map_err(agent_error)??;
        Ok(out)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn workspace_v2_get_detail(
    window: WebviewWindow,
    workspace_id: String,
) -> Result<WorkspaceDetailView, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AgentHostState>();
        let data_root = state.application().data_root();
        state
            .application()
            .with_store(|store| build_detail_view(store, data_root.as_deref(), &workspace_id, true))
            .map_err(agent_error)?
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn workspace_v2_create(
    window: WebviewWindow,
    payload: WorkspaceCreatePayload,
) -> Result<WorkspaceDetailView, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AgentHostState>();
        let data_root = state.application().data_root();
        state
            .application()
            .with_store(|store| create_workspace_core(store, data_root.as_deref(), payload))
            .map_err(agent_error)?
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn workspace_v2_update(
    window: WebviewWindow,
    payload: WorkspaceUpdatePayload,
) -> Result<WorkspaceDetailView, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AgentHostState>();
        let data_root = state.application().data_root();
        let now = now_iso();
        state
            .application()
            .with_store(|store| {
                store
                    .update_workspace(&UpdateWorkspaceRequest {
                        workspace_id: payload.workspace_id.clone(),
                        name: payload.name,
                        slug: None,
                        root_dir: None,
                        scratch_root: None,
                        default_target_id: payload.default_target_id,
                        manifest_sha256: None,
                        updated_at: now.clone(),
                    })
                    .map_err(|err| ws_err("WORKSPACE_STORE_ERROR", err.to_string()))?;
                if store
                    .get_workspace(&payload.workspace_id)
                    .ok()
                    .flatten()
                    .is_some_and(|w| w.root_dir.is_some())
                {
                    let _ =
                        store.write_workspace_manifest_for_workspace(&payload.workspace_id, &now);
                }
                build_detail_view(store, data_root.as_deref(), &payload.workspace_id, false)
            })
            .map_err(agent_error)?
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn workspace_v2_archive(
    window: WebviewWindow,
    workspace_id: String,
    archived: Option<bool>,
) -> Result<WorkspaceRecord, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AgentHostState>();
        let now = now_iso();
        let target_archived = archived.unwrap_or(true);
        state
            .application()
            .with_store(|store| {
                store
                    .archive_workspace(&workspace_id, target_archived, &now)
                    .map_err(|err| ws_err("WORKSPACE_STORE_ERROR", err.to_string()))
            })
            .map_err(agent_error)?
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn workspace_v2_delete(
    window: WebviewWindow,
    workspace_id: String,
) -> Result<(), ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AgentHostState>();
        let data_root = state.application().data_root();
        state
            .application()
            .with_store(|store| {
                let was_active =
                    read_active_workspace_id(data_root.as_deref(), store) == workspace_id;
                store
                    .delete_workspace(&workspace_id)
                    .map_err(|err| ws_err("WORKSPACE_STORE_ERROR", err.to_string()))?;
                if was_active {
                    if let (Some(root), Ok(default_ws)) =
                        (data_root.as_deref(), store.get_default_workspace())
                    {
                        let _ = write_active_workspace_id_atomic(root, &default_ws.workspace_id);
                    }
                }
                Ok::<_, ShellError>(())
            })
            .map_err(agent_error)??;
        if let Ok(host) = state.host() {
            if host.active_workspace_id().as_deref() == Some(workspace_id.as_str()) {
                host.set_active_workspace_id(None);
            }
        }
        Ok::<_, ShellError>(())
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn workspace_v2_select_active(
    window: WebviewWindow,
    workspace_id: String,
) -> Result<WorkspaceDetailView, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    let emit_app = app.clone();
    let detail = tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AgentHostState>();
        let data_root = state.application().data_root();
        let detail = state
            .application()
            .with_store(|store| {
                let ws = store
                    .get_workspace(&workspace_id)
                    .map_err(|err| ws_err("WORKSPACE_STORE_ERROR", err.to_string()))?
                    .ok_or_else(|| {
                        ws_err(
                            "WORKSPACE_NOT_FOUND",
                            format!("workspace '{workspace_id}' not found"),
                        )
                    })?;
                if ws.archived {
                    return Err(ws_err(
                        "WORKSPACE_ARCHIVED",
                        "cannot activate an archived workspace",
                    ));
                }
                if let Some(root) = data_root.as_deref() {
                    write_active_workspace_id_atomic(root, &workspace_id)?;
                }
                build_detail_view(store, data_root.as_deref(), &workspace_id, true)
            })
            .map_err(agent_error)??;
        if let Ok(host) = state.host() {
            host.set_active_workspace_id(Some(detail.workspace.workspace_id.clone()));
        }
        Ok::<_, ShellError>(detail)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))??;

    crate::emit_host_event(
        &emit_app,
        "agent:workspace-sync",
        json!({
            "action": "workspace_selected",
            "workspace_id": detail.workspace.workspace_id,
            "workspace_name": detail.workspace.name,
            "has_spatial_context": detail.spatial_context.is_some(),
        }),
    );
    Ok(detail)
}

#[tauri::command]
pub async fn workspace_v2_mounts_list(
    window: WebviewWindow,
    workspace_id: String,
) -> Result<Vec<WorkspaceDataMountView>, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AgentHostState>();
        state
            .application()
            .with_store(|store| list_mounts_sorted(store, &workspace_id))
            .map_err(agent_error)?
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn workspace_v2_mount_upsert(
    window: WebviewWindow,
    payload: WorkspaceMountUpsertPayload,
) -> Result<WorkspaceDataMountView, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AgentHostState>();
        state
            .application()
            .with_store(|store| upsert_mount_core(store, payload))
            .map_err(agent_error)?
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn workspace_v2_mount_remove(
    window: WebviewWindow,
    workspace_id: String,
    alias_or_mount_id: String,
) -> Result<bool, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AgentHostState>();
        state
            .application()
            .with_store(|store| remove_mount_core(store, &workspace_id, &alias_or_mount_id))
            .map_err(agent_error)?
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn workspace_v2_spatial_save(
    window: WebviewWindow,
    workspace_id: String,
    spatial: WorkspaceSpatialUpdatePayload,
) -> Result<WorkspaceSpatialContext, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AgentHostState>();
        let now = now_iso();
        let ctx = build_spatial_context_from_payload(&workspace_id, &spatial, &now)?;
        state
            .application()
            .with_store(|store| {
                let saved = store
                    .save_workspace_spatial_context(&ctx)
                    .map_err(|err| ws_err("WORKSPACE_STORE_ERROR", err.to_string()))?;
                if store
                    .get_workspace(&workspace_id)
                    .ok()
                    .flatten()
                    .is_some_and(|w| w.root_dir.is_some())
                {
                    let _ = store.write_workspace_manifest_for_workspace(&workspace_id, &now);
                }
                Ok::<_, ShellError>(saved)
            })
            .map_err(agent_error)?
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn workspace_v2_pick_directory(
    window: WebviewWindow,
    title: Option<String>,
    default_path: Option<String>,
) -> Result<Option<String>, ShellError> {
    validate_application_window(&window)?;
    let app: AppHandle = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut builder = app.dialog().file();
        if let Some(ref t) = title {
            let trimmed = t.trim();
            if !trimmed.is_empty() {
                builder = builder.set_title(trimmed);
            }
        }
        if let Some(ref p) = default_path {
            let trimmed = p.trim();
            if !trimmed.is_empty() {
                let path = PathBuf::from(trimmed);
                if path.is_dir() {
                    builder = builder.set_directory(path);
                }
            }
        }
        let picked = builder.blocking_pick_folder();
        let Some(file_path) = picked else {
            return Ok(None);
        };
        let resolved = file_path.into_path().map_err(|err| {
            ws_err(
                "WORKSPACE_INVALID_PATH",
                format!("selected folder is not a local filesystem path: {err}"),
            )
        })?;
        let canon = fs::canonicalize(&resolved).unwrap_or(resolved);
        Ok(Some(canon.to_string_lossy().into_owned()))
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

// ---------------------------------------------------------------------------
// Three-Channel SteerQueue & Pinned Constraints IPC Commands
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn agent_run_steer_enqueue(
    window: WebviewWindow,
    run_id: String,
    channel: SteerChannel,
    text: String,
    optimistic_id: Option<String>,
) -> Result<SteerItem, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .host()?
            .run_steer_enqueue(&run_id, channel, text, optimistic_id)
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn agent_run_steer_list(
    window: WebviewWindow,
    run_id: String,
    channel: Option<SteerChannel>,
) -> Result<Vec<SteerItem>, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .host()?
            .run_steer_list(&run_id, channel)
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn agent_run_steer_withdraw(
    window: WebviewWindow,
    run_id: String,
    steer_id: String,
) -> Result<bool, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .host()?
            .run_steer_withdraw(&run_id, &steer_id)
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn agent_run_steer_clear(
    window: WebviewWindow,
    run_id: String,
    channel: Option<SteerChannel>,
) -> Result<usize, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .host()?
            .run_steer_clear(&run_id, channel)
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn agent_session_pinned_constraints_list(
    window: WebviewWindow,
    session_id: String,
) -> Result<Vec<PinnedConstraint>, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .host()?
            .pinned_constraints_list(&session_id)
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn agent_session_pinned_constraints_upsert(
    window: WebviewWindow,
    session_id: String,
    constraint: PinnedConstraint,
) -> Result<Vec<PinnedConstraint>, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .host()?
            .pinned_constraints_upsert(&session_id, constraint)
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn agent_session_pinned_constraints_remove(
    window: WebviewWindow,
    session_id: String,
    constraint_id: String,
) -> Result<Vec<PinnedConstraint>, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AgentHostState>()
            .host()?
            .pinned_constraints_remove(&session_id, &constraint_id)
            .map_err(agent_error)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;

    static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "eostage-ws-cmds-{tag}-{}-{}",
            std::process::id(),
            TEST_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn open_temp_store(dir: &Path) -> TaskStore {
        let db_path = dir.join("tasks.sqlite3");
        TaskStore::open(&db_path).unwrap()
    }

    #[test]
    fn rejects_system_dirs_unc_traversal_and_symlinks() {
        let tmp = temp_dir("sec");
        let real = tmp.join("real_ws");
        fs::create_dir_all(&real).unwrap();

        // System directories
        assert!(validate_canonical_directory_path("/etc", "root_dir").is_err());
        assert!(validate_canonical_directory_path("/System", "root_dir").is_err());
        assert!(validate_canonical_directory_path("/", "root_dir").is_err());
        assert!(validate_canonical_directory_path(r"C:\Windows", "root_dir").is_err());
        assert!(validate_canonical_directory_path(r"C:\Windows\System32", "root_dir").is_err());
        // UNC paths
        assert!(validate_canonical_directory_path(r"\\server\share\dir", "root_dir").is_err());
        assert!(validate_canonical_directory_path("//server/share/dir", "root_dir").is_err());
        // Parent traversal
        assert!(validate_canonical_directory_path(
            &format!("{}/../secret", real.display()),
            "root_dir"
        )
        .is_err());
        // Symlink rejection (unix)
        #[cfg(unix)]
        {
            let link = tmp.join("link_ws");
            std::os::unix::fs::symlink(&real, &link).unwrap();
            assert!(
                validate_canonical_directory_path(&link.to_string_lossy(), "root_dir").is_err()
            );
        }
        // Valid directory accepted
        assert!(validate_canonical_directory_path(&real.to_string_lossy(), "root_dir").is_ok());
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn create_mount_upsert_remove_and_default_protection_roundtrip() {
        let tmp = temp_dir("roundtrip");
        let store_dir = tmp.join("store");
        let ws_root = tmp.join("project_a");
        let ro_data = tmp.join("external_sar");
        fs::create_dir_all(&store_dir).unwrap();
        fs::create_dir_all(&ws_root).unwrap();
        fs::create_dir_all(&ro_data).unwrap();
        let sentinel = ro_data.join("scene.tif");
        fs::write(&sentinel, b"keep-me").unwrap();

        let mut store = open_temp_store(&store_dir);

        // Default workspace cannot be deleted.
        let default_ws = store.get_default_workspace().unwrap();
        assert!(store.delete_workspace(&default_ws.workspace_id).is_err());

        // Create workspace scaffolds Dual-Zone dirs + writes workspace.toml.
        let detail = create_workspace_core(
            &mut store,
            Some(&store_dir),
            WorkspaceCreatePayload {
                name: "2023 Turkey EQ".into(),
                root_dir: ws_root.to_string_lossy().into_owned(),
                scratch_root: None,
                default_target_id: None,
                initial_spatial: Some(WorkspaceSpatialUpdatePayload {
                    aoi_name: "Kahramanmaras".into(),
                    bbox_wgs84: Some([36.2, 36.8, 37.9, 38.2]),
                    aoi_geometry_json: None,
                    preferred_crs: Some("EPSG:32637".into()),
                    time_range: Some(("2023-01-25".into(), "2023-02-20".into())),
                    active_basemap: None,
                    viewport_json: None,
                }),
                initial_conda_env: None,
                initial_mounts: vec![],
            },
        )
        .unwrap();
        assert!(ws_root.join("scripts").is_dir());
        assert!(ws_root.join("scratch/outputs").is_dir());
        assert!(ws_root.join(WORKSPACE_MANIFEST_REL_PATH).is_file());
        assert!(detail.manifest_synced);

        // Reserved alias 'scratch' rejected.
        let err = upsert_mount_core(
            &mut store,
            WorkspaceMountUpsertPayload {
                workspace_id: detail.workspace.workspace_id.clone(),
                alias: "scratch".into(),
                uri_or_path: ro_data.to_string_lossy().into_owned(),
                access_mode: Some("read_only_mount".into()),
                media_hint: Some("SAR".into()),
                note: None,
            },
        )
        .unwrap_err();
        assert_eq!(err.code, "WORKSPACE_RESERVED_MOUNT_ALIAS");

        // Valid Zone R mount upsert succeeds.
        let mounted = upsert_mount_core(
            &mut store,
            WorkspaceMountUpsertPayload {
                workspace_id: detail.workspace.workspace_id.clone(),
                alias: "s1_archive".into(),
                uri_or_path: ro_data.to_string_lossy().into_owned(),
                access_mode: Some("read_only_mount".into()),
                media_hint: Some("SAR".into()),
                note: Some("External archive".into()),
            },
        )
        .unwrap();
        assert_eq!(mounted.zone, "R");
        assert!(mounted.exists_on_disk);

        // Cannot remove Zone W scratch mount.
        let rm_err =
            remove_mount_core(&mut store, &detail.workspace.workspace_id, "scratch").unwrap_err();
        assert_eq!(rm_err.code, "WORKSPACE_CANNOT_REMOVE_SCRATCH");

        // Removing Zone R mount detaches DB record and NEVER deletes user disk files.
        assert!(
            remove_mount_core(&mut store, &detail.workspace.workspace_id, "s1_archive").unwrap()
        );
        assert!(sentinel.is_file());
        assert_eq!(fs::read(&sentinel).unwrap(), b"keep-me");

        // Archiving default workspace is forbidden.
        assert!(store
            .archive_workspace(&default_ws.workspace_id, true, &now_iso())
            .is_err());

        // Invalid URI schemes and control chars rejected.
        assert!(normalize_and_validate_mount_uri("ftp://example.org/a", false).is_err());
        assert!(normalize_and_validate_mount_uri("s3://bucket/key\nINJECT", false).is_err());
        assert!(normalize_and_validate_mount_uri("file:///etc/passwd", false).is_err());
        assert!(normalize_and_validate_mount_uri(r"\\server\share\x", false).is_err());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn create_workspace_auto_imports_existing_manifest_non_destructively() {
        let tmp = temp_dir("autoimport");
        let store_dir = tmp.join("store");
        let ws_root = tmp.join("existing_proj");
        fs::create_dir_all(&store_dir).unwrap();
        fs::create_dir_all(ws_root.join(".eostage")).unwrap();
        let manifest_toml = r#"schema_version = 1

[workspace]
id = "ws-disk"
name = "Disk Project"
default_target = "local"

[spatial]
aoi_name = "Yunnan"
bbox = [100.0, 22.0, 104.0, 26.0]

[paths]
scripts_dir = "custom_scripts"
scratch_dir = "scratch"
outputs_dir = "scratch/outputs"
lineage_log = ".eostage/lineage.jsonl"

[[mounts]]
alias = "sar_remote"
uri = "s3://eo-archive/yunnan"
access = "read_only_mount"
media_hint = "SAR"
note = "Imported from disk"
"#;
        fs::write(ws_root.join(WORKSPACE_MANIFEST_REL_PATH), manifest_toml).unwrap();

        let mut store = open_temp_store(&store_dir);
        let detail = create_workspace_core(
            &mut store,
            Some(&store_dir),
            WorkspaceCreatePayload {
                name: "Disk Project".into(),
                root_dir: ws_root.to_string_lossy().into_owned(),
                scratch_root: None,
                default_target_id: None,
                initial_spatial: None,
                initial_conda_env: None,
                initial_mounts: vec![],
            },
        )
        .unwrap();

        // Imported read-only mount and spatial AOI must be present.
        assert!(detail
            .mounts
            .iter()
            .any(|m| m.mount.alias == "sar_remote" && m.zone == "R"));
        assert_eq!(
            detail.spatial_context.as_ref().map(|s| s.aoi_name.as_str()),
            Some("Yunnan")
        );
        // Custom [paths].scripts_dir from disk must be preserved!
        let disk_after = fs::read_to_string(ws_root.join(WORKSPACE_MANIFEST_REL_PATH)).unwrap();
        assert!(disk_after.contains("custom_scripts"));

        let _ = fs::remove_dir_all(&tmp);
    }
}
