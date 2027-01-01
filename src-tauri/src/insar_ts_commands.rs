//! Thin window-validated Tauri IPC commands for the co-sourced scientific
//! InSAR time-series query engine (`insar_ts_engine.rs`).
//!
//! All validation, coordinate math, OLS fitting, and physical-invariant checks
//! live exclusively in `insar_ts_engine.rs` so desktop UI and MCP agent tools
//! never diverge.

use std::path::{Component, Path, PathBuf};

use insar_agent::session::StoreAccess;
use serde::Deserialize;
use tauri::Manager;

use crate::agent::AgentHostState;
use crate::application::ApplicationServiceState;
use crate::external_gis_bridge::redact_sensitive_text;
use crate::hyp3::{load_store_unlocked as load_hyp3_store_unlocked, Hyp3RuntimeState};
use crate::ifg_manifest::IfgManifestRuntimeState;
use crate::insar_project::{
    InsarProjectRuntimeState, INSAR_PROJECTS_INDEX_FILENAME, INSAR_PROJECT_MANIFEST_FILENAME,
};
use crate::insar_ts_cf_overlay::{
    list_cf_grids_in_workspace, render_cf_grid_overlay_in_workspace, AuthorizedWorkspaceRoot,
    ListCfGridsRequest, ListCfGridsResponse, RenderCfGridOverlayRequest,
    RenderCfGridOverlayResponse,
};
use crate::insar_ts_engine::{
    default_engine_with_trusted_env, AuditInvariantsRequest, AuditInvariantsResponse,
    QueryPointRequest, QueryPointResponse, QueryProfileRequest, QueryProfileResponse,
    TsEngineError, WorkspaceSummaryRequest, WorkspaceSummaryResponse,
};
use crate::ShellError;

type Res<T> = Result<T, ShellError>;

const IFG_MANIFEST_FILE: &str = "ifg_product_manifest.v1.json";
const MAX_AUTH_JSON_BYTES: u64 = 2 * 1024 * 1024;
pub(crate) const MAX_RUN_STATUS_BYTES: u64 = 2 * 1024 * 1024;
const RUN_STATUS_REL_PATHS: [&str; 2] = [
    "mintpy/.eostage/run_status.json",
    ".eostage/run_status.json",
];
const MINTPY_OUTPUT_MARKERS: [&str; 6] = [
    "velocity.h5",
    "geo_velocity.h5",
    "timeseries.h5",
    "timeseries_base.h5",
    "derived/velocity_corrected.h5",
    "geo/geo_velocity.h5",
];

#[derive(Debug, Default, Deserialize)]
struct RunStatusMintpyDirView {
    #[serde(default)]
    mintpy_dir: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct IfgManifestAuthView {
    #[serde(default)]
    materialized_workspaces: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
struct ProjectIndexAuthView {
    #[serde(default)]
    entries: Vec<ProjectIndexEntryAuthView>,
}

#[derive(Debug, Default, Deserialize)]
struct ProjectIndexEntryAuthView {
    #[serde(default)]
    root_dir: String,
}

#[derive(Debug, Default, Deserialize)]
struct ProjectManifestAuthView {
    #[serde(default)]
    linked_mintpy_workspace_dir: Option<String>,
    #[serde(default)]
    runs: Vec<ProjectRunAuthView>,
}

#[derive(Debug, Default, Deserialize)]
struct ProjectRunAuthView {
    #[serde(default)]
    workspace_dir: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct InsarTsQueryPointIpcRequest {
    pub workspace_dir: String,
    #[serde(default)]
    pub conda_env_path: Option<String>,
    #[serde(flatten)]
    pub query: QueryPointRequest,
}

#[derive(Debug, Clone, Deserialize)]
pub struct InsarTsQueryProfileIpcRequest {
    pub workspace_dir: String,
    #[serde(default)]
    pub conda_env_path: Option<String>,
    #[serde(flatten)]
    pub query: QueryProfileRequest,
}

#[derive(Debug, Clone, Deserialize)]
pub struct InsarTsWorkspaceSummaryIpcRequest {
    pub workspace_dir: String,
    #[serde(default)]
    pub conda_env_path: Option<String>,
    #[serde(flatten)]
    pub query: WorkspaceSummaryRequest,
}

#[derive(Debug, Clone, Deserialize)]
pub struct InsarTsAuditInvariantsIpcRequest {
    pub workspace_dir: String,
    #[serde(default)]
    pub conda_env_path: Option<String>,
    #[serde(flatten)]
    pub query: AuditInvariantsRequest,
}

#[derive(Debug, Clone, Deserialize)]
pub struct InsarTsListCfGridsIpcRequest {
    pub workspace_dir: String,
    #[serde(flatten)]
    pub query: ListCfGridsRequest,
}

#[derive(Debug, Clone, Deserialize)]
pub struct InsarTsRenderCfGridOverlayIpcRequest {
    pub workspace_dir: String,
    #[serde(flatten)]
    pub query: RenderCfGridOverlayRequest,
}

fn map_ts_error(err: TsEngineError) -> ShellError {
    let mut shell_err = ShellError::with_code("INSAR_TS_ERROR", "insar_ts.error");
    shell_err.context = Some(redact_sensitive_text(&err.to_string()));
    shell_err
}

fn map_join_error(err: impl std::fmt::Display) -> ShellError {
    let mut shell_err = ShellError::with_code("INSAR_TS_TASK_JOIN", "insar_ts.error");
    shell_err.context = Some(redact_sensitive_text(&err.to_string()));
    shell_err
}

#[cfg(target_os = "macos")]
fn is_macos_root_alias(path: &Path) -> bool {
    let expected = match path.to_str() {
        Some("/var") => "private/var",
        Some("/tmp") => "private/tmp",
        Some("/etc") => "private/etc",
        _ => return false,
    };
    std::fs::read_link(path)
        .map(|target| {
            let s = target.to_string_lossy();
            s == expected || s == format!("/{expected}")
        })
        .unwrap_or(false)
}

#[cfg(not(target_os = "macos"))]
fn is_macos_root_alias(_path: &Path) -> bool {
    false
}

pub(crate) fn reject_symlink_ancestors(path: &Path) -> Result<(), TsEngineError> {
    let mut cur = PathBuf::new();
    for comp in path.components() {
        cur.push(comp);
        if let Ok(meta) = std::fs::symlink_metadata(&cur) {
            if meta.file_type().is_symlink() && !is_macos_root_alias(&cur) {
                return Err(TsEngineError::new(
                    "INV-BOUNDS-007",
                    "workspace root path must not contain symlinks",
                ));
            }
        }
    }
    Ok(())
}

/// Reads a regular, non-symlink JSON file with a strict byte cap.
/// Returns `Ok(None)` ONLY when the file is genuinely absent (`ErrorKind::NotFound`).
/// Returns `Err(...)` for symlinked ancestors/target, non-regular entries,
/// oversized payloads, I/O errors, or invalid JSON.
pub(crate) fn read_non_symlink_json_file_bounded_checked<T: serde::de::DeserializeOwned>(
    path: &Path,
    max_bytes: u64,
) -> Result<Option<T>, TsEngineError> {
    use std::io::Read;
    reject_symlink_ancestors(path)?;
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(TsEngineError::new(
                "INV-BOUNDS-007",
                format!("failed to inspect metadata file: {e}"),
            ));
        }
    };
    if meta.file_type().is_symlink() {
        return Err(TsEngineError::new(
            "INV-BOUNDS-007",
            "symlinks are forbidden for metadata file",
        ));
    }
    if !meta.is_file() {
        return Err(TsEngineError::new(
            "INV-BOUNDS-007",
            "metadata file must be a regular file",
        ));
    }
    if meta.len() > max_bytes {
        return Err(TsEngineError::new(
            "INV-BOUNDS-007",
            format!("metadata file exceeds maximum size ({max_bytes} bytes)"),
        ));
    }
    let file = std::fs::File::open(path).map_err(|e| {
        TsEngineError::new(
            "INV-BOUNDS-007",
            format!("failed to open metadata file: {e}"),
        )
    })?;
    let mut buf = Vec::new();
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|e| {
            TsEngineError::new(
                "INV-BOUNDS-007",
                format!("failed to read metadata file: {e}"),
            )
        })?;
    if (buf.len() as u64) > max_bytes {
        return Err(TsEngineError::new(
            "INV-BOUNDS-007",
            format!("metadata file exceeds maximum size ({max_bytes} bytes)"),
        ));
    }
    let parsed = serde_json::from_slice(&buf).map_err(|e| {
        TsEngineError::new(
            "INSAR_SERDE_ERROR",
            format!("failed to parse metadata JSON: {e}"),
        )
    })?;
    Ok(Some(parsed))
}

pub(crate) fn read_non_symlink_json_file_bounded<T: serde::de::DeserializeOwned>(
    path: &Path,
    max_bytes: u64,
) -> Option<T> {
    read_non_symlink_json_file_bounded_checked(path, max_bytes)
        .ok()
        .flatten()
}

fn read_non_symlink_json_file<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    read_non_symlink_json_file_bounded(path, MAX_AUTH_JSON_BYTES)
}

fn canonicalize_authorized_entry(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    reject_symlink_ancestors(path).ok()?;
    let canon = std::fs::canonicalize(path).ok()?;
    if !canon.is_dir() {
        return None;
    }
    Some(crate::acp_host::strip_windows_verbatim_prefix(&canon))
}

fn collect_manifest_authorized_workspaces(data_dir: &Path) -> Vec<PathBuf> {
    let path = data_dir.join(IFG_MANIFEST_FILE);
    let Some(parsed) = read_non_symlink_json_file::<IfgManifestAuthView>(&path) else {
        return Vec::new();
    };
    parsed
        .materialized_workspaces
        .into_iter()
        .filter_map(|ws| {
            let trimmed = ws.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(PathBuf::from(trimmed))
            }
        })
        .collect()
}

fn collect_hyp3_authorized_workspaces(data_dir: &Path) -> Vec<PathBuf> {
    let Ok(store) = load_hyp3_store_unlocked(data_dir) else {
        return Vec::new();
    };
    store
        .materialized_workspaces
        .into_iter()
        .filter_map(|ws| {
            let trimmed = ws.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(PathBuf::from(trimmed))
            }
        })
        .collect()
}

fn collect_project_authorized_workspaces(data_dir: &Path) -> Vec<PathBuf> {
    let index_path = data_dir.join(INSAR_PROJECTS_INDEX_FILENAME);
    let Some(index) = read_non_symlink_json_file::<ProjectIndexAuthView>(&index_path) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in index.entries {
        let root_trimmed = entry.root_dir.trim();
        if root_trimmed.is_empty() {
            continue;
        }
        let root_path = PathBuf::from(root_trimmed);
        let Some(indexed_root_canon) = canonicalize_authorized_entry(&root_path) else {
            continue;
        };
        out.push(indexed_root_canon.clone());
        let manifest_path = indexed_root_canon.join(INSAR_PROJECT_MANIFEST_FILENAME);
        let Some(manifest) = read_non_symlink_json_file::<ProjectManifestAuthView>(&manifest_path)
        else {
            continue;
        };
        // Never trust sidecar `root_dir` or paths escaping the indexed canonical project root.
        let mut push_if_descendant = |raw: Option<String>| {
            let Some(val) = raw else { return };
            let trimmed = val.trim();
            if trimmed.is_empty() {
                return;
            }
            let cand_path = PathBuf::from(trimmed);
            if let Some(cand_canon) = canonicalize_authorized_entry(&cand_path) {
                if cand_canon != indexed_root_canon && cand_canon.starts_with(&indexed_root_canon) {
                    out.push(cand_canon);
                }
            }
        };
        push_if_descendant(manifest.linked_mintpy_workspace_dir);
        for run in manifest.runs {
            push_if_descendant(run.workspace_dir);
        }
    }
    out
}

/// Pure fail-closed workspace authorization check accepting exact canonical
/// matches against registered V2 workspace roots, registered InSAR project
/// roots/runs, or authorized materialized InSAR workspace directories.
fn authorize_workspace_root_from_sources(
    raw_workspace_dir: &str,
    v2_roots: &[PathBuf],
    materialized_workspaces: &[PathBuf],
) -> Result<PathBuf, TsEngineError> {
    let trimmed = raw_workspace_dir.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err(TsEngineError::new(
            "INV-BOUNDS-007",
            "workspace_dir must be a non-empty authorized workspace path",
        ));
    }
    let candidate = PathBuf::from(trimmed);
    if !candidate.is_absolute() {
        return Err(TsEngineError::new(
            "INV-BOUNDS-007",
            "workspace_dir must be an absolute authorized workspace path",
        ));
    }
    reject_symlink_ancestors(&candidate)?;
    let cand_canon = crate::acp_host::strip_windows_verbatim_prefix(
        &std::fs::canonicalize(&candidate).map_err(|_| {
            TsEngineError::new(
                "INV-BOUNDS-007",
                "authorized workspace directory does not exist or is inaccessible",
            )
        })?,
    );
    if !cand_canon.is_dir() {
        return Err(TsEngineError::new(
            "INV-BOUNDS-007",
            "workspace_dir must point to an existing directory",
        ));
    }

    let matched = v2_roots
        .iter()
        .chain(materialized_workspaces.iter())
        .any(|allowed| canonicalize_authorized_entry(allowed).as_ref() == Some(&cand_canon));

    if !matched {
        return Err(TsEngineError::new(
            "INV-BOUNDS-007",
            "requested workspace_dir is not an authorized registered workspace",
        ));
    }
    Ok(cand_canon)
}

/// Validates that the requested `workspace_dir` matches a trusted host-registered
/// authority: V2 `AgentHostState` workspaces, `IfgManifestRuntimeState`
/// materialized workspaces, `Hyp3RuntimeState` materialized workspaces, or
/// `InsarProjectRuntimeState` project roots/linked/run workspaces.
/// Status caches are never treated as authorization authorities.
pub(crate) fn authorize_workspace_root(
    app: &tauri::AppHandle,
    raw_workspace_dir: &str,
) -> Result<PathBuf, TsEngineError> {
    let data_dir = app
        .try_state::<ApplicationServiceState>()
        .map(|s| crate::application::resolve_app_data_dir(&s));
    let mut v2_roots: Vec<PathBuf> = Vec::new();
    let mut materialized: Vec<PathBuf> = Vec::new();
    let mut any_registry = false;

    if let Some(host) = app.try_state::<AgentHostState>() {
        any_registry = true;
        if let Ok(Ok(roots)) = host.application().with_store(|s| {
            let workspaces = s.list_workspaces(false).map_err(|e| e.to_string())?;
            let collected = workspaces
                .into_iter()
                .map(|ws| {
                    ws.root_dir
                        .as_deref()
                        .map(PathBuf::from)
                        .unwrap_or_else(|| {
                            let sr = Path::new(&ws.scratch_root);
                            sr.parent().unwrap_or(sr).to_path_buf()
                        })
                })
                .collect::<Vec<_>>();
            Ok::<Vec<PathBuf>, String>(collected)
        }) {
            v2_roots.extend(roots);
        }
    }

    if let Some(data_dir_path) = data_dir.as_deref() {
        if app.try_state::<IfgManifestRuntimeState>().is_some() {
            any_registry = true;
            materialized.extend(collect_manifest_authorized_workspaces(data_dir_path));
        }

        if app.try_state::<Hyp3RuntimeState>().is_some() {
            any_registry = true;
            materialized.extend(collect_hyp3_authorized_workspaces(data_dir_path));
        }

        if app.try_state::<InsarProjectRuntimeState>().is_some() {
            any_registry = true;
            materialized.extend(collect_project_authorized_workspaces(data_dir_path));
        }
    }

    if !any_registry {
        return Err(TsEngineError::new(
            "INSAR_TS_HOST_UNAVAILABLE",
            "workspace authorization registry is unavailable",
        ));
    }

    authorize_workspace_root_from_sources(raw_workspace_dir, &v2_roots, &materialized)
}

pub(crate) fn has_confined_mintpy_output(candidate_dir: &Path, ws_root_canon: &Path) -> bool {
    let Ok(dir_meta) = std::fs::symlink_metadata(candidate_dir) else {
        return false;
    };
    if dir_meta.file_type().is_symlink() || !dir_meta.is_dir() {
        return false;
    }
    if reject_symlink_ancestors(candidate_dir).is_err() {
        return false;
    }
    let Ok(cand_canon) = std::fs::canonicalize(candidate_dir) else {
        return false;
    };
    let cand_canon = crate::acp_host::strip_windows_verbatim_prefix(&cand_canon);
    if !cand_canon.is_dir() || !cand_canon.starts_with(ws_root_canon) {
        return false;
    }
    MINTPY_OUTPUT_MARKERS.iter().any(|marker| {
        let marker_path = cand_canon.join(marker);
        let Ok(meta) = std::fs::symlink_metadata(&marker_path) else {
            return false;
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            return false;
        }
        if reject_symlink_ancestors(&marker_path).is_err() {
            return false;
        }
        std::fs::canonicalize(&marker_path)
            .ok()
            .map(|c| crate::acp_host::strip_windows_verbatim_prefix(&c))
            .is_some_and(|c| c.starts_with(&cand_canon) && c.starts_with(ws_root_canon))
    })
}

/// Single authoritative confined MintPy target resolver shared by `status`,
/// `overview`, `query_pixel`, and co-sourced TS recovery.
///
/// Priority order (never climbs above `ws_root_canon`):
/// 1. `<ws>/mintpy` if it exists:
///    - symlink / non-directory / metadata error -> `Err(...)` (fail closed, never falls back)
///    - directory with confined MintPy outputs -> `Ok(Some(canon_nested))`
///    - directory without outputs -> `Ok(None)` (never crosses into flat `<ws>`)
/// 2. Flat `<ws>` ONLY when `<ws>/mintpy` is genuinely absent (`NotFound`) and
///    `<ws>` itself contains confined non-symlink MintPy outputs -> `Ok(Some(ws_canon))`.
pub(crate) fn resolve_authoritative_mintpy_target(
    ws_root_canon: &Path,
) -> Result<Option<PathBuf>, TsEngineError> {
    let ws_canon = crate::acp_host::strip_windows_verbatim_prefix(ws_root_canon);
    let nested_mintpy = ws_canon.join("mintpy");
    match std::fs::symlink_metadata(&nested_mintpy) {
        Ok(meta) if meta.file_type().is_symlink() => Err(TsEngineError::new(
            "INV-BOUNDS-007",
            "symlinks are forbidden for MintPy output directory",
        )),
        Ok(meta) if !meta.is_dir() => Err(TsEngineError::new(
            "INV-BOUNDS-007",
            "MintPy output path must be a regular directory",
        )),
        Ok(_) => {
            if !has_confined_mintpy_output(&nested_mintpy, &ws_canon) {
                return Ok(None);
            }
            let canon = crate::acp_host::strip_windows_verbatim_prefix(
                &std::fs::canonicalize(&nested_mintpy).map_err(|e| {
                    TsEngineError::new(
                        "INV-BOUNDS-007",
                        format!("failed to canonicalize MintPy output directory: {e}"),
                    )
                })?,
            );
            if !canon.starts_with(&ws_canon) {
                return Err(TsEngineError::new(
                    "INV-BOUNDS-007",
                    "MintPy output directory escapes authorized workspace root",
                ));
            }
            Ok(Some(canon))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            Ok(has_confined_mintpy_output(&ws_canon, &ws_canon).then_some(ws_canon))
        }
        Err(e) => Err(TsEngineError::new(
            "INV-BOUNDS-007",
            format!("failed to inspect MintPy output directory: {e}"),
        )),
    }
}

/// Shared confined MintPy directory resolver delegating to
/// [`resolve_authoritative_mintpy_target`]. Returns `None` on symlinked/invalid
/// nested `<ws>/mintpy` so callers never fall back to flat `<ws>`.
#[cfg(test)]
pub(crate) fn resolve_confined_mintpy_dir(ws_root_canon: &Path) -> Option<PathBuf> {
    resolve_authoritative_mintpy_target(ws_root_canon)
        .ok()
        .flatten()
}

/// Validates that `mintpy_dir` is a non-symlink canonical directory strictly
/// inside `ws_root_canon` and that none of its confined subdirectories or HDF5
/// artifacts are symlinks or escape confinement.
pub(crate) fn verify_confined_mintpy_artifacts(
    mintpy_dir: &Path,
    ws_root_canon: &Path,
) -> Result<PathBuf, TsEngineError> {
    let ws_canon = crate::acp_host::strip_windows_verbatim_prefix(ws_root_canon);
    let meta = std::fs::symlink_metadata(mintpy_dir).map_err(|_| {
        TsEngineError::new(
            "INV-BOUNDS-007",
            "MintPy output directory does not exist or is inaccessible",
        )
    })?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(TsEngineError::new(
            "INV-BOUNDS-007",
            "symlinks are forbidden for MintPy output directory",
        ));
    }
    reject_symlink_ancestors(mintpy_dir)?;
    let mintpy_canon = crate::acp_host::strip_windows_verbatim_prefix(
        &std::fs::canonicalize(mintpy_dir).map_err(|_| {
            TsEngineError::new(
                "INV-BOUNDS-007",
                "failed to canonicalize MintPy output directory",
            )
        })?,
    );
    if !mintpy_canon.is_dir() || !mintpy_canon.starts_with(&ws_canon) {
        return Err(TsEngineError::new(
            "INV-BOUNDS-007",
            "MintPy output directory escapes authorized workspace root",
        ));
    }
    crate::insar_ts_engine::verify_no_mintpy_symlinks(&mintpy_canon)?;
    Ok(mintpy_canon)
}

fn read_persisted_run_status_mintpy_dirs(ws_root_canon: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for rel in RUN_STATUS_REL_PATHS {
        let status_path = ws_root_canon.join(rel);
        if reject_symlink_ancestors(&status_path).is_err() {
            continue;
        }
        let Some(parsed) = read_non_symlink_json_file_bounded::<RunStatusMintpyDirView>(
            &status_path,
            MAX_RUN_STATUS_BYTES,
        ) else {
            continue;
        };
        if let Some(dir) = parsed.mintpy_dir {
            let trimmed = dir.trim();
            if !trimmed.is_empty() && !trimmed.contains('\0') {
                out.push(trimmed.to_owned());
            }
        }
    }
    out
}

/// Safely recovers a copied/moved MintPy workspace when `.eostage/run_status.json`
/// still records an old absolute `mintpy_dir` (or when a flat workspace omits the
/// `mintpy/` subdirectory). Never recovers from `..` traversal, symlinks, XOR
/// `cf_grid_rel_path` requests, or arbitrary external paths not recorded in the
/// workspace's own non-symlink `run_status.json`, and never climbs from a nested
/// run `<project_root>/<sub_rel>/mintpy` up to `<project_root>/mintpy`.
fn resolve_moved_workspace_mintpy_rel_dir(
    ws_root: &Path,
    requested: Option<&str>,
    cf_grid_rel_path: Option<&str>,
) -> Result<Option<String>, TsEngineError> {
    if cf_grid_rel_path.is_some() {
        return Ok(None);
    }
    let Some(raw) = requested.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if raw.contains('\0') {
        return Ok(None);
    }
    let raw_path = Path::new(raw);
    if raw_path
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Ok(None);
    }
    let Some(ws_root_canon) = canonicalize_authorized_entry(ws_root) else {
        return Ok(None);
    };

    if raw_path.is_absolute() {
        let normalized_raw = raw.replace('\\', "/").trim_end_matches('/').to_owned();
        let target_canon = match std::fs::symlink_metadata(raw_path) {
            Ok(meta) if meta.file_type().is_symlink() => None,
            Ok(_) => std::fs::canonicalize(raw_path)
                .ok()
                .map(|c| crate::acp_host::strip_windows_verbatim_prefix(&c)),
            Err(_) => None,
        };
        let target_missing_or_outside = target_canon
            .as_ref()
            .is_none_or(|c| !c.starts_with(&ws_root_canon));
        // If caller explicitly passed the flat workspace root while `<ws>/mintpy` is
        // authoritative, rebind to `"mintpy"` (and fail closed if `<ws>/mintpy` is a symlink).
        if !target_missing_or_outside && target_canon.as_deref() == Some(ws_root_canon.as_path()) {
            if let Some(resolved) = resolve_authoritative_mintpy_target(&ws_root_canon)? {
                if resolved != ws_root_canon {
                    return Ok(Some("mintpy".to_owned()));
                }
            }
            return Ok(None);
        }
        let is_stale_from_status = read_persisted_run_status_mintpy_dirs(&ws_root_canon)
            .into_iter()
            .any(|recorded| recorded.replace('\\', "/").trim_end_matches('/') == normalized_raw);
        if !is_stale_from_status || !target_missing_or_outside {
            return Ok(None);
        }
        if let Some(resolved) = resolve_authoritative_mintpy_target(&ws_root_canon)? {
            return Ok(Some(if resolved == ws_root_canon {
                ".".to_owned()
            } else {
                "mintpy".to_owned()
            }));
        }
        return Ok(None);
    }

    // Relative path: reject symlink ancestors explicitly.
    let normalized_rel = raw.replace('\\', "/").trim_end_matches('/').to_owned();
    let joined = ws_root_canon.join(&normalized_rel);
    if reject_symlink_ancestors(&joined).is_err() {
        return Ok(None);
    }

    // Stale flat root `"."` when nested `<ws>/mintpy` is authoritative (or symlinked -> fail closed).
    if normalized_rel == "." {
        if let Some(resolved) = resolve_authoritative_mintpy_target(&ws_root_canon)? {
            if resolved != ws_root_canon {
                return Ok(Some("mintpy".to_owned()));
            }
        }
        return Ok(None);
    }

    // Existing relative nested run dir `<sub_rel>` (not `mintpy` / `*/mintpy`):
    // if `<sub_rel>/mintpy` is authoritative, rebind to `<sub_rel>/mintpy` (symlink fails closed).
    if normalized_rel != "mintpy" && !normalized_rel.ends_with("/mintpy") {
        if let Ok(meta) = std::fs::symlink_metadata(&joined) {
            if !meta.file_type().is_symlink() && meta.is_dir() {
                let sub_canon = crate::acp_host::strip_windows_verbatim_prefix(
                    &std::fs::canonicalize(&joined).map_err(|e| {
                        TsEngineError::new(
                            "INV-BOUNDS-007",
                            format!("failed to canonicalize MintPy run directory: {e}"),
                        )
                    })?,
                );
                if sub_canon.starts_with(&ws_root_canon) {
                    if let Some(resolved) = resolve_authoritative_mintpy_target(&sub_canon)? {
                        if resolved != sub_canon {
                            return Ok(Some(format!("{normalized_rel}/mintpy")));
                        }
                    }
                }
            }
            return Ok(None);
        }
    }

    // Relative path: refuse recovery if any existing entry or symlink is present.
    if std::fs::symlink_metadata(&joined).is_ok() {
        return Ok(None);
    }

    // Root-level flat workspace (`"mintpy"` missing, outputs directly at `ws_root_canon`).
    if normalized_rel == "mintpy" {
        return Ok(
            has_confined_mintpy_output(&ws_root_canon, &ws_root_canon).then(|| ".".to_owned())
        );
    }

    // Nested run flat workspace (`"<sub_rel>/mintpy"` missing -> check ONLY `"<sub_rel>"`,
    // never climbing up to `ws_root_canon` or a sibling run!).
    if let Some(sub_rel) = normalized_rel.strip_suffix("/mintpy") {
        if sub_rel.is_empty()
            || Path::new(sub_rel).components().any(|c| {
                matches!(
                    c,
                    Component::ParentDir | Component::RootDir | Component::Prefix(_)
                )
            })
        {
            return Ok(None);
        }
        let sub_dir = ws_root_canon.join(sub_rel);
        if has_confined_mintpy_output(&sub_dir, &ws_root_canon) {
            return Ok(Some(sub_rel.to_owned()));
        }
    }
    Ok(None)
}

fn maybe_recover_moved_mintpy_rel_dir(
    ws_root: &Path,
    mintpy_rel_dir: &mut Option<String>,
    cf_grid_rel_path: Option<&str>,
) -> Result<(), TsEngineError> {
    if let Some(recovered) = resolve_moved_workspace_mintpy_rel_dir(
        ws_root,
        mintpy_rel_dir.as_deref(),
        cf_grid_rel_path,
    )? {
        *mintpy_rel_dir = Some(recovered);
    }
    Ok(())
}

async fn run_blocking<T: Send + 'static>(f: impl FnOnce() -> Res<T> + Send + 'static) -> Res<T> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(map_join_error)?
}

#[tauri::command]
pub async fn insar_ts_query_point(
    window: tauri::WebviewWindow,
    request: InsarTsQueryPointIpcRequest,
) -> Res<QueryPointResponse> {
    crate::commands::validate_application_window(&window)?;
    let app = window.app_handle().clone();
    run_blocking(move || {
        let ws_root =
            authorize_workspace_root(&app, &request.workspace_dir).map_err(map_ts_error)?;
        let mut query = request.query;
        maybe_recover_moved_mintpy_rel_dir(
            &ws_root,
            &mut query.mintpy_rel_dir,
            query.cf_grid_rel_path.as_deref(),
        )
        .map_err(map_ts_error)?;
        let data_dir =
            crate::application::resolve_app_data_dir(&app.state::<ApplicationServiceState>());
        default_engine_with_trusted_env(data_dir, request.conda_env_path)
            .query_point(&ws_root, &query)
            .map_err(map_ts_error)
    })
    .await
}

#[tauri::command]
pub async fn insar_ts_query_profile(
    window: tauri::WebviewWindow,
    request: InsarTsQueryProfileIpcRequest,
) -> Res<QueryProfileResponse> {
    crate::commands::validate_application_window(&window)?;
    let app = window.app_handle().clone();
    run_blocking(move || {
        let ws_root =
            authorize_workspace_root(&app, &request.workspace_dir).map_err(map_ts_error)?;
        let mut query = request.query;
        maybe_recover_moved_mintpy_rel_dir(
            &ws_root,
            &mut query.mintpy_rel_dir,
            query.cf_grid_rel_path.as_deref(),
        )
        .map_err(map_ts_error)?;
        let data_dir =
            crate::application::resolve_app_data_dir(&app.state::<ApplicationServiceState>());
        default_engine_with_trusted_env(data_dir, request.conda_env_path)
            .query_profile(&ws_root, &query)
            .map_err(map_ts_error)
    })
    .await
}

#[tauri::command]
pub async fn insar_ts_workspace_summary(
    window: tauri::WebviewWindow,
    request: InsarTsWorkspaceSummaryIpcRequest,
) -> Res<WorkspaceSummaryResponse> {
    crate::commands::validate_application_window(&window)?;
    let app = window.app_handle().clone();
    run_blocking(move || {
        let ws_root =
            authorize_workspace_root(&app, &request.workspace_dir).map_err(map_ts_error)?;
        let mut query = request.query;
        maybe_recover_moved_mintpy_rel_dir(
            &ws_root,
            &mut query.mintpy_rel_dir,
            query.cf_grid_rel_path.as_deref(),
        )
        .map_err(map_ts_error)?;
        let data_dir =
            crate::application::resolve_app_data_dir(&app.state::<ApplicationServiceState>());
        default_engine_with_trusted_env(data_dir, request.conda_env_path)
            .workspace_summary(&ws_root, &query)
            .map_err(map_ts_error)
    })
    .await
}

#[tauri::command]
pub async fn insar_ts_audit_invariants(
    window: tauri::WebviewWindow,
    request: InsarTsAuditInvariantsIpcRequest,
) -> Res<AuditInvariantsResponse> {
    crate::commands::validate_application_window(&window)?;
    let app = window.app_handle().clone();
    run_blocking(move || {
        let ws_root =
            authorize_workspace_root(&app, &request.workspace_dir).map_err(map_ts_error)?;
        let mut query = request.query;
        maybe_recover_moved_mintpy_rel_dir(
            &ws_root,
            &mut query.mintpy_rel_dir,
            query.cf_grid_rel_path.as_deref(),
        )
        .map_err(map_ts_error)?;
        let data_dir =
            crate::application::resolve_app_data_dir(&app.state::<ApplicationServiceState>());
        default_engine_with_trusted_env(data_dir, request.conda_env_path)
            .audit_invariants(&ws_root, &query)
            .map_err(map_ts_error)
    })
    .await
}

#[cfg(unix)]
fn open_dir_identity_nofollow(path: &Path) -> Result<(u64, u64), TsEngineError> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let c_path = CString::new(path.as_os_str().as_bytes()).map_err(|_| {
        TsEngineError::new(
            "INV-BOUNDS-007",
            "authorized workspace root contains invalid NUL byte",
        )
    })?;
    let fd = unsafe {
        libc::open(
            c_path.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(TsEngineError::new(
            "INV-BOUNDS-007",
            "authorized workspace root could not be pinned without following symlinks",
        ));
    }
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    let fstat_rc = unsafe { libc::fstat(fd, &mut st) };
    unsafe {
        libc::close(fd);
    }
    if fstat_rc != 0 || (st.st_mode & libc::S_IFMT) != libc::S_IFDIR {
        return Err(TsEngineError::new(
            "INV-BOUNDS-007",
            "authorized workspace root must be a non-symlink directory",
        ));
    }
    #[allow(clippy::unnecessary_cast)]
    Ok((st.st_dev as u64, st.st_ino as u64))
}

fn collect_authorized_workspace_sources(
    app: &tauri::AppHandle,
) -> Result<(Vec<PathBuf>, Vec<PathBuf>), TsEngineError> {
    let data_dir = app
        .try_state::<ApplicationServiceState>()
        .map(|s| crate::application::resolve_app_data_dir(&s));
    let mut v2_roots: Vec<PathBuf> = Vec::new();
    let mut materialized: Vec<PathBuf> = Vec::new();
    let mut any_registry = false;

    if let Some(host) = app.try_state::<AgentHostState>() {
        any_registry = true;
        if let Ok(Ok(roots)) = host.application().with_store(|s| {
            let workspaces = s.list_workspaces(false).map_err(|e| e.to_string())?;
            let collected = workspaces
                .into_iter()
                .map(|ws| {
                    ws.root_dir
                        .as_deref()
                        .map(PathBuf::from)
                        .unwrap_or_else(|| {
                            let sr = Path::new(&ws.scratch_root);
                            sr.parent().unwrap_or(sr).to_path_buf()
                        })
                })
                .collect::<Vec<_>>();
            Ok::<Vec<PathBuf>, String>(collected)
        }) {
            v2_roots.extend(roots);
        }
    }

    if let Some(data_dir_path) = data_dir.as_deref() {
        if app.try_state::<IfgManifestRuntimeState>().is_some() {
            any_registry = true;
            materialized.extend(collect_manifest_authorized_workspaces(data_dir_path));
        }

        if app.try_state::<Hyp3RuntimeState>().is_some() {
            any_registry = true;
            materialized.extend(collect_hyp3_authorized_workspaces(data_dir_path));
        }

        if app.try_state::<InsarProjectRuntimeState>().is_some() {
            any_registry = true;
            materialized.extend(collect_project_authorized_workspaces(data_dir_path));
        }
    }

    if !any_registry {
        return Err(TsEngineError::new(
            "INSAR_TS_HOST_UNAVAILABLE",
            "workspace authorization registry is unavailable",
        ));
    }

    Ok((v2_roots, materialized))
}

fn authorize_workspace_root_bound_from_sources(
    raw_workspace_dir: &str,
    v2_roots: &[PathBuf],
    materialized_workspaces: &[PathBuf],
) -> Result<AuthorizedWorkspaceRoot, TsEngineError> {
    let trimmed = raw_workspace_dir.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err(TsEngineError::new(
            "INV-BOUNDS-007",
            "workspace_dir must be a non-empty authorized workspace path",
        ));
    }
    let candidate = PathBuf::from(trimmed);
    if !candidate.is_absolute() {
        return Err(TsEngineError::new(
            "INV-BOUNDS-007",
            "workspace_dir must be an absolute authorized workspace path",
        ));
    }
    reject_symlink_ancestors(&candidate)?;
    let cand_canon = crate::acp_host::strip_windows_verbatim_prefix(
        &std::fs::canonicalize(&candidate).map_err(|_| {
            TsEngineError::new(
                "INV-BOUNDS-007",
                "authorized workspace directory does not exist or is inaccessible",
            )
        })?,
    );
    if !cand_canon.is_dir() {
        return Err(TsEngineError::new(
            "INV-BOUNDS-007",
            "workspace_dir must point to an existing directory",
        ));
    }

    #[cfg(unix)]
    let cand_identity = open_dir_identity_nofollow(&cand_canon)?;

    let matched = v2_roots
        .iter()
        .chain(materialized_workspaces.iter())
        .any(|allowed| {
            let Some(allowed_canon) = canonicalize_authorized_entry(allowed) else {
                return false;
            };
            if allowed_canon != cand_canon {
                return false;
            }
            #[cfg(unix)]
            {
                // Verify the kernel directory object identity directly against
                // the registered root entry during authorization itself.
                matches!(open_dir_identity_nofollow(&allowed_canon), Ok(id) if id == cand_identity)
            }
            #[cfg(not(unix))]
            {
                true
            }
        });

    if !matched {
        return Err(TsEngineError::new(
            "INV-BOUNDS-007",
            "requested workspace_dir is not an authorized registered workspace",
        ));
    }

    Ok(AuthorizedWorkspaceRoot {
        path: cand_canon,
        #[cfg(unix)]
        unix_identity: Some(cand_identity),
    })
}

fn authorize_workspace_root_bound(
    app: &tauri::AppHandle,
    raw_workspace_dir: &str,
) -> Result<AuthorizedWorkspaceRoot, TsEngineError> {
    let (v2_roots, materialized) = collect_authorized_workspace_sources(app)?;
    authorize_workspace_root_bound_from_sources(raw_workspace_dir, &v2_roots, &materialized)
}

#[tauri::command]
pub async fn insar_ts_list_cf_grids(
    window: tauri::WebviewWindow,
    request: InsarTsListCfGridsIpcRequest,
) -> Res<ListCfGridsResponse> {
    crate::commands::validate_application_window(&window)?;
    let app = window.app_handle().clone();
    run_blocking(move || {
        let ws_root =
            authorize_workspace_root_bound(&app, &request.workspace_dir).map_err(map_ts_error)?;
        list_cf_grids_in_workspace(&ws_root, &request.query).map_err(map_ts_error)
    })
    .await
}

#[tauri::command]
pub async fn insar_ts_render_cf_grid_overlay(
    window: tauri::WebviewWindow,
    request: InsarTsRenderCfGridOverlayIpcRequest,
) -> Res<RenderCfGridOverlayResponse> {
    crate::commands::validate_application_window(&window)?;
    let app = window.app_handle().clone();
    run_blocking(move || {
        let ws_root =
            authorize_workspace_root_bound(&app, &request.workspace_dir).map_err(map_ts_error)?;
        render_cf_grid_overlay_in_workspace(&ws_root, &request.query).map_err(map_ts_error)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "eostage_insar_ts_cmd_{label}_{}_{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp test dir");
        fs::canonicalize(&dir).unwrap_or(dir)
    }

    #[test]
    fn authorize_workspace_accepts_v2_and_materialized_and_rejects_unregistered() {
        let root = make_temp_dir("auth");
        let v2_ws = root.join("v2_project");
        let mat_ws = root.join("materialized_insar_ws");
        let rogue_status_ws = root.join("untrusted_status_cache_dir");
        fs::create_dir_all(&v2_ws).expect("create v2_ws");
        fs::create_dir_all(&mat_ws).expect("create mat_ws");
        fs::create_dir_all(&rogue_status_ws).expect("create rogue_status_ws");

        let v2_canon = fs::canonicalize(&v2_ws).expect("canon v2");
        let mat_canon = fs::canonicalize(&mat_ws).expect("canon mat");

        // Registered V2 workspace accepted.
        let ok_v2 = authorize_workspace_root_from_sources(
            v2_ws.to_str().expect("utf8 path"),
            std::slice::from_ref(&v2_ws),
            &[],
        )
        .expect("v2 root must be accepted");
        assert_eq!(
            ok_v2,
            crate::acp_host::strip_windows_verbatim_prefix(&v2_canon)
        );

        // Authorized materialized InSAR workspace accepted even without V2 root match.
        let ok_mat = authorize_workspace_root_from_sources(
            mat_ws.to_str().expect("utf8 path"),
            std::slice::from_ref(&v2_ws),
            std::slice::from_ref(&mat_ws),
        )
        .expect("materialized workspace must be accepted");
        assert_eq!(
            ok_mat,
            crate::acp_host::strip_windows_verbatim_prefix(&mat_canon)
        );

        // Unregistered/status-cache-only directory strictly rejected with INV-BOUNDS-007.
        let err_rogue = authorize_workspace_root_from_sources(
            rogue_status_ws.to_str().expect("utf8 path"),
            std::slice::from_ref(&v2_ws),
            std::slice::from_ref(&mat_ws),
        )
        .expect_err("unregistered directory must be rejected");
        assert_eq!(err_rogue.code, "INV-BOUNDS-007");

        // Relative and empty paths rejected with INV-BOUNDS-007.
        assert_eq!(
            authorize_workspace_root_from_sources(
                "",
                std::slice::from_ref(&v2_ws),
                std::slice::from_ref(&mat_ws),
            )
            .expect_err("empty must fail")
            .code,
            "INV-BOUNDS-007"
        );
        assert_eq!(
            authorize_workspace_root_from_sources(
                "relative/path",
                std::slice::from_ref(&v2_ws),
                std::slice::from_ref(&mat_ws),
            )
            .expect_err("relative must fail")
            .code,
            "INV-BOUNDS-007"
        );

        #[cfg(unix)]
        {
            let link_ws = root.join("symlink_ws");
            std::os::unix::fs::symlink(&mat_ws, &link_ws).expect("create symlink");
            let err_link = authorize_workspace_root_from_sources(
                link_ws.to_str().expect("utf8 path"),
                &[],
                &[link_ws.clone(), mat_ws.clone()],
            )
            .expect_err("symlink workspace must be rejected");
            assert_eq!(err_link.code, "INV-BOUNDS-007");
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn collect_manifest_authorized_workspaces_reads_only_materialized_entries() {
        let data_dir = make_temp_dir("manifest_auth");
        let mat_a = data_dir.join("ws_a");
        let stack_only = data_dir.join("stack_only_unmaterialized");
        fs::create_dir_all(&mat_a).expect("create ws_a");
        fs::create_dir_all(&stack_only).expect("create stack_only");

        let manifest = serde_json::json!({
            "schema_version": 1,
            "materialized_workspaces": [mat_a],
            "stacks": [
                { "workspace_dir": stack_only }
            ]
        });
        fs::write(
            data_dir.join(IFG_MANIFEST_FILE),
            serde_json::to_string(&manifest).expect("serialize manifest"),
        )
        .expect("write manifest");

        let collected = collect_manifest_authorized_workspaces(&data_dir);
        assert_eq!(collected.len(), 1);
        assert!(authorize_workspace_root_from_sources(
            mat_a.to_str().expect("utf8"),
            &[],
            &collected,
        )
        .is_ok());
        assert!(authorize_workspace_root_from_sources(
            stack_only.to_str().expect("utf8"),
            &[],
            &collected,
        )
        .is_err());

        let _ = fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn collect_project_authorized_workspaces_enforces_descendants_of_indexed_root() {
        let data_dir = make_temp_dir("project_auth");
        let proj_root = data_dir.join("proj_a");
        let linked_inside = proj_root.join("linked_ws");
        let run_ws = proj_root.join("04_Inversion_Runs").join("run_1");
        let forged_root = data_dir.join("forged_root");
        let forged_linked = data_dir.join("forged_linked_outside");
        let forged_run = data_dir.join("forged_run_outside");
        fs::create_dir_all(&proj_root).expect("create proj_root");
        fs::create_dir_all(&linked_inside).expect("create linked_inside");
        fs::create_dir_all(&run_ws).expect("create run_ws");
        fs::create_dir_all(&forged_root).expect("create forged_root");
        fs::create_dir_all(&forged_linked).expect("create forged_linked");
        fs::create_dir_all(&forged_run).expect("create forged_run");

        let index = serde_json::json!({
            "schema_version": 1,
            "entries": [
                {
                    "project_id": "proj-1",
                    "name": "Proj A",
                    "root_dir": proj_root,
                    "updated_at": "2026-12-31T00:00:00Z"
                }
            ]
        });
        fs::write(
            data_dir.join(INSAR_PROJECTS_INDEX_FILENAME),
            serde_json::to_string(&index).expect("serialize index"),
        )
        .expect("write index");

        let manifest = serde_json::json!({
            "schema_version": 1,
            "project_id": "proj-1",
            "name": "Proj A",
            "root_dir": forged_root,
            "linked_mintpy_workspace_dir": linked_inside,
            "runs": [
                { "workspace_dir": run_ws },
                { "workspace_dir": forged_run },
                { "workspace_dir": null }
            ]
        });
        fs::write(
            proj_root.join(INSAR_PROJECT_MANIFEST_FILENAME),
            serde_json::to_string(&manifest).expect("serialize manifest"),
        )
        .expect("write manifest");

        let collected = collect_project_authorized_workspaces(&data_dir);
        assert!(authorize_workspace_root_from_sources(
            proj_root.to_str().expect("utf8"),
            &[],
            &collected,
        )
        .is_ok());
        assert!(authorize_workspace_root_from_sources(
            linked_inside.to_str().expect("utf8"),
            &[],
            &collected,
        )
        .is_ok());
        assert!(authorize_workspace_root_from_sources(
            run_ws.to_str().expect("utf8"),
            &[],
            &collected,
        )
        .is_ok());
        // Sidecar paths outside indexed_root must all be rejected.
        for outside in [&forged_root, &forged_linked, &forged_run] {
            assert_eq!(
                authorize_workspace_root_from_sources(
                    outside.to_str().expect("utf8"),
                    &[],
                    &collected,
                )
                .expect_err("forged outside path must fail")
                .code,
                "INV-BOUNDS-007"
            );
        }

        // Also test forged linked_mintpy_workspace_dir pointing outside indexed_root.
        let manifest_outside_linked = serde_json::json!({
            "schema_version": 1,
            "project_id": "proj-1",
            "name": "Proj A",
            "linked_mintpy_workspace_dir": forged_linked,
            "runs": []
        });
        fs::write(
            proj_root.join(INSAR_PROJECT_MANIFEST_FILENAME),
            serde_json::to_string(&manifest_outside_linked).expect("serialize forged manifest"),
        )
        .expect("write forged manifest");
        let collected2 = collect_project_authorized_workspaces(&data_dir);
        assert_eq!(
            authorize_workspace_root_from_sources(
                forged_linked.to_str().expect("utf8"),
                &[],
                &collected2,
            )
            .expect_err("forged linked outside path must fail")
            .code,
            "INV-BOUNDS-007"
        );

        let _ = fs::remove_dir_all(&data_dir);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_root_alias_allows_var_alias_and_rejects_arbitrary_symlink() {
        let root = make_temp_dir("macos_alias");
        let real = root.join("real");
        let fake = root.join("fake_link");
        fs::create_dir_all(&real).expect("create real");
        std::os::unix::fs::symlink(&real, &fake).expect("create fake link");

        assert!(is_macos_root_alias(Path::new("/var")));
        assert!(!is_macos_root_alias(&fake));
        assert!(reject_symlink_ancestors(&fake).is_err());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn moved_workspace_recovers_stale_run_status_mintpy_dir_and_rejects_escapes() {
        let root = make_temp_dir("moved_ws_recovery");
        let copied_ws = root.join("copied_ws");
        let mintpy_dir = copied_ws.join("mintpy");
        let meta_dir = mintpy_dir.join(".eostage");
        let old_abs_mintpy = root.join("old_machine_ws").join("mintpy");
        let arbitrary_outside = root.join("arbitrary_outside");
        fs::create_dir_all(&meta_dir).expect("create meta dir");
        fs::create_dir_all(&arbitrary_outside).expect("create outside dir");
        fs::write(mintpy_dir.join("velocity.h5"), b"stub").expect("write velocity");
        fs::write(
            meta_dir.join("run_status.json"),
            serde_json::to_string(&serde_json::json!({
                "mintpy_dir": old_abs_mintpy
            }))
            .expect("serialize run_status"),
        )
        .expect("write run_status");

        // Stale absolute mintpy_dir matching run_status.json recovers strictly to "mintpy".
        assert_eq!(
            resolve_moved_workspace_mintpy_rel_dir(
                &copied_ws,
                Some(old_abs_mintpy.to_str().expect("utf8")),
                None,
            ),
            Ok(Some("mintpy".to_owned()))
        );

        // Arbitrary outside path NOT matching run_status.json is NEVER recovered.
        assert_eq!(
            resolve_moved_workspace_mintpy_rel_dir(
                &copied_ws,
                Some(arbitrary_outside.to_str().expect("utf8")),
                None,
            ),
            Ok(None)
        );

        // Traversal and XOR cf_grid_rel_path are NEVER recovered.
        assert_eq!(
            resolve_moved_workspace_mintpy_rel_dir(&copied_ws, Some("../escape"), None),
            Ok(None)
        );
        assert_eq!(
            resolve_moved_workspace_mintpy_rel_dir(&copied_ws, Some("sub/../mintpy"), None,),
            Ok(None)
        );
        assert_eq!(
            resolve_moved_workspace_mintpy_rel_dir(
                &copied_ws,
                Some(old_abs_mintpy.to_str().expect("utf8")),
                Some("cube.nc"),
            ),
            Ok(None)
        );

        // Flat workspace fallback ("mintpy" missing, velocity.h5 directly at ws root -> ".").
        let flat_ws = root.join("flat_ws");
        fs::create_dir_all(&flat_ws).expect("create flat ws");
        fs::write(flat_ws.join("timeseries.h5"), b"stub").expect("write ts");
        assert_eq!(
            resolve_moved_workspace_mintpy_rel_dir(&flat_ws, Some("mintpy"), None),
            Ok(Some(".".to_owned()))
        );

        // Empty workspace without any MintPy HDF5 outputs does NOT recover.
        let empty_ws = root.join("empty_ws");
        fs::create_dir_all(&empty_ws).expect("create empty ws");
        assert_eq!(
            resolve_moved_workspace_mintpy_rel_dir(&empty_ws, Some("mintpy"), None),
            Ok(None)
        );

        // Symlinked mintpy directory and symlinked HDF5 marker are rejected fail-closed.
        #[cfg(unix)]
        {
            let sym_ws = root.join("sym_ws");
            fs::create_dir_all(&sym_ws).expect("create sym ws");
            let ext_mintpy = root.join("ext_mintpy");
            fs::create_dir_all(&ext_mintpy).expect("create ext mintpy");
            fs::write(ext_mintpy.join("velocity.h5"), b"stub").expect("write ext vel");
            std::os::unix::fs::symlink(&ext_mintpy, sym_ws.join("mintpy")).expect("symlink dir");
            assert_eq!(
                resolve_moved_workspace_mintpy_rel_dir(&sym_ws, Some("mintpy"), None),
                Ok(None)
            );
            assert!(
                resolve_moved_workspace_mintpy_rel_dir(&sym_ws, Some("."), None).is_err(),
                "requesting flat '.' when nested mintpy is a symlink must fail closed"
            );

            let sym_file_ws = root.join("sym_file_ws");
            let sym_file_mintpy = sym_file_ws.join("mintpy");
            fs::create_dir_all(&sym_file_mintpy).expect("create sym file mintpy");
            std::os::unix::fs::symlink(
                ext_mintpy.join("velocity.h5"),
                sym_file_mintpy.join("velocity.h5"),
            )
            .expect("symlink marker");
            assert!(!has_confined_mintpy_output(&sym_file_mintpy, &sym_file_ws));

            // Symlinked run_status.json must not authorize stale path recovery.
            let sym_status_ws = root.join("sym_status_ws");
            let sym_status_meta = sym_status_ws.join("mintpy").join(".eostage");
            fs::create_dir_all(&sym_status_meta).expect("create sym status meta");
            fs::write(sym_status_ws.join("mintpy").join("velocity.h5"), b"stub")
                .expect("write vel");
            let ext_status = root.join("ext_run_status.json");
            fs::write(
                &ext_status,
                serde_json::to_string(&serde_json::json!({ "mintpy_dir": old_abs_mintpy }))
                    .expect("serialize ext status"),
            )
            .expect("write ext status");
            std::os::unix::fs::symlink(&ext_status, sym_status_meta.join("run_status.json"))
                .expect("symlink status");
            assert_eq!(
                resolve_moved_workspace_mintpy_rel_dir(
                    &sym_status_ws,
                    Some(old_abs_mintpy.to_str().expect("utf8")),
                    None,
                ),
                Ok(None)
            );
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn nested_flat_run_recovers_only_own_dir_and_rejects_oversized_run_status() {
        let root = make_temp_dir("nested_flat_and_cap");
        let proj = root.join("proj");
        let run_flat = proj.join("04_Inversion_Runs").join("run_flat");
        let run_empty = proj.join("04_Inversion_Runs").join("run_empty");
        let parent_mintpy = proj.join("mintpy");
        fs::create_dir_all(&run_flat).expect("create run_flat");
        fs::create_dir_all(&run_empty).expect("create run_empty");
        fs::create_dir_all(&parent_mintpy).expect("create parent_mintpy");
        fs::write(run_flat.join("velocity.h5"), b"stub").expect("write run_flat vel");
        fs::write(parent_mintpy.join("velocity.h5"), b"stub").expect("write parent vel");

        // Nested flat run recovers strictly to its own directory (never parent mintpy).
        assert_eq!(
            resolve_moved_workspace_mintpy_rel_dir(
                &proj,
                Some("04_Inversion_Runs/run_flat/mintpy"),
                None,
            ),
            Ok(Some("04_Inversion_Runs/run_flat".to_owned()))
        );

        // Nested run missing outputs MUST NOT climb up to parent project's mintpy.
        assert_eq!(
            resolve_moved_workspace_mintpy_rel_dir(
                &proj,
                Some("04_Inversion_Runs/run_empty/mintpy"),
                None,
            ),
            Ok(None)
        );

        // Dual-layout workspace (both nested `<ws>/mintpy` and flat `<ws>`) MUST rebind
        // stale flat `"."`, stale flat absolute path, and stale flat `"<sub_rel>"` to nested!
        let dual_ws = root.join("dual_rebind_ws");
        fs::create_dir_all(dual_ws.join("mintpy")).expect("create dual nested");
        fs::write(dual_ws.join("velocity.h5"), b"flat").expect("flat vel");
        fs::write(dual_ws.join("mintpy").join("velocity.h5"), b"nested").expect("nested vel");
        assert_eq!(
            resolve_moved_workspace_mintpy_rel_dir(&dual_ws, Some("."), None),
            Ok(Some("mintpy".to_owned()))
        );
        assert_eq!(
            resolve_moved_workspace_mintpy_rel_dir(
                &dual_ws,
                Some(dual_ws.to_str().expect("utf8")),
                None,
            ),
            Ok(Some("mintpy".to_owned()))
        );
        let run_dual = proj.join("04_Inversion_Runs").join("run_dual");
        fs::create_dir_all(run_dual.join("mintpy")).expect("create run_dual nested");
        fs::write(run_dual.join("velocity.h5"), b"flat").expect("run_dual flat vel");
        fs::write(run_dual.join("mintpy").join("velocity.h5"), b"nested")
            .expect("run_dual nested vel");
        assert_eq!(
            resolve_moved_workspace_mintpy_rel_dir(&proj, Some("04_Inversion_Runs/run_dual"), None),
            Ok(Some("04_Inversion_Runs/run_dual/mintpy".to_owned()))
        );

        // Oversized run_status.json (> 2 MiB) is rejected by bounded reader.
        let huge_ws = root.join("huge_status_ws");
        let huge_meta = huge_ws.join("mintpy").join(".eostage");
        fs::create_dir_all(&huge_meta).expect("create huge meta");
        fs::write(huge_ws.join("mintpy").join("velocity.h5"), b"stub").expect("write vel");
        let old_dir = root.join("old_huge_ws").join("mintpy");
        let padding = "x".repeat((MAX_RUN_STATUS_BYTES as usize) + 128);
        let huge_json = format!(
            "{{\"mintpy_dir\":\"{}\",\"pad\":\"{padding}\"}}",
            old_dir.to_string_lossy()
        );
        fs::write(huge_meta.join("run_status.json"), huge_json).expect("write huge json");
        assert!(read_persisted_run_status_mintpy_dirs(&huge_ws).is_empty());
        assert_eq!(
            resolve_moved_workspace_mintpy_rel_dir(
                &huge_ws,
                Some(old_dir.to_str().expect("utf8")),
                None,
            ),
            Ok(None)
        );

        let _ = fs::remove_dir_all(&root);
    }
}
