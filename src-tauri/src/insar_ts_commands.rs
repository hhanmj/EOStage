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
use crate::insar_ts_engine::{
    default_engine_with_trusted_env, AuditInvariantsRequest, AuditInvariantsResponse,
    QueryPointRequest, QueryPointResponse, QueryProfileRequest, QueryProfileResponse,
    TsEngineError, WorkspaceSummaryRequest, WorkspaceSummaryResponse,
};
use crate::ShellError;

type Res<T> = Result<T, ShellError>;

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

/// Validates that the requested `workspace_dir` matches a host-registered
/// authorized workspace (rejecting ancestor symlinks and unregistered paths).
fn authorize_workspace_root(
    app: &tauri::AppHandle,
    raw_workspace_dir: &str,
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

    let host = app.try_state::<AgentHostState>().ok_or_else(|| {
        TsEngineError::new(
            "INSAR_TS_HOST_UNAVAILABLE",
            "workspace authorization registry is unavailable",
        )
    })?;
    let authorized = host
        .application()
        .with_store(|s| {
            let workspaces = s.list_workspaces(false).map_err(|e| e.to_string())?;
            let matched = workspaces.iter().any(|ws| {
                let root = ws
                    .root_dir
                    .as_deref()
                    .map(PathBuf::from)
                    .unwrap_or_else(|| {
                        let sr = Path::new(&ws.scratch_root);
                        sr.parent().unwrap_or(sr).to_path_buf()
                    });
                std::fs::canonicalize(&root)
                    .map(|p| crate::acp_host::strip_windows_verbatim_prefix(&p) == cand_canon)
                    .unwrap_or(false)
            });
            Ok::<bool, String>(matched)
        })
        .map_err(|_| {
            TsEngineError::new(
                "INSAR_TS_HOST_UNAVAILABLE",
                "failed to query workspace authorization registry",
            )
        })?
        .map_err(|_| {
            TsEngineError::new(
                "INSAR_TS_HOST_UNAVAILABLE",
                "failed to read workspace authorization registry",
            )
        })?;

    if !authorized {
        return Err(TsEngineError::new(
            "INV-BOUNDS-007",
            "requested workspace_dir is not an authorized registered workspace",
        ));
    }
    Ok(cand_canon)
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
