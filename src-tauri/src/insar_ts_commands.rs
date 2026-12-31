//! Thin window-validated Tauri IPC commands for the co-sourced scientific
//! InSAR time-series query engine (`insar_ts_engine.rs`).
//!
//! All validation, coordinate math, OLS fitting, and physical-invariant checks
//! live exclusively in `insar_ts_engine.rs` so desktop UI and MCP agent tools
//! never diverge.

use std::path::PathBuf;

use serde::Deserialize;
use tauri::Manager;

use crate::application::ApplicationServiceState;
use crate::external_gis_bridge::redact_sensitive_text;
use crate::insar_ts_engine::{
    default_engine, AuditInvariantsRequest, AuditInvariantsResponse, QueryPointRequest,
    QueryPointResponse, QueryProfileRequest, QueryProfileResponse, TsEngineError,
    WorkspaceSummaryRequest, WorkspaceSummaryResponse,
};
use crate::ShellError;

type Res<T> = Result<T, ShellError>;

#[derive(Debug, Clone, Deserialize)]
pub struct InsarTsQueryPointIpcRequest {
    pub workspace_dir: String,
    #[serde(flatten)]
    pub query: QueryPointRequest,
}

#[derive(Debug, Clone, Deserialize)]
pub struct InsarTsQueryProfileIpcRequest {
    pub workspace_dir: String,
    #[serde(flatten)]
    pub query: QueryProfileRequest,
}

#[derive(Debug, Clone, Deserialize)]
pub struct InsarTsWorkspaceSummaryIpcRequest {
    pub workspace_dir: String,
    #[serde(flatten)]
    pub query: WorkspaceSummaryRequest,
}

#[derive(Debug, Clone, Deserialize)]
pub struct InsarTsAuditInvariantsIpcRequest {
    pub workspace_dir: String,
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
        let data_dir =
            crate::application::resolve_app_data_dir(&app.state::<ApplicationServiceState>());
        let ws_root = PathBuf::from(&request.workspace_dir);
        default_engine(data_dir)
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
        let data_dir =
            crate::application::resolve_app_data_dir(&app.state::<ApplicationServiceState>());
        let ws_root = PathBuf::from(&request.workspace_dir);
        default_engine(data_dir)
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
        let data_dir =
            crate::application::resolve_app_data_dir(&app.state::<ApplicationServiceState>());
        let ws_root = PathBuf::from(&request.workspace_dir);
        default_engine(data_dir)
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
        let data_dir =
            crate::application::resolve_app_data_dir(&app.state::<ApplicationServiceState>());
        let ws_root = PathBuf::from(&request.workspace_dir);
        default_engine(data_dir)
            .audit_invariants(&ws_root, &request.query)
            .map_err(map_ts_error)
    })
    .await
}
