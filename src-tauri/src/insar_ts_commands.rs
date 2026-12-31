//! Thin window-validated Tauri IPC commands for the co-sourced scientific
//! InSAR time-series query engine (`insar_ts_engine.rs`).
//!
//! All validation, coordinate math, OLS fitting, and physical-invariant checks
//! live exclusively in `insar_ts_engine.rs` so desktop UI and MCP agent tools
//! never diverge.

use std::path::{Path, PathBuf};

use insar_agent::session::StoreAccess;
use serde::Deserialize;
use tauri::Manager;

use crate::agent::AgentHostState;
use crate::application::ApplicationServiceState;
use crate::external_gis_bridge::redact_sensitive_text;
use crate::hyp3::{load_store_unlocked as load_hyp3_store_unlocked, Hyp3RuntimeState};
use crate::ifg_manifest::IfgManifestRuntimeState;
use crate::insar_mintpy::InsarMintpyRuntimeState;
use crate::insar_ts_engine::{
    default_engine_with_trusted_env, AuditInvariantsRequest, AuditInvariantsResponse,
    QueryPointRequest, QueryPointResponse, QueryProfileRequest, QueryProfileResponse,
    TsEngineError, WorkspaceSummaryRequest, WorkspaceSummaryResponse,
};
use crate::ShellError;

type Res<T> = Result<T, ShellError>;

const IFG_MANIFEST_FILE: &str = "ifg_product_manifest.v1.json";

#[derive(Debug, Default, Deserialize)]
struct IfgManifestAuthView {
    #[serde(default)]
    materialized_workspaces: Vec<String>,
    #[serde(default)]
    stacks: Vec<IfgManifestStackAuthView>,
}

#[derive(Debug, Default, Deserialize)]
struct IfgManifestStackAuthView {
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

fn reject_symlink_ancestors(path: &Path) -> Result<(), TsEngineError> {
    let mut cur = PathBuf::new();
    for comp in path.components() {
        cur.push(comp);
        if let Ok(meta) = std::fs::symlink_metadata(&cur) {
            if meta.file_type().is_symlink() {
                return Err(TsEngineError::new(
                    "INV-BOUNDS-007",
                    "workspace root path must not contain symlinks",
                ));
            }
        }
    }
    Ok(())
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
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    let Ok(parsed) = serde_json::from_str::<IfgManifestAuthView>(&text) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for ws in parsed.materialized_workspaces {
        let trimmed = ws.trim();
        if !trimmed.is_empty() {
            out.push(PathBuf::from(trimmed));
        }
    }
    for stack in parsed.stacks {
        if let Some(ws) = stack.workspace_dir {
            let trimmed = ws.trim();
            if !trimmed.is_empty() {
                out.push(PathBuf::from(trimmed));
            }
        }
    }
    out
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

/// Pure fail-closed workspace authorization check accepting exact canonical
/// matches against registered V2 workspace roots or authorized materialized
/// InSAR workspace directories.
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

/// Validates that the requested `workspace_dir` matches a host-registered V2
/// workspace root or an already-authorized materialized InSAR workspace tracked
/// by `IfgManifestRuntimeState`, `Hyp3RuntimeState`, or `InsarMintpyRuntimeState`
/// (rejecting ancestor symlinks and unregistered paths).
fn authorize_workspace_root(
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
        if let Some(ifg_state) = app.try_state::<IfgManifestRuntimeState>() {
            any_registry = true;
            if let Ok(resp) = ifg_state.list_manifests_readonly(data_dir_path) {
                for stack in resp.stacks {
                    if let Some(ws) = stack.workspace_dir {
                        let trimmed = ws.trim();
                        if !trimmed.is_empty() {
                            materialized.push(PathBuf::from(trimmed));
                        }
                    }
                }
            }
            materialized.extend(collect_manifest_authorized_workspaces(data_dir_path));
        }

        if app.try_state::<Hyp3RuntimeState>().is_some() {
            any_registry = true;
            materialized.extend(collect_hyp3_authorized_workspaces(data_dir_path));
        }
    }

    if let Some(mintpy_state) = app.try_state::<InsarMintpyRuntimeState>() {
        any_registry = true;
        if let Some(status) = mintpy_state.latest_status() {
            let trimmed = status.workspace_dir.trim();
            if !trimmed.is_empty() {
                materialized.push(PathBuf::from(trimmed));
            }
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
        let data_dir =
            crate::application::resolve_app_data_dir(&app.state::<ApplicationServiceState>());
        default_engine_with_trusted_env(data_dir, request.conda_env_path)
            .query_point(&ws_root, &request.query)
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
        let data_dir =
            crate::application::resolve_app_data_dir(&app.state::<ApplicationServiceState>());
        default_engine_with_trusted_env(data_dir, request.conda_env_path)
            .query_profile(&ws_root, &request.query)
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
        let data_dir =
            crate::application::resolve_app_data_dir(&app.state::<ApplicationServiceState>());
        default_engine_with_trusted_env(data_dir, request.conda_env_path)
            .workspace_summary(&ws_root, &request.query)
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
        let data_dir =
            crate::application::resolve_app_data_dir(&app.state::<ApplicationServiceState>());
        default_engine_with_trusted_env(data_dir, request.conda_env_path)
            .audit_invariants(&ws_root, &request.query)
            .map_err(map_ts_error)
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
        let rogue_ws = root.join("unregistered_dir");
        fs::create_dir_all(&v2_ws).expect("create v2_ws");
        fs::create_dir_all(&mat_ws).expect("create mat_ws");
        fs::create_dir_all(&rogue_ws).expect("create rogue_ws");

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

        // Unregistered directory strictly rejected with INV-BOUNDS-007.
        let err_rogue = authorize_workspace_root_from_sources(
            rogue_ws.to_str().expect("utf8 path"),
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
    fn collect_manifest_authorized_workspaces_reads_materialized_and_stack_entries() {
        let data_dir = make_temp_dir("manifest_auth");
        let mat_a = data_dir.join("ws_a");
        let mat_b = data_dir.join("ws_b");
        fs::create_dir_all(&mat_a).expect("create ws_a");
        fs::create_dir_all(&mat_b).expect("create ws_b");

        let manifest = serde_json::json!({
            "schema_version": 1,
            "materialized_workspaces": [mat_a],
            "stacks": [
                { "workspace_dir": mat_b },
                { "workspace_dir": null }
            ]
        });
        fs::write(
            data_dir.join(IFG_MANIFEST_FILE),
            serde_json::to_string(&manifest).expect("serialize manifest"),
        )
        .expect("write manifest");

        let collected = collect_manifest_authorized_workspaces(&data_dir);
        assert_eq!(collected.len(), 2);
        assert!(authorize_workspace_root_from_sources(
            mat_a.to_str().expect("utf8"),
            &[],
            &collected,
        )
        .is_ok());
        assert!(authorize_workspace_root_from_sources(
            mat_b.to_str().expect("utf8"),
            &[],
            &collected,
        )
        .is_ok());

        let _ = fs::remove_dir_all(&data_dir);
    }
}
