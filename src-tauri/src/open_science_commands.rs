use insar_core::ProxyPolicy;
use insar_provider::open_science::{
    resolve_open_science_files, search_open_science, OpenScienceClientConfig, OpenScienceError,
    OpenScienceFilesRequest, OpenScienceFilesResponse, OpenScienceSearchRequest,
    OpenScienceSearchResponse,
};
use tauri::{State, WebviewWindow};

use crate::application::ApplicationServiceState;
use crate::commands::validate_application_window;
use crate::error::ShellError;

fn map_open_science_error(err: OpenScienceError) -> ShellError {
    let (code, key) = match &err {
        OpenScienceError::InvalidRequest(_) => (
            "OPEN_SCIENCE_INVALID_REQUEST",
            "open_science.invalid_request",
        ),
        OpenScienceError::UnsupportedRepository(_) => (
            "OPEN_SCIENCE_UNSUPPORTED_REPO",
            "open_science.unsupported_repository",
        ),
        OpenScienceError::InvalidUrl(_) => ("OPEN_SCIENCE_BLOCKED_URL", "open_science.blocked_url"),
        OpenScienceError::Http(_) | OpenScienceError::Parse(_) => {
            ("OPEN_SCIENCE_UPSTREAM_ERROR", "open_science.upstream_error")
        }
    };
    let mut shell_err = ShellError::with_code(code, key);
    shell_err.context = Some(err.to_string());
    shell_err
}

fn execute_search_with_policy(
    request: OpenScienceSearchRequest,
    proxy_policy: ProxyPolicy,
) -> Result<OpenScienceSearchResponse, ShellError> {
    let config = OpenScienceClientConfig::default().with_proxy_policy(proxy_policy);
    search_open_science(&request, &config).map_err(map_open_science_error)
}

fn execute_resolve_files_with_policy(
    request: OpenScienceFilesRequest,
    proxy_policy: ProxyPolicy,
) -> Result<OpenScienceFilesResponse, ShellError> {
    let config = OpenScienceClientConfig::default().with_proxy_policy(proxy_policy);
    resolve_open_science_files(&request, &config).map_err(map_open_science_error)
}

#[tauri::command]
pub async fn open_science_search(
    window: WebviewWindow,
    state: State<'_, ApplicationServiceState>,
    request: OpenScienceSearchRequest,
) -> Result<OpenScienceSearchResponse, ShellError> {
    validate_application_window(&window)?;
    let proxy_policy = state.ordinary_proxy_policy();
    tauri::async_runtime::spawn_blocking(move || execute_search_with_policy(request, proxy_policy))
        .await
        .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn open_science_resolve_files(
    window: WebviewWindow,
    state: State<'_, ApplicationServiceState>,
    request: OpenScienceFilesRequest,
) -> Result<OpenScienceFilesResponse, ShellError> {
    validate_application_window(&window)?;
    let proxy_policy = state.ordinary_proxy_policy();
    tauri::async_runtime::spawn_blocking(move || {
        execute_resolve_files_with_policy(request, proxy_policy)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_search_request_maps_to_invalid_request_error_code() {
        let err =
            execute_search_with_policy(OpenScienceSearchRequest::default(), ProxyPolicy::Direct)
                .expect_err("empty search should fail validation");
        assert_eq!(err.code, "OPEN_SCIENCE_INVALID_REQUEST");
        assert_eq!(err.message_key, "open_science.invalid_request");
        assert!(err.context.is_some());
    }

    #[test]
    fn unsupported_doi_maps_to_unsupported_repo_error_code() {
        let err = execute_resolve_files_with_policy(
            OpenScienceFilesRequest {
                doi_or_id: "10.1594/PANGAEA.900001".to_owned(),
                source: None,
            },
            ProxyPolicy::Direct,
        )
        .expect_err("unknown DOI should return unsupported repo");
        assert_eq!(err.code, "OPEN_SCIENCE_UNSUPPORTED_REPO");
        assert_eq!(err.message_key, "open_science.unsupported_repository");
        assert!(err.context.is_some());
    }

    #[test]
    fn blocked_url_error_maps_to_blocked_url_error_code() {
        let err =
            map_open_science_error(OpenScienceError::InvalidUrl("non-https blocked".to_owned()));
        assert_eq!(err.code, "OPEN_SCIENCE_BLOCKED_URL");
        assert_eq!(err.message_key, "open_science.blocked_url");
    }
}
