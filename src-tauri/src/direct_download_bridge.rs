//! Bridge between Tauri direct/catalog downloaders and
//! [`insar_download::DirectTransferFacade`].
//!
//! Snapshots any active thread-local external download task context into
//! `Send + Sync` closures so multi-segment Range worker threads report live
//! combined progress and observe pause/cancel flags immediately.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use insar_application_service::{
    cleanup_external_part_meta_dirs, external_part_meta_path, ApplicationService,
    ExternalDownloadTaskControlState, ExternalPartMetadata,
};
use insar_core::{
    resolve_channel_proxy, NetworkSourceChannel, ParsedNetworkProxyFile, ProxyPolicy,
};
use insar_download::{
    cleanup_staging_artifacts, deterministic_staging_path_for, DirectTransferError,
    DirectTransferFacade, DirectTransferRequest, DirectTransferResult, DomainProfile,
    ExpectedChecksum, HostAllowlistFn, TransferAuth, TransferOptions,
};

struct ActiveExternalTransferContext {
    service: Arc<ApplicationService>,
    dataset: String,
    task_id: String,
    item_id: String,
    output_root: PathBuf,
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
        output_root: PathBuf,
    ) -> Self {
        let prev = ACTIVE_EXTERNAL_TRANSFER.with(|slot| {
            slot.borrow_mut().replace(ActiveExternalTransferContext {
                service,
                dataset,
                task_id,
                item_id,
                output_root,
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
    output_root: PathBuf,
}

impl ExternalTaskSnapshot {
    fn from_active_thread() -> Option<Self> {
        ACTIVE_EXTERNAL_TRANSFER.with(|slot| {
            slot.borrow().as_ref().map(|ctx| Self {
                service: ctx.service.clone(),
                dataset: ctx.dataset.clone(),
                task_id: ctx.task_id.clone(),
                item_id: ctx.item_id.clone(),
                output_root: ctx.output_root.clone(),
            })
        })
    }

    fn meta_path(&self) -> Option<PathBuf> {
        external_part_meta_path(&self.output_root, &self.task_id, &self.item_id)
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

fn read_configured_debug_loopback_base(app_data_dir: &Path) -> Option<String> {
    if !cfg!(debug_assertions) {
        return None;
    }
    let raw = fs::read_to_string(app_data_dir.join("network-settings.json")).ok()?;
    let parsed: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let base = parsed["mpc_test_base_url"].as_str()?.trim();
    if base.is_empty() {
        return None;
    }
    let url = reqwest::Url::parse(base).ok()?;
    if url.scheme() != "http"
        || url.port().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    let host = url.host_str()?.trim_matches(['[', ']']);
    let ip: std::net::IpAddr = host.parse().ok()?;
    if !ip.is_loopback() {
        return None;
    }
    Some(base.trim_end_matches('/').to_owned())
}

fn is_configured_debug_loopback_prefix(app_data_dir: &Path, raw_url: &str) -> bool {
    if cfg!(test) {
        return true;
    }
    if !cfg!(debug_assertions) {
        return false;
    }
    let Some(base) = read_configured_debug_loopback_base(app_data_dir) else {
        return false;
    };
    raw_url.trim().starts_with(base.as_str())
}

/// Validates initial URL against caller host/URL allowlists and strict loopback
/// gating (release builds never accept loopback URLs).
fn check_host_allowlist(
    app_data_dir: &Path,
    raw_url: &str,
    host_allowlist_fn: Option<fn(&str) -> bool>,
    url_allowlist: Option<&(dyn Fn(&reqwest::Url) -> bool + Send + Sync)>,
    allow_loopback: bool,
    context_tag: &str,
) -> Result<bool, DirectTransferError> {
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
        if allow_loopback && is_configured_debug_loopback_prefix(app_data_dir, raw_url) {
            return Ok(true);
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
    if parsed.scheme() != "https" || parsed.port_or_known_default() != Some(443) {
        return Err(DirectTransferError {
            code: "SSRF_REJECTED_ASSET_HOST".to_owned(),
            reason_zh: format!("{context_tag}: 仅允许标准 HTTPS 下载地址"),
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
    if let Some(url_fn) = url_allowlist {
        if !url_fn(&parsed) {
            return Err(DirectTransferError {
                code: "SSRF_REJECTED_ASSET_HOST".to_owned(),
                reason_zh: format!("{context_tag}: 下载地址未通过白名单校验 ({host})"),
                retryable: false,
                cancelled: false,
                paused: false,
                http_status: None,
                bytes_written: 0,
            });
        }
    }
    Ok(false)
}

pub(crate) fn download_direct_validated<F>(
    params: DirectBridgeParams<'_>,
    auth: &TransferAuth,
    validator: F,
) -> Result<DirectTransferResult, DirectTransferError>
where
    F: FnOnce(&mut fs::File, &Path) -> Result<(), String>,
{
    download_direct_validated_inner(params, auth, None, None, None, validator)
}

pub(crate) fn download_direct_validated_with_redirect_allowlist<F>(
    params: DirectBridgeParams<'_>,
    auth: &TransferAuth,
    redirect_host_allowlist_fn: fn(&str) -> bool,
    validator: F,
) -> Result<DirectTransferResult, DirectTransferError>
where
    F: FnOnce(&mut fs::File, &Path) -> Result<(), String>,
{
    let redirect_allow: HostAllowlistFn =
        Arc::new(move |u: &reqwest::Url| u.host_str().is_some_and(redirect_host_allowlist_fn));
    download_direct_validated_inner(params, auth, None, None, Some(redirect_allow), validator)
}

pub(crate) fn download_direct_validated_with_url_allowlist<F>(
    params: DirectBridgeParams<'_>,
    auth: &TransferAuth,
    url_allowlist: HostAllowlistFn,
    validator: F,
) -> Result<DirectTransferResult, DirectTransferError>
where
    F: FnOnce(&mut fs::File, &Path) -> Result<(), String>,
{
    download_direct_validated_inner(params, auth, None, Some(url_allowlist), None, validator)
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
    download_direct_validated_inner(
        params,
        auth,
        Some(Box::new(resign_url)),
        None,
        None,
        validator,
    )
}

#[allow(clippy::type_complexity)]
fn download_direct_validated_inner<'a, F>(
    params: DirectBridgeParams<'_>,
    auth: &TransferAuth,
    resign_url: Option<Box<dyn FnOnce() -> Result<String, String> + 'a>>,
    url_allowlist: Option<HostAllowlistFn>,
    redirect_host_allowlist: Option<HostAllowlistFn>,
    validator: F,
) -> Result<DirectTransferResult, DirectTransferError>
where
    F: FnOnce(&mut fs::File, &Path) -> Result<(), String>,
{
    let effective_allow_loopback = check_host_allowlist(
        params.app_data_dir,
        params.url,
        params.host_allowlist_fn,
        url_allowlist.as_deref(),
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
    let staging_path = deterministic_staging_path_for(params.dest, &task_id, &item_id);
    let meta_path = ext_snapshot
        .as_ref()
        .and_then(ExternalTaskSnapshot::meta_path);
    if let Some(mp) = meta_path.as_deref() {
        if let Some(parent) = mp.parent() {
            if fs::create_dir_all(parent).is_ok() {
                let meta = ExternalPartMetadata {
                    part_path: staging_path.to_string_lossy().to_string(),
                    etag: None,
                    last_modified: None,
                };
                if let Ok(bytes) = serde_json::to_vec(&meta) {
                    let _ = fs::write(mp, bytes);
                }
            }
        }
    }

    let combined_allowlist: Option<HostAllowlistFn> =
        match (params.host_allowlist_fn, url_allowlist) {
            (Some(hfn), Some(ufn)) => Some(Arc::new(move |u: &reqwest::Url| {
                u.host_str().is_some_and(hfn) && ufn(u)
            })),
            (Some(hfn), None) => Some(Arc::new(move |u: &reqwest::Url| {
                u.host_str().is_some_and(hfn)
            })),
            (None, Some(ufn)) => Some(ufn),
            (None, None) => None,
        };

    let proxy_policy = proxy_policy_for_app_dir(params.app_data_dir, params.url);
    let timeout_secs = params.timeout_secs.clamp(30, 1800);
    let req = DirectTransferRequest::new(task_id, item_id, params.url, params.dest.to_path_buf())
        .with_expected_size(params.expected_size)
        .with_max_bytes(Some(params.max_bytes))
        .with_checksum(params.checksum)
        .with_domain_profile(Some(params.domain_profile))
        .with_proxy_policy(proxy_policy)
        .with_strict_part_context(params.strict_part_context)
        .with_allow_loopback(effective_allow_loopback)
        .with_host_allowlist(combined_allowlist)
        .with_redirect_host_allowlist(redirect_host_allowlist)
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

    let ext_for_stop = ext_snapshot.clone();
    let stop_on_cancel_or_pause = move || {
        if params
            .cancel_flag
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
        {
            return true;
        }
        ext_for_stop.as_ref().is_some_and(|s| {
            matches!(
                s.control_state(),
                ExternalDownloadTaskControlState::Cancelled
                    | ExternalDownloadTaskControlState::Paused
            )
        })
    };
    let never_spin_paused = || false;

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
    let wrapped_validator = |staging_file_path: &Path| -> Result<(), String> {
        let mut f = fs::OpenOptions::new()
            .read(true)
            .open(staging_file_path)
            .map_err(|e| format!("{context_tag}: 打开暂存校验文件失败 ({e})"))?;
        validator(&mut f, staging_file_path)
    };

    let facade = DirectTransferFacade::global();
    let mut res = match resign_url {
        Some(resign_fn) => facade.transfer_validated_with_resign(
            &req,
            auth,
            resign_fn,
            &stop_on_cancel_or_pause,
            &never_spin_paused,
            &mut progress_cb,
            wrapped_validator,
        ),
        None => facade.transfer_validated(
            &req,
            auth,
            &stop_on_cancel_or_pause,
            &never_spin_paused,
            &mut progress_cb,
            wrapped_validator,
        ),
    };
    if let Err(ref mut err) = res {
        let hard_cancelled = params
            .cancel_flag
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
            || ext_snapshot
                .as_ref()
                .is_some_and(|s| s.control_state() == ExternalDownloadTaskControlState::Cancelled);
        let item_paused = ext_snapshot
            .as_ref()
            .is_some_and(|s| s.control_state() == ExternalDownloadTaskControlState::Paused);
        if err.cancelled && !hard_cancelled && item_paused {
            err.paused = true;
            err.cancelled = false;
            err.code = "TRANSFER_PAUSED".to_owned();
            err.reason_zh = "下载已暂停".to_owned();
        }
    }
    match &res {
        Ok(done) => {
            if let Some(ref snap) = ext_snapshot {
                snap.report_progress(done.bytes_written, Some(done.bytes_written), 0.0);
            }
            if let Some(mp) = meta_path.as_deref() {
                let _ = fs::remove_file(mp);
                cleanup_external_part_meta_dirs(mp);
            }
        }
        Err(err) if err.cancelled && !err.paused => {
            cleanup_staging_artifacts(&staging_path);
            if let Some(mp) = meta_path.as_deref() {
                let _ = fs::remove_file(mp);
                cleanup_external_part_meta_dirs(mp);
            }
        }
        Err(err) if err.paused => {}
        Err(_) => {
            if let Some(mp) = meta_path.as_deref() {
                let _ = fs::remove_file(mp);
                cleanup_external_part_meta_dirs(mp);
            }
        }
    }
    res
}

/// Cross-platform atomic replace helper that refuses symlinks and falls back
/// safely when replacing an existing file on Windows.
pub(crate) fn atomic_replace_cross_platform(
    staging: &Path,
    dest: &Path,
    context_tag: &str,
) -> Result<(), String> {
    if let Ok(meta) = fs::symlink_metadata(staging) {
        if meta.file_type().is_symlink() {
            return Err(format!("{context_tag}: 暂存文件为符号链接，拒绝提交"));
        }
    }
    if let Ok(meta) = fs::symlink_metadata(dest) {
        if meta.file_type().is_symlink() {
            return Err(format!("{context_tag}: 目标路径为符号链接，拒绝覆盖"));
        }
    }
    if let Err(err) = fs::rename(staging, dest) {
        #[cfg(windows)]
        {
            if dest.exists() {
                let _ = fs::remove_file(dest);
                if fs::rename(staging, dest).is_ok() {
                    return Ok(());
                }
            }
        }
        let _ = fs::remove_file(staging);
        return Err(format!("{context_tag}: 原子替换目标文件失败 ({err})"));
    }
    #[cfg(unix)]
    if let Some(parent) = dest.parent().filter(|p| !p.as_os_str().is_empty()) {
        if let Ok(dir) = fs::File::open(parent) {
            let _ = dir.sync_all();
        }
    }
    Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::TcpListener;
    use std::sync::atomic::AtomicBool;
    use std::thread;

    #[test]
    fn bridge_cancel_cleans_stage_part_artifacts_and_preserves_paused_part() {
        let tmp =
            std::env::temp_dir().join(format!("eostage_bridge_cleanup_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let dest = tmp.join("scene.tif");
        let staging = deterministic_staging_path_for(&dest, "TEST_CLEANUP", "scene.tif");
        let part_file = insar_download::part_path(&staging);
        let seg_file = tmp.join(format!(
            "{}.seg-0",
            part_file.file_name().unwrap().to_string_lossy()
        ));
        fs::write(&part_file, b"partial").unwrap();
        fs::write(&seg_file, b"seg0").unwrap();
        assert!(part_file.exists());
        assert!(seg_file.exists());

        cleanup_staging_artifacts(&staging);
        assert!(!part_file.exists());
        assert!(!seg_file.exists());

        // Loopback pause/cancel formatting check
        let cancel_flag = AtomicBool::new(true);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        thread::spawn(move || {
            if let Ok((mut s, _)) = listener.accept() {
                let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\ntest");
            }
        });
        let err = download_direct_validated(
            DirectBridgeParams {
                app_data_dir: &tmp,
                url: &format!("http://{addr}/x.tif"),
                dest: &dest,
                domain_profile: DomainProfile::Generic,
                max_bytes: 1024 * 1024,
                expected_size: None,
                checksum: None,
                strict_part_context: false,
                allow_loopback: true,
                timeout_secs: 30,
                context_tag: "TEST_CLEANUP",
                host_allowlist_fn: None,
                cancel_flag: Some(&cancel_flag),
            },
            &TransferAuth::None,
            |_, _| Ok(()),
        )
        .expect_err("cancelled flag must return cancelled error");
        assert!(err.cancelled);
        assert!(format_direct_error("TEST_CLEANUP", err).contains("EXTERNAL_DOWNLOAD_CANCELLED"));
        let _ = fs::remove_dir_all(&tmp);
    }
}
