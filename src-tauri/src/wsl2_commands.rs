//! Window-validated `spawn_blocking` Tauri IPC commands for the Dockerless
//! WSL2 `EOStage-ISCE3` runtime lifecycle (`preflight`, `install`, `uninstall`,
//! `cancel`).
//!
//! Every command validates window authority via `validate_application_window`
//! first, offloads blocking I/O / subprocess work to `spawn_blocking`, and
//! redacts credentials/tokens from all error diagnostics.

use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use tauri::State;

use crate::application::ApplicationServiceState;
use crate::wsl2_bootstrap::{
    cancel_run, install_rootfs, preflight_wsl2, redact_secrets_for_error, uninstall_rootfs,
    Wsl2BootstrapError, Wsl2BootstrapPreflightReport, Wsl2BootstrapRuntimeState, Wsl2CancelReceipt,
    Wsl2CancelRequest, Wsl2InstallReceipt, Wsl2InstallRequest, Wsl2PreflightRequest,
    Wsl2UninstallReceipt, Wsl2UninstallRequest,
};
use crate::ShellError;

type Res<T> = Result<T, ShellError>;

fn map_wsl2_error(err: Wsl2BootstrapError) -> ShellError {
    let mut shell_err = ShellError::with_code(err.code(), "wsl2_runtime.error");
    shell_err.context = Some(redact_secrets_for_error(&err.to_string()));
    shell_err
}

fn map_join_error(err: impl std::fmt::Display) -> ShellError {
    let mut shell_err = ShellError::with_code("WSL2_TASK_JOIN", "wsl2_runtime.error");
    shell_err.context = Some(redact_secrets_for_error(&err.to_string()));
    shell_err
}

async fn run_blocking<T: Send + 'static>(f: impl FnOnce() -> Res<T> + Send + 'static) -> Res<T> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(map_join_error)?
}

#[tauri::command]
pub async fn wsl2_preflight(
    window: tauri::WebviewWindow,
    request: Option<Wsl2PreflightRequest>,
) -> Res<Wsl2BootstrapPreflightReport> {
    crate::commands::validate_application_window(&window)?;
    let req = request.unwrap_or_default();
    run_blocking(move || {
        let cancel = Arc::new(AtomicBool::new(false));
        preflight_wsl2(&req, &cancel).map_err(map_wsl2_error)
    })
    .await
}

#[tauri::command]
pub async fn wsl2_install_rootfs(
    window: tauri::WebviewWindow,
    state: State<'_, ApplicationServiceState>,
    wsl2_rt: State<'_, Wsl2BootstrapRuntimeState>,
    request: Wsl2InstallRequest,
) -> Res<Wsl2InstallReceipt> {
    crate::commands::validate_application_window(&window)?;
    let proxy_policy = state.ordinary_proxy_policy();
    let cancel = wsl2_rt.register_install_cancel();
    run_blocking(move || install_rootfs(&request, proxy_policy, &cancel).map_err(map_wsl2_error))
        .await
}

#[tauri::command]
pub async fn wsl2_uninstall_rootfs(
    window: tauri::WebviewWindow,
    request: Option<Wsl2UninstallRequest>,
) -> Res<Wsl2UninstallReceipt> {
    crate::commands::validate_application_window(&window)?;
    let req = request.unwrap_or_default();
    run_blocking(move || {
        let cancel = Arc::new(AtomicBool::new(false));
        uninstall_rootfs(&req, &cancel).map_err(map_wsl2_error)
    })
    .await
}

#[tauri::command]
pub async fn wsl2_cancel_run(
    window: tauri::WebviewWindow,
    wsl2_rt: State<'_, Wsl2BootstrapRuntimeState>,
    request: Wsl2CancelRequest,
) -> Res<Wsl2CancelReceipt> {
    crate::commands::validate_application_window(&window)?;
    let rt = wsl2_rt.inner().clone();
    run_blocking(move || cancel_run(&rt, &request).map_err(map_wsl2_error)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_wsl2_error_redacts_proxy_credentials_and_preserves_stable_codes() {
        let raw = Wsl2BootstrapError::DownloadFailed(
            "proxy error via https://alice:topsecret123@proxy.example.org:8080/api Bearer secret_tok_99"
                .to_owned(),
        );
        let mapped = map_wsl2_error(raw);
        assert_eq!(mapped.code, "WSL2_DOWNLOAD_FAILED");
        let ctx = mapped.context.unwrap_or_default();
        assert!(!ctx.contains("topsecret123"));
        assert!(!ctx.contains("secret_tok_99"));
        assert!(ctx.contains("https://<redacted>@proxy.example.org:8080/api"));
        assert!(ctx.contains("Bearer <redacted>"));
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn non_windows_preflight_returns_structured_unavailable_report_without_panicking() {
        use insar_agent::wsl2_target::WSL2_REQUIRES_WINDOWS_HOST_CODE;

        let cancel = Arc::new(AtomicBool::new(false));
        let report = preflight_wsl2(&Wsl2PreflightRequest::default(), &cancel).unwrap();
        assert!(!report.available);
        assert!(!report.host_supported);
        assert!(report
            .blockers
            .iter()
            .any(|b| b.contains(WSL2_REQUIRES_WINDOWS_HOST_CODE)));
    }

    #[test]
    fn request_types_reject_unknown_fields() {
        assert!(serde_json::from_str::<Wsl2PreflightRequest>(r#"{"unknown_field":true}"#).is_err());
        assert!(serde_json::from_str::<Wsl2InstallRequest>(
            r#"{"install_dir":"/tmp/a","proxy_password":"secret"}"#
        )
        .is_err());
        assert!(
            serde_json::from_str::<Wsl2UninstallRequest>(r#"{"force_wipe_all":true}"#).is_err()
        );
        assert!(
            serde_json::from_str::<Wsl2CancelRequest>(r#"{"run_id":"r1","token":"secret"}"#)
                .is_err()
        );
    }
}
