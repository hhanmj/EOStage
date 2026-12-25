//! Bridge between Tauri direct/catalog downloaders and
//! [`insar_download::DirectTransferFacade`].
//!
//! Snapshots any active thread-local external download task context into
//! `Send + Sync` closures so multi-segment Range worker threads report live
//! combined progress and observe pause/cancel flags immediately.

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use insar_application_service::{ApplicationService, ExternalDownloadTaskControlState};
use insar_core::{
    resolve_channel_proxy, NetworkSourceChannel, ParsedNetworkProxyFile, ProxyPolicy,
};
use insar_download::{
    DirectTransferError, DirectTransferFacade, DirectTransferRequest, DirectTransferResult,
    DomainProfile, ExpectedChecksum, TransferAuth, TransferOptions,
};

struct ActiveExternalTransferContext {
    service: Arc<ApplicationService>,
    dataset: String,
    task_id: String,
    item_id: String,
    _output_root: std::path::PathBuf,
}

thread_local! {
    static ACTIVE_EXTERNAL_TRANSFER: std::cell::RefCell<Option<ActiveExternalTransferContext>> =
        const { std::cell::RefCell::new(None) };
}

pub(crate) struct ActiveExternalTransferGuard {
    prev: Option<ActiveExternalTransferContext>,
}

impl ActiveExternalTransferGuard {
    pub(crate) fn enter(
        service: Arc<ApplicationService>,
        dataset: String,
        task_id: String,
        item_id: String,
        output_root: std::path::PathBuf,
    ) -> Self {
        let prev = ACTIVE_EXTERNAL_TRANSFER.with(|slot| {
            slot.borrow_mut().replace(ActiveExternalTransferContext {
                service,
                dataset,
                task_id,
                item_id,
                _output_root: output_root,
            })
        });
        Self { prev }
    }
}

impl Drop for ActiveExternalTransferGuard {
    fn drop(&mut self) {
        let prev = self.prev.take();
        ACTIVE_EXTERNAL_TRANSFER.with(|slot| {
            *slot.borrow_mut() = prev;
        });
    }
}

pub(crate) fn active_external_transfer_control_state() -> Option<ExternalDownloadTaskControlState> {
    ACTIVE_EXTERNAL_TRANSFER.with(|slot| {
        slot.borrow().as_ref().map(|ctx| {
            ctx.service
                .pending_external_download_item_control_state(&ctx.task_id, &ctx.item_id)
        })
    })
}

pub(crate) fn report_active_external_transfer_progress(
    bytes_completed: u64,
    total_bytes: Option<u64>,
    bytes_per_second: f64,
) {
    ACTIVE_EXTERNAL_TRANSFER.with(|slot| {
        if let Some(ctx) = slot.borrow().as_ref() {
            ctx.service.report_pending_external_download_progress(
                &ctx.dataset,
                &ctx.task_id,
                &ctx.item_id,
                bytes_completed,
                total_bytes,
                bytes_per_second,
            );
        }
    });
}

#[derive(Clone)]
struct ExternalTaskSnapshot {
    service: Arc<ApplicationService>,
    dataset: String,
    task_id: String,
    item_id: String,
}

impl ExternalTaskSnapshot {
    fn from_active_thread() -> Option<Self> {
        ACTIVE_EXTERNAL_TRANSFER.with(|slot| {
            slot.borrow().as_ref().map(|ctx| Self {
                service: ctx.service.clone(),
                dataset: ctx.dataset.clone(),
                task_id: ctx.task_id.clone(),
                item_id: ctx.item_id.clone(),
            })
        })
    }

    fn control_state(&self) -> ExternalDownloadTaskControlState {
        self.service
            .pending_external_download_item_control_state(&self.task_id, &self.item_id)
    }

    fn report_progress(&self, bytes_completed: u64, total_bytes: Option<u64>, bps: f64) {
        self.service.report_pending_external_download_progress(
            &self.dataset,
            &self.task_id,
            &self.item_id,
            bytes_completed,
            total_bytes,
            bps,
        );
    }
}

pub(crate) fn proxy_policy_for_app_dir(app_data_dir: &Path, url: &str) -> ProxyPolicy {
    let parsed = ParsedNetworkProxyFile::load_from_app_data_dir(app_data_dir);
    let ch = reqwest::Url::parse(url)
        .ok()
        .and_then(|u| NetworkSourceChannel::from_url(&u))
        .unwrap_or(NetworkSourceChannel::Earthdata);
    resolve_channel_proxy(&parsed, ch)
        .to_provider_policy()
        .route()
}

pub(crate) fn transfer_auth_from_parts(
    bearer: Option<&str>,
    basic: Option<&(String, String)>,
) -> Result<TransferAuth, String> {
    if let Some(tok) = bearer.map(str::trim).filter(|s| !s.is_empty()) {
        return TransferAuth::bearer(tok).map_err(|e| format!("INVALID_AUTH_TOKEN: {e}"));
    }
    if let Some((user, pass)) = basic {
        return TransferAuth::basic(user.as_str(), pass.as_str())
            .map_err(|e| format!("INVALID_AUTH_BASIC: {e}"));
    }
    Ok(TransferAuth::None)
}

#[derive(Clone, Debug)]
pub(crate) struct DirectBridgeParams<'a> {
    pub app_data_dir: &'a Path,
    pub url: &'a str,
    pub dest: &'a Path,
    pub domain_profile: DomainProfile,
    pub max_bytes: u64,
    pub expected_size: Option<u64>,
    pub checksum: Option<ExpectedChecksum>,
    pub strict_part_context: bool,
    pub allow_loopback: bool,
    pub timeout_secs: u64,
    pub context_tag: &'a str,
    pub host_allowlist_fn: Option<fn(&str) -> bool>,
    pub cancel_flag: Option<&'a AtomicBool>,
}

/// Validates initial URL against an optional caller host allowlist (preserving
/// dataset-specific SSRF boundaries) before delegating to `DirectTransferFacade`.
fn check_host_allowlist(
    raw_url: &str,
    host_allowlist_fn: Option<fn(&str) -> bool>,
    allow_loopback: bool,
    context_tag: &str,
) -> Result<(), DirectTransferError> {
    let parsed = reqwest::Url::parse(raw_url.trim()).map_err(|e| DirectTransferError {
        code: "INVALID_URL".to_owned(),
        reason_zh: format!("{context_tag}: 无效下载地址 ({e})"),
        retryable: false,
        cancelled: false,
        paused: false,
        http_status: None,
        bytes_written: 0,
    })?;
    let host = parsed.host_str().unwrap_or("");
    let is_loopback = matches!(host, "127.0.0.1" | "localhost" | "[::1]" | "::1");
    if is_loopback {
        if allow_loopback {
            return Ok(());
        }
        return Err(DirectTransferError {
            code: "SSRF_REJECTED_ASSET_HOST".to_owned(),
            reason_zh: format!("{context_tag}: 拒绝访问本地回环地址"),
            retryable: false,
            cancelled: false,
            paused: false,
            http_status: None,
            bytes_written: 0,
        });
    }
    if parsed.scheme() != "https" {
        return Err(DirectTransferError {
            code: "SSRF_REJECTED_ASSET_HOST".to_owned(),
            reason_zh: format!("{context_tag}: 仅允许 HTTPS 下载地址"),
            retryable: false,
            cancelled: false,
            paused: false,
            http_status: None,
            bytes_written: 0,
        });
    }
    if let Some(allow_fn) = host_allowlist_fn {
        if !allow_fn(host) {
            return Err(DirectTransferError {
                code: "SSRF_REJECTED_ASSET_HOST".to_owned(),
                reason_zh: format!("{context_tag}: 目标域名不在允许白名单内 ({host})"),
                retryable: false,
                cancelled: false,
                paused: false,
                http_status: None,
                bytes_written: 0,
            });
        }
    }
    Ok(())
}

pub(crate) fn download_direct_validated<F>(
    params: DirectBridgeParams<'_>,
    auth: &TransferAuth,
    validator: F,
) -> Result<DirectTransferResult, DirectTransferError>
where
    F: FnOnce(&mut fs::File, &Path) -> Result<(), String>,
{
    download_direct_validated_inner(params, auth, None, validator)
}

pub(crate) fn download_direct_validated_with_resign<R, F>(
    params: DirectBridgeParams<'_>,
    auth: &TransferAuth,
    resign_url: R,
    validator: F,
) -> Result<DirectTransferResult, DirectTransferError>
where
    R: FnOnce() -> Result<String, String>,
    F: FnOnce(&mut fs::File, &Path) -> Result<(), String>,
{
    download_direct_validated_inner(params, auth, Some(Box::new(resign_url)), validator)
}

#[allow(clippy::type_complexity)]
fn download_direct_validated_inner<'a, F>(
    params: DirectBridgeParams<'_>,
    auth: &TransferAuth,
    resign_url: Option<Box<dyn FnOnce() -> Result<String, String> + 'a>>,
    validator: F,
) -> Result<DirectTransferResult, DirectTransferError>
where
    F: FnOnce(&mut fs::File, &Path) -> Result<(), String>,
{
    check_host_allowlist(
        params.url,
        params.host_allowlist_fn,
        params.allow_loopback,
        params.context_tag,
    )?;

    let ext_snapshot = ExternalTaskSnapshot::from_active_thread();
    let task_id = ext_snapshot
        .as_ref()
        .map_or_else(|| params.context_tag.to_owned(), |s| s.task_id.clone());
    let item_id = ext_snapshot.as_ref().map_or_else(
        || {
            params
                .dest
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("artifact")
                .to_owned()
        },
        |s| s.item_id.clone(),
    );
    let proxy_policy = proxy_policy_for_app_dir(params.app_data_dir, params.url);
    let timeout_secs = params.timeout_secs.clamp(30, 1800);
    let req = DirectTransferRequest::new(task_id, item_id, params.url, params.dest.to_path_buf())
        .with_expected_size(params.expected_size)
        .with_max_bytes(Some(params.max_bytes))
        .with_checksum(params.checksum)
        .with_domain_profile(Some(params.domain_profile))
        .with_proxy_policy(proxy_policy)
        .with_strict_part_context(params.strict_part_context)
        .with_allow_loopback(params.allow_loopback)
        .with_probe_unknown_size_for_segmented(true)
        .with_options(Some(TransferOptions {
            max_attempts: if params.domain_profile == DomainProfile::IsroBhoonidhi {
                1
            } else {
                3
            },
            backoff: Duration::from_secs(1),
            timeout: Duration::from_secs(timeout_secs),
            chunk_size: 1024 * 1024,
            max_accepted_polls: 30,
            accepted_poll_timeout: Duration::from_secs(600),
        }));

    let ext_for_cancel = ext_snapshot.clone();
    let ext_for_pause = ext_snapshot.clone();
    let cancelled = move || {
        if params
            .cancel_flag
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
        {
            return true;
        }
        ext_for_cancel
            .as_ref()
            .is_some_and(|s| s.control_state() == ExternalDownloadTaskControlState::Cancelled)
    };
    let paused = move || {
        ext_for_pause
            .as_ref()
            .is_some_and(|s| s.control_state() == ExternalDownloadTaskControlState::Paused)
    };

    let mut last_progress_push = Instant::now() - Duration::from_secs(1);
    let mut progress_cb = |p: insar_download::DirectTransferProgress| {
        if let Some(ref snap) = ext_snapshot {
            if p.stalled || last_progress_push.elapsed() >= Duration::from_millis(250) {
                snap.report_progress(p.bytes_completed, p.total_bytes, p.bytes_per_second);
                last_progress_push = Instant::now();
            }
        }
    };

    let context_tag = params.context_tag;
    let wrapped_validator = |staging_path: &Path| -> Result<(), String> {
        let mut f = fs::OpenOptions::new()
            .read(true)
            .open(staging_path)
            .map_err(|e| format!("{context_tag}: 打开暂存校验文件失败 ({e})"))?;
        validator(&mut f, staging_path)
    };

    let facade = DirectTransferFacade::global();
    let res = match resign_url {
        Some(resign_fn) => facade.transfer_validated_with_resign(
            &req,
            auth,
            resign_fn,
            &cancelled,
            &paused,
            &mut progress_cb,
            wrapped_validator,
        ),
        None => facade.transfer_validated(
            &req,
            auth,
            &cancelled,
            &paused,
            &mut progress_cb,
            wrapped_validator,
        ),
    };
    if let (Ok(ref done), Some(ref snap)) = (&res, &ext_snapshot) {
        snap.report_progress(done.bytes_written, Some(done.bytes_written), 0.0);
    }
    res
}

pub(crate) fn format_direct_error(context_tag: &str, err: DirectTransferError) -> String {
    if err.cancelled {
        return format!("{context_tag}: EXTERNAL_DOWNLOAD_CANCELLED");
    }
    if err.paused {
        return format!("{context_tag}: EXTERNAL_DOWNLOAD_PAUSED");
    }
    if err.code == "PAYLOAD_TOO_LARGE" {
        return format!("{context_tag}: PAYLOAD_TOO_LARGE ({})", err.reason_zh);
    }
    if err.code == "VALIDATION_FAILED" {
        return err.reason_zh;
    }
    format!("{context_tag}: {} ({})", err.code, err.reason_zh)
}
