//! Bridge between Tauri direct/catalog downloaders and
//! [`insar_download::DirectTransferFacade`].
//!
//! Snapshots any active thread-local external download task context into
//! `Send + Sync` closures so multi-segment Range worker threads report live
//! combined progress and observe pause/cancel flags immediately.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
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

    fn enter_verifying(&self, bytes_completed: u64) {
        if bytes_completed > 0 {
            // Reporting `bytes_completed == total_bytes > 0` with `0.0 B/s`
            // immediately transitions Download Center's active item & task
            // state into `"校验中"` before local SHA-256 / archive validation runs.
            self.report_progress(bytes_completed, Some(bytes_completed), 0.0);
        }
    }
}

/// Lifecycle phase emitted by [`download_direct_validated_inner`] for telemetry
/// and verify-slot handoff observability.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DirectBridgeTransferPhase {
    Downloading,
    Verifying,
    Completed,
}

impl DirectBridgeTransferPhase {
    #[allow(dead_code)]
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Downloading => "downloading",
            Self::Verifying => "verifying",
            Self::Completed => "completed",
        }
    }
}

const DEFAULT_DIRECT_BRIDGE_MAX_NETWORK_SLOTS: usize = 4;

fn max_verifying_slots_for_concurrency(max_network: usize) -> usize {
    // Matches `VerifySlotState::max_verifying_for_concurrency` in insar-download:
    // keep at least 2 concurrent verify slots so disk hashing never starves
    // queued network transfers while bounding peak disk I/O.
    max_network.max(2)
}

#[derive(Debug, Default)]
struct DirectBridgeSlotInner {
    active_network: usize,
    active_verifying: usize,
}

/// Two-phase concurrency gate separating active HTTP network transfers from
/// local disk verification (SHA-256 / NetCDF / ZIP / GeoTIFF validation).
///
/// Resource acquisition is strictly acyclic: a caller MUST drop its
/// [`NetworkSlotGuard`] before acquiring a [`VerifySlotGuard`], so no thread
/// ever holds both permits simultaneously and queued network scenes can begin
/// immediately when an active scene enters `"verifying"`.
pub(crate) struct DirectBridgeSlotGate {
    max_network: usize,
    max_verifying: usize,
    state: Mutex<DirectBridgeSlotInner>,
    cvar: Condvar,
}

impl DirectBridgeSlotGate {
    pub(crate) fn global() -> &'static Arc<Self> {
        static GLOBAL: OnceLock<Arc<DirectBridgeSlotGate>> = OnceLock::new();
        GLOBAL.get_or_init(|| {
            Self::new(
                DEFAULT_DIRECT_BRIDGE_MAX_NETWORK_SLOTS,
                max_verifying_slots_for_concurrency(DEFAULT_DIRECT_BRIDGE_MAX_NETWORK_SLOTS),
            )
        })
    }

    pub(crate) fn new(max_network: usize, max_verifying: usize) -> Arc<Self> {
        Arc::new(Self {
            max_network: max_network.max(1),
            max_verifying: max_verifying.max(1),
            state: Mutex::new(DirectBridgeSlotInner::default()),
            cvar: Condvar::new(),
        })
    }

    #[cfg(test)]
    pub(crate) fn snapshot(&self) -> (usize, usize) {
        let guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (guard.active_network, guard.active_verifying)
    }

    fn acquire_network_slot(
        self: &Arc<Self>,
        cancelled: &dyn Fn() -> bool,
        paused: &dyn Fn() -> bool,
    ) -> Result<NetworkSlotGuard, DirectTransferError> {
        loop {
            // Evaluate control state strictly OUTSIDE `self.state` so the global
            // slot gate mutex remains a nanosecond leaf lock and never nests
            // with ApplicationService / SQLite locks.
            if cancelled() {
                return Err(DirectTransferError {
                    code: "CANCELLED".to_owned(),
                    reason_zh: "下载已取消".to_owned(),
                    retryable: false,
                    cancelled: true,
                    paused: false,
                    http_status: None,
                    bytes_written: 0,
                });
            }
            if paused() {
                return Err(DirectTransferError {
                    code: "PAUSED".to_owned(),
                    reason_zh: "下载已暂停".to_owned(),
                    retryable: false,
                    cancelled: false,
                    paused: true,
                    http_status: None,
                    bytes_written: 0,
                });
            }
            let guard = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.active_network < self.max_network {
                let mut guard = guard;
                guard.active_network += 1;
                return Ok(NetworkSlotGuard {
                    gate: Arc::clone(self),
                });
            }
            let (next_guard, _) = self
                .cvar
                .wait_timeout(guard, Duration::from_millis(50))
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            drop(next_guard);
        }
    }

    /// Acquires a bounded local verification slot. Intentionally does NOT abort
    /// on `paused()` because `DirectTransferFacade` deletes the 100%-downloaded
    /// staging file if the validator returns `Err(_)`.
    fn acquire_verify_slot(
        self: &Arc<Self>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<VerifySlotGuard, ()> {
        loop {
            // Check cancellation outside `self.state` so the gate mutex stays a leaf lock.
            if cancelled() {
                return Err(());
            }
            let guard = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.active_verifying < self.max_verifying {
                let mut guard = guard;
                guard.active_verifying += 1;
                return Ok(VerifySlotGuard {
                    gate: Arc::clone(self),
                });
            }
            let (next_guard, _) = self
                .cvar
                .wait_timeout(guard, Duration::from_millis(50))
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            drop(next_guard);
        }
    }
}

struct NetworkSlotGuard {
    gate: Arc<DirectBridgeSlotGate>,
}

impl Drop for NetworkSlotGuard {
    fn drop(&mut self) {
        let mut guard = self
            .gate
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.active_network = guard.active_network.saturating_sub(1);
        self.gate.cvar.notify_all();
    }
}

struct VerifySlotGuard {
    gate: Arc<DirectBridgeSlotGate>,
}

impl Drop for VerifySlotGuard {
    fn drop(&mut self) {
        let mut guard = self
            .gate
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.active_verifying = guard.active_verifying.saturating_sub(1);
        self.gate.cvar.notify_all();
    }
}

struct BridgeSlotHolders {
    network_guard: Option<NetworkSlotGuard>,
    verify_guard: Option<VerifySlotGuard>,
    verifying_emitted: bool,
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
    download_direct_validated_with_slot_gate(
        params,
        auth,
        resign_url,
        url_allowlist,
        redirect_host_allowlist,
        DirectBridgeSlotGate::global(),
        &|_| {},
        validator,
    )
}

#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn download_direct_validated_with_slot_gate<'a, F>(
    params: DirectBridgeParams<'_>,
    auth: &TransferAuth,
    resign_url: Option<Box<dyn FnOnce() -> Result<String, String> + 'a>>,
    url_allowlist: Option<HostAllowlistFn>,
    redirect_host_allowlist: Option<HostAllowlistFn>,
    slot_gate: &Arc<DirectBridgeSlotGate>,
    on_phase: &(dyn Fn(DirectBridgeTransferPhase) + Sync),
    validator: F,
) -> Result<DirectTransferResult, DirectTransferError>
where
    F: FnOnce(&mut fs::File, &Path) -> Result<(), String>,
{
    download_direct_validated_with_slot_gate_and_facade(
        params,
        auth,
        resign_url,
        url_allowlist,
        redirect_host_allowlist,
        slot_gate,
        DirectTransferFacade::global(),
        on_phase,
        validator,
    )
}

#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn download_direct_validated_with_slot_gate_and_facade<'a, F>(
    params: DirectBridgeParams<'_>,
    auth: &TransferAuth,
    resign_url: Option<Box<dyn FnOnce() -> Result<String, String> + 'a>>,
    url_allowlist: Option<HostAllowlistFn>,
    redirect_host_allowlist: Option<HostAllowlistFn>,
    slot_gate: &Arc<DirectBridgeSlotGate>,
    facade: &DirectTransferFacade,
    on_phase: &(dyn Fn(DirectBridgeTransferPhase) + Sync),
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

    // Acquire an active network transfer slot before touching disk/network.
    // The guard is shared via `slot_holders` so `TransferUpdate::EnterVerifying`
    // releases the network slot BEFORE non-sparse segment merge, SHA-256 hashing,
    // and Auto-SSD cross-volume copy, while retry paths cleanly drop any verify
    // guard before reacquiring the network slot (strictly acyclic).
    let network_guard = slot_gate.acquire_network_slot(&cancelled, &paused)?;
    on_phase(DirectBridgeTransferPhase::Downloading);
    let slot_holders = Arc::new(Mutex::new(BridgeSlotHolders {
        network_guard: Some(network_guard),
        verify_guard: None,
        verifying_emitted: false,
    }));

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

    let context_tag = params.context_tag;
    let expected_size = params.expected_size;
    let last_observed_bytes = Arc::new(AtomicU64::new(0));
    let verify_cancelled = Arc::new(AtomicBool::new(false));
    let retry_paused = Arc::new(AtomicBool::new(false));
    let in_verifying = Arc::new(AtomicBool::new(false));
    // Fold mid-stream pause (`!in_verifying && paused()`) and `retry_paused`
    // into `effective_cancelled`, and pass `&never_spin_paused` to
    // `HttpTransfer`. That way:
    // 1. Mid-stream Pause immediately unwinds `HttpTransfer` (preserving `.part`
    //    on disk) and releases `DirectBridgeSlotGate` network slots + file
    //    handles instead of wedging in `HttpTransfer`'s `while paused()` loop.
    // 2. Once `EnterVerifying` / `wrapped_validator` starts (`in_verifying ==
    //    true`), Pause no longer interrupts local verification/promotion, while
    //    explicit Cancel still aborts immediately.
    let effective_cancelled = {
        let verify_cancelled = Arc::clone(&verify_cancelled);
        let retry_paused = Arc::clone(&retry_paused);
        let in_verifying = Arc::clone(&in_verifying);
        let cancelled_ref = &cancelled;
        let paused_ref = &paused;
        move || {
            cancelled_ref()
                || verify_cancelled.load(Ordering::Acquire)
                || retry_paused.load(Ordering::Acquire)
                || (!in_verifying.load(Ordering::Acquire) && paused_ref())
        }
    };

    let last_observed_for_progress = Arc::clone(&last_observed_bytes);
    let slot_holders_for_progress = Arc::clone(&slot_holders);
    let slot_gate_for_progress = Arc::clone(slot_gate);
    let verify_cancelled_for_progress = Arc::clone(&verify_cancelled);
    let retry_paused_for_progress = Arc::clone(&retry_paused);
    let in_verifying_for_progress = Arc::clone(&in_verifying);
    let mut last_progress_push = Instant::now() - Duration::from_secs(1);
    let mut progress_cb = |p: insar_download::DirectTransferProgress| {
        if p.entering_verifying {
            in_verifying_for_progress.store(true, Ordering::Release);
            last_observed_for_progress.store(p.bytes_completed, Ordering::Relaxed);
            let (net_guard, already_verifying_guard, should_emit_verifying) = {
                let mut holders = slot_holders_for_progress
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let net = holders.network_guard.take();
                let has_verify = holders.verify_guard.is_some();
                let emit = !holders.verifying_emitted;
                holders.verifying_emitted = true;
                (net, has_verify, emit)
            };
            drop(net_guard);

            if should_emit_verifying {
                on_phase(DirectBridgeTransferPhase::Verifying);
                if let Some(ref snap) = ext_snapshot {
                    let staged_bytes = p
                        .total_bytes
                        .filter(|&n| n > 0)
                        .or((p.bytes_completed > 0).then_some(p.bytes_completed))
                        .or_else(|| {
                            let seen = last_observed_for_progress.load(Ordering::Relaxed);
                            (seen > 0).then_some(seen)
                        })
                        .or_else(|| expected_size.filter(|&n| n > 0));
                    if let Some(bytes) = staged_bytes {
                        snap.enter_verifying(bytes);
                    }
                }
                last_progress_push = Instant::now();
            }

            if !already_verifying_guard {
                match slot_gate_for_progress.acquire_verify_slot(&cancelled) {
                    Ok(guard) => {
                        let mut holders = slot_holders_for_progress
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        holders.verify_guard = Some(guard);
                    }
                    Err(()) => {
                        verify_cancelled_for_progress.store(true, Ordering::Release);
                    }
                }
            }
            return;
        }

        if p.preparing_retry {
            in_verifying_for_progress.store(false, Ordering::Release);
            // Retry handoff emitted strictly BEFORE `HttpTransfer` acquires any
            // HTTP domain permit or builds a request. Drop the verify permit
            // first and reacquire the bridge network slot here so global lock
            // ordering stays strictly `bridge network slot -> HTTP domain permit`.
            let (old_verify_guard, was_verifying, needs_network) = {
                let mut holders = slot_holders_for_progress
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let was_verifying = holders.verifying_emitted || holders.verify_guard.is_some();
                let old_verify = if was_verifying {
                    holders.verifying_emitted = false;
                    holders.verify_guard.take()
                } else {
                    None
                };
                let needs_network = holders.network_guard.is_none();
                (old_verify, was_verifying, needs_network)
            };
            drop(old_verify_guard);
            if needs_network {
                match slot_gate_for_progress.acquire_network_slot(&cancelled, &paused) {
                    Ok(guard) => {
                        let mut holders = slot_holders_for_progress
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        holders.network_guard = Some(guard);
                        drop(holders);
                        if was_verifying {
                            on_phase(DirectBridgeTransferPhase::Downloading);
                        }
                    }
                    Err(err) => {
                        if err.paused && !err.cancelled {
                            retry_paused_for_progress.store(true, Ordering::Release);
                        } else {
                            verify_cancelled_for_progress.store(true, Ordering::Release);
                        }
                    }
                }
            }
            return;
        }

        // `BodyStarted` / `Progress` / `ThroughputStalled` may execute while an
        // HTTP domain permit is held, so never block on `acquire_network_slot`
        // here (the bridge slot is already held from initial admission or from
        // `PreparingRetry`).
        last_observed_for_progress.store(p.bytes_completed, Ordering::Relaxed);
        if let Some(ref snap) = ext_snapshot {
            if p.stalled || last_progress_push.elapsed() >= Duration::from_millis(250) {
                snap.report_progress(p.bytes_completed, p.total_bytes, p.bytes_per_second);
                last_progress_push = Instant::now();
            }
        }
    };

    let ext_for_verify = ext_snapshot.clone();
    let slot_gate_for_verify = Arc::clone(slot_gate);
    let slot_holders_for_verify = Arc::clone(&slot_holders);
    let verify_cancelled_flag = Arc::clone(&verify_cancelled);
    let in_verifying_for_verify = Arc::clone(&in_verifying);
    let cancelled_ref: &dyn Fn() -> bool = &cancelled;
    let wrapped_validator = move |staging_file_path: &Path| -> Result<(), String> {
        in_verifying_for_verify.store(true, Ordering::Release);
        // 1. Hand off the network concurrency slot if not already released on
        //    `TransferUpdate::EnterVerifying` (for example `DownloadOutcome::Skipped`).
        let (net_guard, already_verifying_guard, should_emit_verifying) = {
            let mut holders = slot_holders_for_verify
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let net = holders.network_guard.take();
            let has_verify = holders.verify_guard.is_some();
            let emit = !holders.verifying_emitted;
            holders.verifying_emitted = true;
            (net, has_verify, emit)
        };
        drop(net_guard);

        // 2. Emit `"verifying"` / EnterVerifying telemetry if not already emitted.
        if should_emit_verifying {
            on_phase(DirectBridgeTransferPhase::Verifying);
            if let Some(ref snap) = ext_for_verify {
                let staged_bytes = fs::metadata(staging_file_path)
                    .ok()
                    .map(|m| m.len())
                    .filter(|&n| n > 0)
                    .or_else(|| {
                        let seen = last_observed_bytes.load(Ordering::Relaxed);
                        (seen > 0).then_some(seen)
                    })
                    .or_else(|| expected_size.filter(|&n| n > 0));
                if let Some(bytes) = staged_bytes {
                    snap.enter_verifying(bytes);
                }
            }
        }

        if verify_cancelled_flag.load(Ordering::Acquire) || cancelled_ref() {
            verify_cancelled_flag.store(true, Ordering::Release);
            return Err(format!("{context_tag}: EXTERNAL_DOWNLOAD_CANCELLED"));
        }

        // 3. Acquire a bounded local verification permit only if `EnterVerifying`
        //    did not already acquire one (avoids self-deadlock when max_verifying == 1).
        if !already_verifying_guard {
            match slot_gate_for_verify.acquire_verify_slot(cancelled_ref) {
                Ok(guard) => {
                    let mut holders = slot_holders_for_verify
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    holders.verify_guard = Some(guard);
                }
                Err(()) => {
                    verify_cancelled_flag.store(true, Ordering::Release);
                    return Err(format!("{context_tag}: EXTERNAL_DOWNLOAD_CANCELLED"));
                }
            }
        }

        let mut f = fs::OpenOptions::new()
            .read(true)
            .open(staging_file_path)
            .map_err(|e| format!("{context_tag}: 打开暂存校验文件失败 ({e})"))?;
        validator(&mut f, staging_file_path)
    };

    let never_spin_paused = || false;
    let res = match resign_url {
        Some(resign_fn) => facade.transfer_validated_with_resign(
            &req,
            auth,
            resign_fn,
            &effective_cancelled,
            &never_spin_paused,
            &mut progress_cb,
            wrapped_validator,
        ),
        None => facade.transfer_validated(
            &req,
            auth,
            &effective_cancelled,
            &never_spin_paused,
            &mut progress_cb,
            wrapped_validator,
        ),
    };
    {
        let (net_guard, verify_guard) = {
            let mut holders = slot_holders
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            (holders.network_guard.take(), holders.verify_guard.take())
        };
        drop(net_guard);
        drop(verify_guard);
    }
    let unwound_for_pause = (retry_paused.load(Ordering::Acquire)
        || (!in_verifying.load(Ordering::Acquire) && paused()))
        && !verify_cancelled.load(Ordering::Acquire)
        && !cancelled();
    let res = match res {
        Err(err) if unwound_for_pause => Err(DirectTransferError {
            code: "PAUSED".to_owned(),
            reason_zh: "下载已暂停".to_owned(),
            retryable: true,
            cancelled: false,
            paused: true,
            http_status: None,
            bytes_written: err.bytes_written,
        }),
        Err(err) if verify_cancelled.load(Ordering::Acquire) && !err.cancelled => {
            Err(DirectTransferError {
                code: "CANCELLED".to_owned(),
                reason_zh: "下载已取消".to_owned(),
                retryable: false,
                cancelled: true,
                paused: false,
                http_status: None,
                bytes_written: err.bytes_written,
            })
        }
        other => other,
    };
    match &res {
        Ok(done) => {
            on_phase(DirectBridgeTransferPhase::Completed);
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
        Err(err) if err.paused || err.retryable => {}
        Err(_) => {
            let part_still_present =
                staging_path.exists() || insar_download::part_path(&staging_path).exists();
            if !part_still_present {
                if let Some(mp) = meta_path.as_deref() {
                    let _ = fs::remove_file(mp);
                    cleanup_external_part_meta_dirs(mp);
                }
            }
        }
    }
    res
}

/// Safe backup-rename + rollback fallback used when direct `fs::rename` over an
/// existing destination fails on Windows (e.g. destination exists, EXDEV, or
/// transient AV lock on `staging`). Preserves `dest` if moving `staging` fails.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn replace_with_backup_and_rollback(
    staging: &Path,
    dest: &Path,
    context_tag: &str,
) -> Result<(), String> {
    let dest_name = dest
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("target");
    let backup = dest.with_file_name(format!(
        ".{dest_name}.{}.eostage-replace-bak",
        std::process::id()
    ));
    if let Ok(meta) = fs::symlink_metadata(&backup) {
        if meta.file_type().is_symlink() {
            return Err(format!("{context_tag}: 备份路径为符号链接，拒绝覆盖"));
        }
        let _ = fs::remove_file(&backup);
    }
    fs::rename(dest, &backup)
        .map_err(|e| format!("{context_tag}: 备份目标文件失败，原文件未修改 ({e})"))?;
    match fs::rename(staging, dest) {
        Ok(()) => {
            let _ = fs::remove_file(&backup);
            Ok(())
        }
        Err(rename_err) => {
            let _ = fs::rename(&backup, dest);
            Err(format!(
                "{context_tag}: 原子替换目标文件失败，已回滚原文件 ({rename_err})"
            ))
        }
    }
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
                return replace_with_backup_and_rollback(staging, dest, context_tag);
            }
        }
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

    fn spawn_single_response_http_server(payload: Vec<u8>) -> std::net::SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback server");
        let addr = listener.local_addr().expect("local addr");
        thread::spawn(move || {
            for stream_res in listener.incoming().take(4) {
                let Ok(mut stream) = stream_res else {
                    break;
                };
                let mut req_buf = [0u8; 1024];
                let n = std::io::Read::read(&mut stream, &mut req_buf).unwrap_or(0);
                let req_str = String::from_utf8_lossy(&req_buf[..n]);
                if req_str.starts_with("HEAD ") {
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nAccept-Ranges: none\r\nConnection: close\r\n\r\n",
                        payload.len()
                    );
                    let _ = stream.write_all(header.as_bytes());
                    continue;
                }
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nAccept-Ranges: none\r\nConnection: close\r\n\r\n",
                    payload.len()
                );
                let _ = stream.write_all(header.as_bytes());
                let _ = stream.write_all(&payload);
                let _ = stream.flush();
                break;
            }
        });
        addr
    }

    #[test]
    fn verify_slot_decoupling_releases_network_slot_and_emits_verifying_telemetry_before_validator()
    {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let tmp = std::env::temp_dir().join(format!(
            "eostage_bridge_verify_slot_{}_{nonce}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).expect("create temp dir");
        let db_path = tmp.join("tasks.sqlite3");
        let service = Arc::new(insar_application_service::ApplicationService::new(
            insar_application_service::ApplicationServiceConfig::business_store(&db_path),
        ));

        let payload1 = vec![0x5Au8; 4096];
        let payload2 = vec![0xA5u8; 2048];
        let addr1 = spawn_single_response_http_server(payload1.clone());
        let addr2 = spawn_single_response_http_server(payload2.clone());

        let reqs = vec![
            insar_application_service::PendingExternalDownloadTaskRequest {
                dataset: "swot_l2_hr_pixc".to_owned(),
                provider_label: "NASA PO.DAAC".to_owned(),
                item_id: "SWOT_SCENE_1".to_owned(),
                display_name: "SWOT_SCENE_1.nc".to_owned(),
                acquisition_datetime: None,
                bbox: None,
                output_root: tmp.clone(),
                estimated_bytes: payload1.len() as u64,
                frequencies: Vec::new(),
                datasets: Vec::new(),
                band: None,
                product_level: None,
                cache_key: None,
                mosaic_adjacent_frames: false,
            },
            insar_application_service::PendingExternalDownloadTaskRequest {
                dataset: "swot_l2_hr_pixc".to_owned(),
                provider_label: "NASA PO.DAAC".to_owned(),
                item_id: "SWOT_SCENE_2".to_owned(),
                display_name: "SWOT_SCENE_2.nc".to_owned(),
                acquisition_datetime: None,
                bbox: None,
                output_root: tmp.clone(),
                estimated_bytes: payload2.len() as u64,
                frequencies: Vec::new(),
                datasets: Vec::new(),
                band: None,
                product_level: None,
                cache_key: None,
                mosaic_adjacent_frames: false,
            },
        ];
        let recorded = service
            .record_pending_external_download_batch(&reqs)
            .expect("record 2-scene batch");
        let task_id = recorded.task_id;

        // Strictly 1 network slot and 2 verify slots: scene 2 can ONLY start
        // downloading over HTTP if scene 1 releases its network slot BEFORE
        // entering its blocking validator!
        let gate = DirectBridgeSlotGate::new(1, 2);
        let (tx_verify_entered, rx_verify_entered) = std::sync::mpsc::channel::<()>();
        let (tx_scene2_entered_verify, rx_scene2_entered_verify) = std::sync::mpsc::channel::<()>();

        let phases_1 = Arc::new(Mutex::new(Vec::<DirectBridgeTransferPhase>::new()));
        let phases_2 = Arc::new(Mutex::new(Vec::<DirectBridgeTransferPhase>::new()));

        let tmp1 = tmp.clone();
        let svc1 = Arc::clone(&service);
        let task_id_1 = task_id.clone();
        let gate1 = Arc::clone(&gate);
        let phases_1_cb = Arc::clone(&phases_1);
        let expected_len_1 = payload1.len() as u64;
        let t1 = thread::spawn(move || {
            let _guard = ActiveExternalTransferGuard::enter(
                Arc::clone(&svc1),
                "swot_l2_hr_pixc".to_owned(),
                task_id_1.clone(),
                "SWOT_SCENE_1".to_owned(),
                tmp1.clone(),
            );
            let dest = tmp1.join("scene1.nc");
            let on_phase = move |phase: DirectBridgeTransferPhase| {
                phases_1_cb.lock().unwrap().push(phase);
            };
            download_direct_validated_with_slot_gate(
                DirectBridgeParams {
                    app_data_dir: &tmp1,
                    url: &format!("http://{addr1}/scene1.nc"),
                    dest: &dest,
                    domain_profile: DomainProfile::AsfEarthdata,
                    max_bytes: 1024 * 1024,
                    expected_size: Some(expected_len_1),
                    checksum: None,
                    strict_part_context: false,
                    allow_loopback: true,
                    timeout_secs: 30,
                    context_tag: "SWOT_TEST_1",
                    host_allowlist_fn: None,
                    cancel_flag: None,
                },
                &TransferAuth::None,
                None,
                None,
                None,
                &gate1,
                &on_phase,
                |_, _| {
                    // While inside validator, scene 1 must already have emitted
                    // `"verifying"` telemetry (`active_bytes == total && 0 B/s`)
                    // and hold a verify slot (not the network slot).
                    let (_, active_verify) = gate1.snapshot();
                    assert!(active_verify >= 1, "expected verify slot held during validator");
                    let overview = svc1.task_overview().expect("task overview during verify");
                    let row = overview
                        .queue
                        .iter()
                        .find(|t| t.task_id == task_id_1)
                        .expect("task visible in overview");
                    assert_eq!(row.active_bytes, expected_len_1);
                    assert_eq!(row.bytes_per_second, 0.0);

                    tx_verify_entered.send(()).unwrap();
                    // Wait for scene 2 to acquire the freed network slot and finish
                    // its network transfer while scene 1 is STILL validating!
                    rx_scene2_entered_verify
                        .recv_timeout(Duration::from_secs(10))
                        .expect("scene 2 must download concurrently while scene 1 verifies (no deadlock)");
                    Ok(())
                },
            )
            .expect("scene 1 transfer must succeed")
        });

        // Wait until scene 1 is actively blocked inside its validator.
        rx_verify_entered
            .recv_timeout(Duration::from_secs(10))
            .expect("scene 1 must enter validator");

        let tmp2 = tmp.clone();
        let svc2 = Arc::clone(&service);
        let task_id_2 = task_id.clone();
        let gate2 = Arc::clone(&gate);
        let phases_2_cb = Arc::clone(&phases_2);
        let expected_len_2 = payload2.len() as u64;
        let t2 = thread::spawn(move || {
            let _guard = ActiveExternalTransferGuard::enter(
                Arc::clone(&svc2),
                "swot_l2_hr_pixc".to_owned(),
                task_id_2,
                "SWOT_SCENE_2".to_owned(),
                tmp2.clone(),
            );
            let dest = tmp2.join("scene2.nc");
            let on_phase = move |phase: DirectBridgeTransferPhase| {
                phases_2_cb.lock().unwrap().push(phase);
            };
            download_direct_validated_with_slot_gate(
                DirectBridgeParams {
                    app_data_dir: &tmp2,
                    url: &format!("http://{addr2}/scene2.nc"),
                    dest: &dest,
                    domain_profile: DomainProfile::AsfEarthdata,
                    max_bytes: 1024 * 1024,
                    expected_size: Some(expected_len_2),
                    checksum: None,
                    strict_part_context: false,
                    allow_loopback: true,
                    timeout_secs: 30,
                    context_tag: "SWOT_TEST_2",
                    host_allowlist_fn: None,
                    cancel_flag: None,
                },
                &TransferAuth::None,
                None,
                None,
                None,
                &gate2,
                &on_phase,
                |_, _| {
                    // Scene 2 finished downloading over the freed network slot
                    // and entered verification while scene 1 was still verifying!
                    let _ = tx_scene2_entered_verify.send(());
                    Ok(())
                },
            )
            .expect("scene 2 transfer must succeed")
        });

        let res1 = t1.join().expect("thread 1 join");
        let res2 = t2.join().expect("thread 2 join");
        assert_eq!(res1.bytes_written, payload1.len() as u64);
        assert_eq!(res2.bytes_written, payload2.len() as u64);
        assert_eq!(
            *phases_1.lock().unwrap(),
            vec![
                DirectBridgeTransferPhase::Downloading,
                DirectBridgeTransferPhase::Verifying,
                DirectBridgeTransferPhase::Completed,
            ]
        );
        assert_eq!(
            *phases_2.lock().unwrap(),
            vec![
                DirectBridgeTransferPhase::Downloading,
                DirectBridgeTransferPhase::Verifying,
                DirectBridgeTransferPhase::Completed,
            ]
        );
        assert_eq!(DirectBridgeTransferPhase::Verifying.as_str(), "verifying");
        assert_eq!(
            gate.snapshot(),
            (0, 0),
            "all network and verify slots must be released"
        );

        let _ = service.shutdown();
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn slot_gate_releases_slots_on_validator_failure_and_cancel_while_queued() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let tmp = std::env::temp_dir().join(format!(
            "eostage_bridge_slot_release_{}_{nonce}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).expect("create temp dir");

        let gate = DirectBridgeSlotGate::new(1, 1);

        // 1. Validator failure releases both network and verify slots cleanly.
        let addr = spawn_single_response_http_server(b"corrupt-data".to_vec());
        let dest = tmp.join("bad.tif");
        let err = download_direct_validated_with_slot_gate(
            DirectBridgeParams {
                app_data_dir: &tmp,
                url: &format!("http://{addr}/bad.tif"),
                dest: &dest,
                domain_profile: DomainProfile::Generic,
                max_bytes: 1024 * 1024,
                expected_size: Some(12),
                checksum: None,
                strict_part_context: false,
                allow_loopback: true,
                timeout_secs: 30,
                context_tag: "VAL_FAIL_TEST",
                host_allowlist_fn: None,
                cancel_flag: None,
            },
            &TransferAuth::None,
            None,
            None,
            None,
            &gate,
            &|_| {},
            |_, _| Err("CORRUPT_ARCHIVE".to_owned()),
        )
        .expect_err("validator failure must propagate");
        assert_eq!(err.code, "VALIDATION_FAILED");
        assert_eq!(
            gate.snapshot(),
            (0, 0),
            "validator failure must not leak slots"
        );

        // 2. Cancel while queued for a full verify slot maps back to CANCELLED (not VALIDATION_FAILED)
        //    and leaks zero slots.
        let held_verify = gate
            .acquire_verify_slot(&|| false)
            .expect("hold sole verify slot");
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let cancel_trigger = Arc::clone(&cancel_flag);
        let addr2 = spawn_single_response_http_server(b"good-bytes".to_vec());
        let dest2 = tmp.join("cancel_verify.tif");
        let err2 = download_direct_validated_with_slot_gate(
            DirectBridgeParams {
                app_data_dir: &tmp,
                url: &format!("http://{addr2}/cancel_verify.tif"),
                dest: &dest2,
                domain_profile: DomainProfile::Generic,
                max_bytes: 1024 * 1024,
                expected_size: Some(10),
                checksum: None,
                strict_part_context: false,
                allow_loopback: true,
                timeout_secs: 30,
                context_tag: "CANCEL_VERIFY_TEST",
                host_allowlist_fn: None,
                cancel_flag: Some(&cancel_flag),
            },
            &TransferAuth::None,
            None,
            None,
            None,
            &gate,
            &move |phase| {
                if phase == DirectBridgeTransferPhase::Verifying {
                    cancel_trigger.store(true, Ordering::Release);
                }
            },
            |_, _| Ok(()),
        )
        .expect_err("cancel during verify queue wait must return cancelled error");
        assert!(err2.cancelled, "expected cancelled=true, got {err2:?}");
        assert!(
            format_direct_error("CANCEL_VERIFY_TEST", err2).contains("EXTERNAL_DOWNLOAD_CANCELLED")
        );
        drop(held_verify);
        assert_eq!(
            gate.snapshot(),
            (0, 0),
            "cancelled verify wait must not leak slots"
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    fn spawn_sequence_http_server(responses: Vec<Vec<u8>>) -> std::net::SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback server");
        let addr = listener.local_addr().expect("local addr");
        thread::spawn(move || {
            let mut get_idx = 0usize;
            for stream_res in listener.incoming().take(responses.len() * 3 + 2) {
                let Ok(mut stream) = stream_res else {
                    break;
                };
                let mut req_buf = [0u8; 1024];
                let n = std::io::Read::read(&mut stream, &mut req_buf).unwrap_or(0);
                let req_str = String::from_utf8_lossy(&req_buf[..n]);
                let payload = &responses[get_idx.min(responses.len() - 1)];
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nAccept-Ranges: none\r\nConnection: close\r\n\r\n",
                    payload.len()
                );
                let _ = stream.write_all(header.as_bytes());
                if !req_str.starts_with("HEAD ") {
                    let _ = stream.write_all(payload);
                    get_idx += 1;
                }
                let _ = stream.flush();
                if get_idx >= responses.len() {
                    break;
                }
            }
        });
        addr
    }

    fn sha256_hex(bytes: &[u8]) -> String {
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(bytes);
        let mut out = String::with_capacity(64);
        for b in digest {
            use std::fmt::Write as _;
            let _ = write!(out, "{b:02x}");
        }
        out
    }

    #[test]
    fn enter_verifying_releases_network_slot_before_validator_with_single_verify_slot() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let tmp = std::env::temp_dir().join(format!(
            "eostage_bridge_ev_single_{}_{nonce}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).expect("create temp dir");

        let payload = vec![0x3Cu8; 16 * 1024];
        let addr = spawn_sequence_http_server(vec![payload.clone()]);
        let dest = tmp.join("single_verify.bin");
        let gate = DirectBridgeSlotGate::new(1, 1);
        let observed = Arc::new(Mutex::new(
            Vec::<(DirectBridgeTransferPhase, (usize, usize))>::new(),
        ));
        let observed_cb = Arc::clone(&observed);
        let gate_cb = Arc::clone(&gate);
        let gate_val = Arc::clone(&gate);

        let res = download_direct_validated_with_slot_gate(
            DirectBridgeParams {
                app_data_dir: &tmp,
                url: &format!("http://{addr}/single_verify.bin"),
                dest: &dest,
                domain_profile: DomainProfile::Generic,
                max_bytes: 1024 * 1024,
                expected_size: Some(payload.len() as u64),
                checksum: None,
                strict_part_context: false,
                allow_loopback: true,
                timeout_secs: 30,
                context_tag: "EV_SINGLE_TEST",
                host_allowlist_fn: None,
                cancel_flag: None,
            },
            &TransferAuth::None,
            None,
            None,
            None,
            &gate,
            &move |phase| {
                observed_cb
                    .lock()
                    .unwrap()
                    .push((phase, gate_cb.snapshot()));
            },
            |_, _| {
                // Network slot must already be released and verify slot already held
                // without deadlocking when max_verifying == 1.
                assert_eq!(gate_val.snapshot(), (0, 1));
                Ok(())
            },
        )
        .expect("transfer must succeed without self-deadlock");

        assert_eq!(res.bytes_written, payload.len() as u64);
        let trace = observed.lock().unwrap();
        let phases: Vec<DirectBridgeTransferPhase> = trace.iter().map(|(p, _)| *p).collect();
        assert_eq!(
            phases,
            vec![
                DirectBridgeTransferPhase::Downloading,
                DirectBridgeTransferPhase::Verifying,
                DirectBridgeTransferPhase::Completed,
            ]
        );
        assert_eq!(
            trace[1].1 .0, 0,
            "network slot must be released before Verifying phase is emitted"
        );
        assert_eq!(gate.snapshot(), (0, 0));
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn enter_verifying_retry_after_checksum_mismatch_reacquires_network_slot_cleanly() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let tmp = std::env::temp_dir().join(format!(
            "eostage_bridge_ev_retry_{}_{nonce}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).expect("create temp dir");

        let corrupt_payload = vec![0x11u8; 8192];
        let valid_payload = vec![0x22u8; 8192];
        let valid_sha = sha256_hex(&valid_payload);
        let addr = spawn_sequence_http_server(vec![corrupt_payload, valid_payload.clone()]);
        let dest = tmp.join("retry_verify.bin");
        let gate = DirectBridgeSlotGate::new(1, 1);
        let observed = Arc::new(Mutex::new(
            Vec::<(DirectBridgeTransferPhase, (usize, usize))>::new(),
        ));
        let observed_cb = Arc::clone(&observed);
        let gate_cb = Arc::clone(&gate);

        let res = download_direct_validated_with_slot_gate(
            DirectBridgeParams {
                app_data_dir: &tmp,
                url: &format!("http://{addr}/retry_verify.bin"),
                dest: &dest,
                domain_profile: DomainProfile::Generic,
                max_bytes: 1024 * 1024,
                expected_size: Some(valid_payload.len() as u64),
                checksum: Some(ExpectedChecksum::new("sha256", &valid_sha).expect("valid sha256")),
                strict_part_context: false,
                allow_loopback: true,
                timeout_secs: 30,
                context_tag: "EV_RETRY_TEST",
                host_allowlist_fn: None,
                cancel_flag: None,
            },
            &TransferAuth::None,
            None,
            None,
            None,
            &gate,
            &move |phase| {
                observed_cb
                    .lock()
                    .unwrap()
                    .push((phase, gate_cb.snapshot()));
            },
            |_, _| Ok(()),
        )
        .expect("retry after checksum mismatch must succeed cleanly");

        assert_eq!(res.bytes_written, valid_payload.len() as u64);
        let trace = observed.lock().unwrap();
        let phases: Vec<DirectBridgeTransferPhase> = trace.iter().map(|(p, _)| *p).collect();
        assert_eq!(
            phases,
            vec![
                DirectBridgeTransferPhase::Downloading,
                DirectBridgeTransferPhase::Verifying,
                DirectBridgeTransferPhase::Downloading,
                DirectBridgeTransferPhase::Verifying,
                DirectBridgeTransferPhase::Completed,
            ],
            "expected full retry phase cycle: {trace:?}"
        );
        // On retry Downloading transition, verify slot was released before network slot reacquired.
        assert_eq!(trace[2].1, (1, 0), "retry must hold (1, 0) slots");
        assert_eq!(
            trace[1].1 .0, 0,
            "first Verifying must release network slot"
        );
        assert_eq!(
            trace[3].1 .0, 0,
            "second Verifying must release network slot"
        );
        assert_eq!(
            gate.snapshot(),
            (0, 0),
            "no leaked or double-released slots"
        );
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn enter_verifying_retry_pause_unwinds_cleanly_preserves_part_and_resumes() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let tmp = std::env::temp_dir().join(format!(
            "eostage_bridge_ev_retry_pause_{}_{nonce}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).expect("create temp dir");
        let db_path = tmp.join("tasks.sqlite3");
        let service = Arc::new(insar_application_service::ApplicationService::new(
            insar_application_service::ApplicationServiceConfig::business_store(&db_path),
        ));

        let corrupt_payload = vec![0x11u8; 8192];
        let valid_payload = vec![0x22u8; 8192];
        let valid_sha = sha256_hex(&valid_payload);

        let recorded = service
            .record_pending_external_download_batch(&[
                insar_application_service::PendingExternalDownloadTaskRequest {
                    dataset: "swot_l2_hr_pixc".to_owned(),
                    provider_label: "NASA PO.DAAC".to_owned(),
                    item_id: "RETRY_PAUSE_ITEM".to_owned(),
                    display_name: "retry_pause.bin".to_owned(),
                    acquisition_datetime: None,
                    bbox: None,
                    output_root: tmp.clone(),
                    estimated_bytes: valid_payload.len() as u64,
                    frequencies: Vec::new(),
                    datasets: Vec::new(),
                    band: None,
                    product_level: None,
                    cache_key: None,
                    mosaic_adjacent_frames: false,
                },
            ])
            .expect("record external download task");
        let task_id = recorded.task_id;

        // Server serves corrupt bytes on GET #1 (causing SHA-256 mismatch after
        // EnterVerifying). While Attempt 1 is verifying, a helper holds the sole
        // network slot so Attempt 2 blocks inside `PreparingRetry`'s
        // `acquire_network_slot` BEFORE sending GET #2, then pauses the task.
        let get_count = Arc::new(AtomicU64::new(0));
        let get_count_srv = Arc::clone(&get_count);
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback server");
        let addr = listener.local_addr().expect("local addr");
        let corrupt_for_srv = corrupt_payload.clone();
        let valid_for_srv = valid_payload.clone();
        thread::spawn(move || {
            let mut get_idx = 0usize;
            for stream_res in listener.incoming().take(6) {
                let Ok(mut stream) = stream_res else {
                    break;
                };
                let mut req_buf = [0u8; 1024];
                let n = std::io::Read::read(&mut stream, &mut req_buf).unwrap_or(0);
                let req_str = String::from_utf8_lossy(&req_buf[..n]);
                let payload = if get_idx == 0 {
                    &corrupt_for_srv
                } else {
                    &valid_for_srv
                };
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nAccept-Ranges: none\r\nConnection: close\r\n\r\n",
                    payload.len()
                );
                let _ = stream.write_all(header.as_bytes());
                if !req_str.starts_with("HEAD ") {
                    let _ = stream.write_all(payload);
                    get_idx += 1;
                    get_count_srv.fetch_add(1, Ordering::Relaxed);
                }
                let _ = stream.flush();
                if get_idx >= 2 {
                    break;
                }
            }
        });

        let dest = tmp.join("retry_pause.bin");
        let staging = deterministic_staging_path_for(&dest, &task_id, "RETRY_PAUSE_ITEM");
        let part_file = insar_download::part_path(&staging);
        let gate = DirectBridgeSlotGate::new(1, 1);
        let (tx_verifying, rx_verifying) = std::sync::mpsc::channel::<()>();
        let gate_helper = Arc::clone(&gate);
        let svc_helper = Arc::clone(&service);
        let task_id_helper = task_id.clone();
        let part_file_helper = part_file.clone();
        let helper = thread::spawn(move || {
            rx_verifying
                .recv_timeout(Duration::from_secs(10))
                .expect("attempt 1 must enter verifying");
            // Occupy the sole network slot while attempt 1 finishes verifying and
            // retries into `PreparingRetry`.
            let held_net = gate_helper
                .acquire_network_slot(&|| false, &|| false)
                .expect("acquire sole network slot during verifying");
            // Wait until attempt 1 holds the verify slot during its backoff,
            // then drops it as attempt 2 blocks inside `PreparingRetry`'s
            // `acquire_network_slot`.
            let deadline = Instant::now() + Duration::from_secs(10);
            let mut saw_verify_slot = false;
            while Instant::now() < deadline {
                let snap = gate_helper.snapshot();
                if snap.1 > 0 {
                    saw_verify_slot = true;
                } else if saw_verify_slot && snap == (1, 0) {
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
            assert!(
                saw_verify_slot,
                "expected attempt 1 to hold verify slot before PreparingRetry"
            );
            // Stage an empty `.part` marker to verify the PAUSED unwind path
            // preserves `.part` artifacts instead of deleting them.
            let _ = fs::write(&part_file_helper, b"");
            let rev = svc_helper
                .task_overview()
                .expect("task overview before pause")
                .queue
                .into_iter()
                .find(|t| t.task_id == task_id_helper)
                .expect("task row before pause")
                .revision;
            svc_helper
                .update_download_task(&insar_core::StoreUpdateTaskRequest {
                    task_id: task_id_helper,
                    expected_revision: rev,
                    command: insar_core::StoreTaskCommand {
                        kind: insar_core::TaskStateCommandKind::PauseTask,
                        item_ids: vec![],
                    },
                    event_id: "evt-retry-pause-1".to_owned(),
                    occurred_at: "2026-12-30T00:00:00Z".to_owned(),
                })
                .expect("pause task during PreparingRetry slot wait");
            drop(held_net);
        });

        let tx_verifying = Mutex::new(Some(tx_verifying));
        let err = {
            let _guard = ActiveExternalTransferGuard::enter(
                Arc::clone(&service),
                "swot_l2_hr_pixc".to_owned(),
                task_id.clone(),
                "RETRY_PAUSE_ITEM".to_owned(),
                tmp.clone(),
            );
            download_direct_validated_with_slot_gate(
                DirectBridgeParams {
                    app_data_dir: &tmp,
                    url: &format!("http://{addr}/retry_pause.bin"),
                    dest: &dest,
                    domain_profile: DomainProfile::Generic,
                    max_bytes: 1024 * 1024,
                    expected_size: Some(valid_payload.len() as u64),
                    checksum: Some(
                        ExpectedChecksum::new("sha256", &valid_sha).expect("valid sha256"),
                    ),
                    strict_part_context: false,
                    allow_loopback: true,
                    timeout_secs: 30,
                    context_tag: "EV_RETRY_PAUSE_TEST",
                    host_allowlist_fn: None,
                    cancel_flag: None,
                },
                &TransferAuth::None,
                None,
                None,
                None,
                &gate,
                &move |phase| {
                    if phase == DirectBridgeTransferPhase::Verifying {
                        if let Some(tx) = tx_verifying.lock().unwrap().take() {
                            let _ = tx.send(());
                        }
                    }
                },
                |_, _| Ok(()),
            )
            .expect_err("retry pause must unwind cleanly with PAUSED error")
        };
        helper.join().expect("helper thread join");

        assert!(err.paused, "expected paused=true, got {err:?}");
        assert!(!err.cancelled, "expected cancelled=false, got {err:?}");
        assert_eq!(err.code, "PAUSED");
        assert_eq!(
            get_count.load(Ordering::Relaxed),
            1,
            "GET #2 must not be dispatched when paused during PreparingRetry"
        );
        assert_eq!(gate.snapshot(), (0, 0), "no leaked slots after retry pause");
        assert!(
            part_file.exists(),
            "staging .part file must be preserved after retry pause"
        );

        // Resume the task and verify a subsequent call completes cleanly.
        let rev_after_pause = service
            .task_overview()
            .expect("task overview before resume")
            .queue
            .into_iter()
            .find(|t| t.task_id == task_id)
            .expect("task row before resume")
            .revision;
        service
            .update_download_task(&insar_core::StoreUpdateTaskRequest {
                task_id: task_id.clone(),
                expected_revision: rev_after_pause,
                command: insar_core::StoreTaskCommand {
                    kind: insar_core::TaskStateCommandKind::ResumeTask,
                    item_ids: vec![],
                },
                event_id: "evt-retry-resume-1".to_owned(),
                occurred_at: "2026-12-30T00:01:00Z".to_owned(),
            })
            .expect("resume task");

        let addr_resume = spawn_sequence_http_server(vec![valid_payload.clone()]);
        let done = {
            let _guard = ActiveExternalTransferGuard::enter(
                Arc::clone(&service),
                "swot_l2_hr_pixc".to_owned(),
                task_id,
                "RETRY_PAUSE_ITEM".to_owned(),
                tmp.clone(),
            );
            download_direct_validated_with_slot_gate(
                DirectBridgeParams {
                    app_data_dir: &tmp,
                    url: &format!("http://{addr_resume}/retry_pause.bin"),
                    dest: &dest,
                    domain_profile: DomainProfile::Generic,
                    max_bytes: 1024 * 1024,
                    expected_size: Some(valid_payload.len() as u64),
                    checksum: Some(
                        ExpectedChecksum::new("sha256", &valid_sha).expect("valid sha256"),
                    ),
                    strict_part_context: false,
                    allow_loopback: true,
                    timeout_secs: 30,
                    context_tag: "EV_RETRY_PAUSE_TEST",
                    host_allowlist_fn: None,
                    cancel_flag: None,
                },
                &TransferAuth::None,
                None,
                None,
                None,
                &gate,
                &|_| {},
                |_, _| Ok(()),
            )
            .expect("resumed transfer after retry pause must succeed")
        };

        assert_eq!(done.bytes_written, valid_payload.len() as u64);
        assert_eq!(gate.snapshot(), (0, 0));
        let _ = service.shutdown();
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn post_checksum_retry_reacquires_bridge_slot_before_domain_permit() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let tmp = std::env::temp_dir().join(format!(
            "eostage_bridge_lock_order_{}_{nonce}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).expect("create temp dir");

        let corrupt_payload = vec![0x33u8; 8192];
        let valid_payload = vec![0x44u8; 8192];
        let valid_sha = sha256_hex(&valid_payload);
        let addr = spawn_sequence_http_server(vec![corrupt_payload, valid_payload.clone()]);
        let dest = tmp.join("lock_order.bin");

        let tracker = Arc::new(insar_download::HostConcurrencyTracker::default());
        let facade =
            DirectTransferFacade::new().with_host_concurrency_tracker(Arc::clone(&tracker));
        let gate = DirectBridgeSlotGate::new(1, 1);
        let observed = Arc::new(Mutex::new(Vec::<(
            DirectBridgeTransferPhase,
            (usize, usize),
            u8,
        )>::new()));
        let observed_cb = Arc::clone(&observed);
        let gate_cb = Arc::clone(&gate);
        let tracker_cb = Arc::clone(&tracker);

        let res = download_direct_validated_with_slot_gate_and_facade(
            DirectBridgeParams {
                app_data_dir: &tmp,
                url: &format!("http://{addr}/lock_order.bin"),
                dest: &dest,
                domain_profile: DomainProfile::CdseCopernicus,
                max_bytes: 1024 * 1024,
                expected_size: Some(valid_payload.len() as u64),
                checksum: Some(ExpectedChecksum::new("sha256", &valid_sha).expect("valid sha256")),
                strict_part_context: false,
                allow_loopback: true,
                timeout_secs: 30,
                context_tag: "LOCK_ORDER_TEST",
                host_allowlist_fn: None,
                cancel_flag: None,
            },
            &TransferAuth::None,
            None,
            None,
            None,
            &gate,
            &facade,
            &move |phase| {
                observed_cb.lock().unwrap().push((
                    phase,
                    gate_cb.snapshot(),
                    tracker_cb.profile_active_connections(DomainProfile::CdseCopernicus),
                ));
            },
            |_, _| Ok(()),
        )
        .expect("retry with CDSE domain profile must succeed");

        assert_eq!(res.bytes_written, valid_payload.len() as u64);
        let trace = observed.lock().unwrap();
        let phases: Vec<DirectBridgeTransferPhase> = trace.iter().map(|(p, _, _)| *p).collect();
        assert_eq!(
            phases,
            vec![
                DirectBridgeTransferPhase::Downloading,
                DirectBridgeTransferPhase::Verifying,
                DirectBridgeTransferPhase::Downloading,
                DirectBridgeTransferPhase::Verifying,
                DirectBridgeTransferPhase::Completed,
            ],
            "unexpected phase trace: {trace:?}"
        );
        // First Verifying must release both bridge network slot and domain permit.
        assert_eq!(trace[1].1 .0, 0);
        assert_eq!(
            trace[1].2, 0,
            "HTTP domain permit must be released before EnterVerifying: {trace:?}"
        );
        // Retry Downloading (from PreparingRetry) must reacquire bridge network
        // slot strictly BEFORE acquiring any HTTP domain permit.
        assert_eq!(trace[2].1, (1, 0));
        assert_eq!(
            trace[2].2, 0,
            "bridge network slot must be reacquired before HTTP domain permit on retry: {trace:?}"
        );
        assert_eq!(gate.snapshot(), (0, 0));
        assert_eq!(
            tracker.profile_active_connections(DomainProfile::CdseCopernicus),
            0
        );
        let _ = fs::remove_dir_all(&tmp);
    }

    fn spawn_delayed_sequence_http_server(
        responses: Vec<(Vec<u8>, Duration)>,
    ) -> std::net::SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback server");
        let addr = listener.local_addr().expect("local addr");
        thread::spawn(move || {
            let mut get_idx = 0usize;
            for stream_res in listener.incoming().take(responses.len() * 3 + 2) {
                let Ok(mut stream) = stream_res else {
                    break;
                };
                let mut req_buf = [0u8; 1024];
                let n = std::io::Read::read(&mut stream, &mut req_buf).unwrap_or(0);
                let req_str = String::from_utf8_lossy(&req_buf[..n]);
                let (payload, delay) = &responses[get_idx.min(responses.len() - 1)];
                if !req_str.starts_with("HEAD ") && !delay.is_zero() {
                    thread::sleep(*delay);
                }
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nAccept-Ranges: none\r\nConnection: close\r\n\r\n",
                    payload.len()
                );
                let _ = stream.write_all(header.as_bytes());
                if !req_str.starts_with("HEAD ") {
                    let _ = stream.write_all(payload);
                    get_idx += 1;
                }
                let _ = stream.flush();
                if get_idx >= responses.len() {
                    break;
                }
            }
        });
        addr
    }

    #[test]
    fn concurrent_post_checksum_retries_and_new_admissions_cannot_deadlock() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let tmp = std::env::temp_dir().join(format!(
            "eostage_bridge_no_abba_{}_{nonce}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).expect("create temp dir");

        // Exact AB-BA deadlock scenario from PR #263 review:
        // CDSE starts with a 2-connection domain permit cap while the bridge
        // allows 4 concurrent network slots. 2 transfers fail checksum and retry
        // while 4 newly admitted transfers hold all 4 bridge slots and contend
        // for the 2 CDSE domain permits. Strict `bridge slot -> domain permit`
        // ordering ensures all 6 complete without deadlocking.
        let tracker = Arc::new(insar_download::HostConcurrencyTracker::default());
        let facade = Arc::new(
            DirectTransferFacade::new().with_host_concurrency_tracker(Arc::clone(&tracker)),
        );
        let gate = DirectBridgeSlotGate::new(4, 2);

        let corrupt_payload = vec![0x77u8; 8192];
        let valid_payload = vec![0x88u8; 8192];
        let valid_sha = sha256_hex(&valid_payload);

        let (tx_verifying, rx_verifying) = std::sync::mpsc::channel::<()>();
        let mut retry_handles = Vec::new();
        for idx in 0..2usize {
            let addr = spawn_delayed_sequence_http_server(vec![
                (corrupt_payload.clone(), Duration::ZERO),
                (valid_payload.clone(), Duration::from_millis(20)),
            ]);
            let tmp_c = tmp.clone();
            let gate_c = Arc::clone(&gate);
            let facade_c = Arc::clone(&facade);
            let sha_c = valid_sha.clone();
            let expected_len = valid_payload.len() as u64;
            let tx_c = Mutex::new(Some(tx_verifying.clone()));
            retry_handles.push(thread::spawn(move || {
                let dest = tmp_c.join(format!("retry_{idx}.bin"));
                download_direct_validated_with_slot_gate_and_facade(
                    DirectBridgeParams {
                        app_data_dir: &tmp_c,
                        url: &format!("http://{addr}/retry_{idx}.bin"),
                        dest: &dest,
                        domain_profile: DomainProfile::CdseCopernicus,
                        max_bytes: 1024 * 1024,
                        expected_size: Some(expected_len),
                        checksum: Some(
                            ExpectedChecksum::new("sha256", &sha_c).expect("valid sha256"),
                        ),
                        strict_part_context: false,
                        allow_loopback: true,
                        timeout_secs: 30,
                        context_tag: "ABBA_RETRY",
                        host_allowlist_fn: None,
                        cancel_flag: None,
                    },
                    &TransferAuth::None,
                    None,
                    None,
                    None,
                    &gate_c,
                    &facade_c,
                    &move |phase| {
                        if phase == DirectBridgeTransferPhase::Verifying {
                            if let Some(tx) = tx_c.lock().unwrap().take() {
                                let _ = tx.send(());
                            }
                        }
                    },
                    |_, _| Ok(()),
                )
                .expect("retrying transfer must succeed without deadlock")
            }));
        }
        drop(tx_verifying);

        // Wait for both retrying transfers to release their bridge slots into Verifying.
        for _ in 0..2 {
            rx_verifying
                .recv_timeout(Duration::from_secs(10))
                .expect("both retrying transfers must enter verifying");
        }

        // Immediately admit 4 new transfers that fill all 4 bridge network slots
        // and hold CDSE's 2 domain permits across the retries' 1s backoff window
        // so both retries overlap directly with all 4 new admissions.
        let mut new_handles = Vec::new();
        for idx in 0..4usize {
            let addr = spawn_delayed_sequence_http_server(vec![(
                valid_payload.clone(),
                Duration::from_millis(1300),
            )]);
            let tmp_c = tmp.clone();
            let gate_c = Arc::clone(&gate);
            let facade_c = Arc::clone(&facade);
            let sha_c = valid_sha.clone();
            let expected_len = valid_payload.len() as u64;
            new_handles.push(thread::spawn(move || {
                let dest = tmp_c.join(format!("new_{idx}.bin"));
                download_direct_validated_with_slot_gate_and_facade(
                    DirectBridgeParams {
                        app_data_dir: &tmp_c,
                        url: &format!("http://{addr}/new_{idx}.bin"),
                        dest: &dest,
                        domain_profile: DomainProfile::CdseCopernicus,
                        max_bytes: 1024 * 1024,
                        expected_size: Some(expected_len),
                        checksum: Some(
                            ExpectedChecksum::new("sha256", &sha_c).expect("valid sha256"),
                        ),
                        strict_part_context: false,
                        allow_loopback: true,
                        timeout_secs: 30,
                        context_tag: "ABBA_NEW",
                        host_allowlist_fn: None,
                        cancel_flag: None,
                    },
                    &TransferAuth::None,
                    None,
                    None,
                    None,
                    &gate_c,
                    &facade_c,
                    &|_| {},
                    |_, _| Ok(()),
                )
                .expect("new transfer must succeed without deadlock")
            }));
        }

        for h in retry_handles {
            let res = h.join().expect("retry thread must not panic");
            assert_eq!(res.bytes_written, valid_payload.len() as u64);
        }
        for h in new_handles {
            let res = h.join().expect("new admission thread must not panic");
            assert_eq!(res.bytes_written, valid_payload.len() as u64);
        }
        assert_eq!(gate.snapshot(), (0, 0), "all bridge slots must be released");
        assert_eq!(
            tracker.profile_active_connections(DomainProfile::CdseCopernicus),
            0,
            "all HTTP domain permits must be released"
        );
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn mid_stream_pause_immediately_unwinds_and_releases_bridge_network_slot() {
        use std::sync::mpsc;

        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let tmp = std::env::temp_dir().join(format!(
            "eostage_bridge_midstream_pause_{}_{nonce}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let db_path = tmp.join("tasks.sqlite3");
        let service = Arc::new(insar_application_service::ApplicationService::new(
            insar_application_service::ApplicationServiceConfig::business_store(&db_path),
        ));

        let req = insar_application_service::PendingExternalDownloadTaskRequest {
            dataset: "swot_l2_hr_pixc".to_owned(),
            provider_label: "NASA PO.DAAC".to_owned(),
            item_id: "SWOT_PAUSE_1".to_owned(),
            display_name: "SWOT_PAUSE_1.nc".to_owned(),
            acquisition_datetime: None,
            bbox: None,
            output_root: tmp.clone(),
            estimated_bytes: 65536,
            frequencies: Vec::new(),
            datasets: Vec::new(),
            band: None,
            product_level: None,
            cache_key: None,
            mosaic_adjacent_frames: false,
        };
        let recorded = service
            .record_pending_external_download_batch(std::slice::from_ref(&req))
            .expect("record pause test task");
        let task_id = recorded.task_id;

        // Single-slot gate: if paused item 1 traps its network slot in a spin loop,
        // item 2 will starve forever at 0 B/s.
        let gate = DirectBridgeSlotGate::new(1, 1);
        let facade = DirectTransferFacade::new();

        let (sent_first_chunk_tx, sent_first_chunk_rx) = mpsc::channel::<()>();
        let (release_server_tx, release_server_rx) = mpsc::channel::<()>();
        let slow_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let slow_addr = slow_listener.local_addr().unwrap();
        let slow_server = thread::spawn(move || {
            for stream_res in slow_listener.incoming().take(3) {
                let Ok(mut s) = stream_res else { break };
                let mut req_buf = [0u8; 1024];
                let n = std::io::Read::read(&mut s, &mut req_buf).unwrap_or(0);
                let req_str = String::from_utf8_lossy(&req_buf[..n]);
                if req_str.starts_with("HEAD ") {
                    let _ = s.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 65536\r\nAccept-Ranges: none\r\nConnection: close\r\n\r\n",
                    );
                    continue;
                }
                let _ = s.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 65536\r\nAccept-Ranges: none\r\nConnection: close\r\n\r\n",
                );
                let _ = s.write_all(&vec![b'A'; 4096]);
                let _ = s.flush();
                let _ = sent_first_chunk_tx.send(());
                let _ = release_server_rx.recv_timeout(Duration::from_secs(5));
                break;
            }
        });

        let fast_addr = spawn_single_response_http_server(b"FASTDATA".to_vec());

        let tmp_1 = tmp.clone();
        let gate_1 = Arc::clone(&gate);
        let facade_1 = DirectTransferFacade::new();
        let svc_1 = Arc::clone(&service);
        let tid_1 = task_id.clone();
        let t1 = thread::spawn(move || {
            let _guard = ActiveExternalTransferGuard::enter(
                Arc::clone(&svc_1),
                "swot_l2_hr_pixc".to_owned(),
                tid_1,
                "SWOT_PAUSE_1".to_owned(),
                tmp_1.clone(),
            );
            let dest1 = tmp_1.join("scene1.bin");
            download_direct_validated_with_slot_gate_and_facade(
                DirectBridgeParams {
                    app_data_dir: &tmp_1,
                    url: &format!("http://{slow_addr}/scene1.bin"),
                    dest: &dest1,
                    domain_profile: DomainProfile::Generic,
                    max_bytes: 1024 * 1024,
                    expected_size: Some(65536),
                    checksum: None,
                    strict_part_context: false,
                    allow_loopback: true,
                    timeout_secs: 30,
                    context_tag: "PAUSE_SLOT_TEST",
                    host_allowlist_fn: None,
                    cancel_flag: None,
                },
                &TransferAuth::None,
                None,
                None,
                None,
                &gate_1,
                &facade_1,
                &|_| {},
                |_, _| Ok(()),
            )
        });

        sent_first_chunk_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("item 1 must start streaming");
        // Trigger real mid-stream Pause through ApplicationService while item 1 streams!
        let (_status, rev) = service
            .task_lifecycle_status_and_revision(&task_id)
            .expect("load rev")
            .expect("task exists");
        service
            .task_action(
                task_id.clone(),
                rev,
                insar_application_service::UnifiedTaskAction::Pause,
            )
            .expect("pause task");
        let _ = release_server_tx.send(());

        let err1 = t1
            .join()
            .expect("item 1 thread must not panic")
            .expect_err("mid-stream pause must unwind and return PAUSED error");
        assert!(err1.paused, "expected paused=true, got {err1:?}");
        assert!(!err1.cancelled, "expected cancelled=false, got {err1:?}");
        assert_eq!(err1.code, "PAUSED");
        assert_eq!(
            gate.snapshot(),
            (0, 0),
            "network slot MUST be released immediately upon mid-stream pause"
        );

        // Now item 2 must immediately acquire the sole network slot and finish!
        let dest2 = tmp.join("scene2.bin");
        let done2 = download_direct_validated_with_slot_gate_and_facade(
            DirectBridgeParams {
                app_data_dir: &tmp,
                url: &format!("http://{fast_addr}/scene2.bin"),
                dest: &dest2,
                domain_profile: DomainProfile::Generic,
                max_bytes: 1024 * 1024,
                expected_size: Some(8),
                checksum: None,
                strict_part_context: false,
                allow_loopback: true,
                timeout_secs: 30,
                context_tag: "PAUSE_SLOT_TEST",
                host_allowlist_fn: None,
                cancel_flag: None,
            },
            &TransferAuth::None,
            None,
            None,
            None,
            &gate,
            &facade,
            &|_| {},
            |_, _| Ok(()),
        )
        .expect("item 2 must succeed without starvation while item 1 is paused");
        assert_eq!(done2.bytes_written, 8);
        assert_eq!(fs::read(&dest2).unwrap(), b"FASTDATA");

        let _ = slow_server.join();
        let _ = service.shutdown();
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn replace_with_backup_and_rollback_preserves_existing_dest_on_failure() {
        let tmp =
            std::env::temp_dir().join(format!("eostage_bridge_rollback_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let dest = tmp.join("existing.tif");
        fs::write(&dest, b"ORIGINAL_DATA").unwrap();
        let missing_staging = tmp.join("does_not_exist.stage");

        let err = replace_with_backup_and_rollback(&missing_staging, &dest, "ROLLBACK_TEST")
            .expect_err("missing staging must fail and roll back original dest");
        assert!(err.contains("已回滚原文件"), "unexpected err: {err}");
        assert_eq!(
            fs::read(&dest).unwrap(),
            b"ORIGINAL_DATA",
            "original destination file must be preserved after failed rename"
        );

        let valid_staging = tmp.join("valid.stage");
        fs::write(&valid_staging, b"NEW_DATA").unwrap();
        replace_with_backup_and_rollback(&valid_staging, &dest, "ROLLBACK_TEST")
            .expect("valid staging must replace dest cleanly");
        assert_eq!(fs::read(&dest).unwrap(), b"NEW_DATA");

        let _ = fs::remove_dir_all(&tmp);
    }
}
