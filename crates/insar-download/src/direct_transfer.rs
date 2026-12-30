//! Reusable, thread-safe direct-transfer facade backed by [`HttpTransfer`].
//!
//! Converges direct catalog and band downloaders onto the single universal
//! transfer kernel so every caller automatically inherits:
//! - Cross-platform ExFAT sparse probing, Auto-SSD staging, and sequential-safe
//!   non-sparse fallback.
//! - Multi-segment HTTP Range concurrency with dynamic work-stealing and
//!   unknown-size `Range: bytes=0-0` probing.
//! - Domain-scoped AIMD 429 congestion control (`cdse_copernicus <= 4`,
//!   `isro_bhoonidhi` 1-seg / 2-conn shared admission & cooldown).
//! - Single-flight [`PresignedUrlCache`] with cross-host credential stripping.
//! - Hard `max_bytes` ceiling enforced on both headers and streamed bytes.
//! - Symlink-safe pre-promotion validation and resumable `.part` transfers.

use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use insar_core::{DownloadOutcome, ProxyPolicy};
use reqwest::Url;
use sha2::{Digest, Sha256};

use crate::asset_resolver::bhoonidhi::{
    acquire_bhoonidhi_execution_permit_with_shutdown, BhoonidhiExecutionStop,
};
use crate::file_core::{
    cleanup_segment_temp_files, part_path, DiskStagingMode, PartMetaCheckpoint,
};
use crate::http_transfer::{
    HostAllowlistFn, HttpTransfer, TransferAuth, TransferOptions, TransferRequest, TransferUpdate,
};
use crate::presigned_cache::PresignedUrlCache;
use crate::redirect_policy::{
    is_disallowed_non_public_host, is_loopback_url, is_public_initial_host_allowed,
};
use crate::transfer_tuning::{
    global_host_concurrency_tracker, BandwidthLimiter, DomainProfile, HostConcurrencyTracker,
};
use crate::ExpectedChecksum;

/// Live progress snapshot emitted by [`DirectTransferFacade`].
#[derive(Clone, Debug)]
pub struct DirectTransferProgress {
    pub bytes_completed: u64,
    pub delta_bytes: u64,
    pub total_bytes: Option<u64>,
    pub bytes_per_second: f64,
    pub attempt: u32,
    pub disk_staging_mode: DiskStagingMode,
    pub domain_profile: DomainProfile,
    pub stalled: bool,
    pub entering_verifying: bool,
    pub preparing_retry: bool,
}

/// Successful completion metadata returned by [`DirectTransferFacade`].
#[derive(Clone, Debug)]
pub struct DirectTransferResult {
    pub destination: PathBuf,
    pub bytes_written: u64,
    pub attempt_count: u32,
    pub already_exists: bool,
    pub segmented: bool,
    pub disk_staging_mode: DiskStagingMode,
    pub domain_profile: DomainProfile,
    pub sha256_hex: Option<String>,
    pub final_url: Option<String>,
    pub content_disposition: Option<String>,
    pub content_type: Option<String>,
}

/// Typed error returned by [`DirectTransferFacade`].
#[derive(Clone, Debug)]
pub struct DirectTransferError {
    pub code: String,
    pub reason_zh: String,
    pub retryable: bool,
    pub cancelled: bool,
    pub paused: bool,
    pub http_status: Option<u16>,
    pub bytes_written: u64,
}

impl fmt::Display for DirectTransferError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.reason_zh)
    }
}

impl std::error::Error for DirectTransferError {}

/// Request parameters for a single direct transfer executed by [`DirectTransferFacade`].
#[derive(Clone)]
pub struct DirectTransferRequest {
    pub task_id: String,
    pub item_id: String,
    pub url: String,
    pub destination: PathBuf,
    pub expected_size: Option<u64>,
    pub max_bytes: Option<u64>,
    pub checksum: Option<ExpectedChecksum>,
    pub domain_profile: Option<DomainProfile>,
    pub proxy_policy: Option<ProxyPolicy>,
    pub per_file_segments: Option<u8>,
    pub segment_threshold_bytes: Option<u64>,
    pub strict_part_context: bool,
    pub allow_loopback: bool,
    pub probe_unknown_size_for_segmented: bool,
    pub options: Option<TransferOptions>,
    pub host_allowlist: Option<HostAllowlistFn>,
    pub redirect_host_allowlist: Option<HostAllowlistFn>,
}

impl fmt::Debug for DirectTransferRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DirectTransferRequest")
            .field("task_id", &self.task_id)
            .field("item_id", &self.item_id)
            .field("destination", &self.destination)
            .field("expected_size", &self.expected_size)
            .field("max_bytes", &self.max_bytes)
            .field("domain_profile", &self.domain_profile)
            .field("allow_loopback", &self.allow_loopback)
            .finish()
    }
}

impl DirectTransferRequest {
    pub fn new(
        task_id: impl Into<String>,
        item_id: impl Into<String>,
        url: impl Into<String>,
        destination: PathBuf,
    ) -> Self {
        Self {
            task_id: task_id.into(),
            item_id: item_id.into(),
            url: url.into(),
            destination,
            expected_size: None,
            max_bytes: None,
            checksum: None,
            domain_profile: None,
            proxy_policy: None,
            per_file_segments: None,
            segment_threshold_bytes: None,
            strict_part_context: false,
            allow_loopback: false,
            probe_unknown_size_for_segmented: true,
            options: None,
            host_allowlist: None,
            redirect_host_allowlist: None,
        }
    }

    pub fn with_expected_size(mut self, expected_size: Option<u64>) -> Self {
        self.expected_size = expected_size;
        self
    }

    pub fn with_max_bytes(mut self, max_bytes: Option<u64>) -> Self {
        self.max_bytes = max_bytes;
        self
    }

    pub fn with_checksum(mut self, checksum: Option<ExpectedChecksum>) -> Self {
        self.checksum = checksum;
        self
    }

    pub fn with_domain_profile(mut self, profile: Option<DomainProfile>) -> Self {
        self.domain_profile = profile;
        self
    }

    pub fn with_proxy_policy(mut self, proxy_policy: ProxyPolicy) -> Self {
        self.proxy_policy = Some(proxy_policy);
        self
    }

    pub fn with_per_file_segments(mut self, segments: Option<u8>) -> Self {
        self.per_file_segments = segments;
        self
    }

    pub fn with_segment_threshold_bytes(mut self, threshold_bytes: Option<u64>) -> Self {
        self.segment_threshold_bytes = threshold_bytes;
        self
    }

    pub fn with_strict_part_context(mut self, strict: bool) -> Self {
        self.strict_part_context = strict;
        self
    }

    pub fn with_allow_loopback(mut self, allow_loopback: bool) -> Self {
        self.allow_loopback = allow_loopback;
        self
    }

    pub fn with_probe_unknown_size_for_segmented(mut self, probe: bool) -> Self {
        self.probe_unknown_size_for_segmented = probe;
        self
    }

    pub fn with_options(mut self, options: Option<TransferOptions>) -> Self {
        self.options = options;
        self
    }

    /// Sets an explicit URL allowlist enforced on Hop 0, any 403 re-sign retry URL,
    /// and redirect hops when [`Self::with_redirect_host_allowlist`] is unset.
    pub fn with_host_allowlist(mut self, allowlist: Option<HostAllowlistFn>) -> Self {
        self.host_allowlist = allowlist;
        self
    }

    /// Sets a separate URL allowlist enforced strictly on redirect hops (`hop > 0`).
    pub fn with_redirect_host_allowlist(mut self, allowlist: Option<HostAllowlistFn>) -> Self {
        self.redirect_host_allowlist = allowlist;
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct EnginePoolKey {
    proxy_token: u64,
    timeout_secs: u64,
    max_attempts: u32,
    domain_profile: DomainProfile,
    per_file_segments: u8,
    segment_threshold_bytes: Option<u64>,
}

const MAX_POOLED_ENGINES: usize = 16;

static GLOBAL_PRESIGNED_CACHE: OnceLock<Arc<PresignedUrlCache>> = OnceLock::new();
static GLOBAL_DIRECT_TRANSFER_FACADE: OnceLock<DirectTransferFacade> = OnceLock::new();

fn global_presigned_cache() -> &'static Arc<PresignedUrlCache> {
    GLOBAL_PRESIGNED_CACHE.get_or_init(|| Arc::new(PresignedUrlCache::new()))
}

/// Thread-safe reusable facade that routes direct downloads through [`HttpTransfer`].
#[derive(Clone)]
pub struct DirectTransferFacade {
    host_concurrency: Arc<HostConcurrencyTracker>,
    presigned_cache: Arc<PresignedUrlCache>,
    bandwidth_limiter: Option<Arc<BandwidthLimiter>>,
    default_options: TransferOptions,
    default_proxy_policy: ProxyPolicy,
    client_pool: Arc<Mutex<HashMap<EnginePoolKey, Arc<HttpTransfer>>>>,
}

impl Default for DirectTransferFacade {
    fn default() -> Self {
        Self::new()
    }
}

impl DirectTransferFacade {
    pub fn new() -> Self {
        Self {
            host_concurrency: Arc::clone(global_host_concurrency_tracker()),
            presigned_cache: Arc::clone(global_presigned_cache()),
            bandwidth_limiter: None,
            default_options: TransferOptions {
                max_attempts: 3,
                backoff: Duration::from_secs(1),
                timeout: Duration::from_secs(120),
                chunk_size: 1024 * 1024,
                max_accepted_polls: 30,
                accepted_poll_timeout: Duration::from_secs(600),
            },
            default_proxy_policy: ProxyPolicy::Direct,
            client_pool: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Returns the process-wide shared [`DirectTransferFacade`] sharing both the
    /// global AIMD [`HostConcurrencyTracker`] and single-flight [`PresignedUrlCache`].
    pub fn global() -> &'static Self {
        GLOBAL_DIRECT_TRANSFER_FACADE.get_or_init(Self::new)
    }

    pub fn with_host_concurrency_tracker(mut self, tracker: Arc<HostConcurrencyTracker>) -> Self {
        self.host_concurrency = tracker;
        self
    }

    pub fn with_presigned_cache(mut self, cache: Arc<PresignedUrlCache>) -> Self {
        self.presigned_cache = cache;
        self
    }

    pub fn with_bandwidth_limiter(mut self, limiter: Arc<BandwidthLimiter>) -> Self {
        self.bandwidth_limiter = Some(limiter);
        self
    }

    pub fn with_default_options(mut self, options: TransferOptions) -> Self {
        self.default_options = options;
        self
    }

    pub fn with_default_proxy_policy(mut self, policy: ProxyPolicy) -> Self {
        self.default_proxy_policy = policy;
        self
    }

    pub fn presigned_cache(&self) -> &Arc<PresignedUrlCache> {
        &self.presigned_cache
    }

    pub fn host_concurrency_tracker(&self) -> &Arc<HostConcurrencyTracker> {
        &self.host_concurrency
    }

    /// Transfers `req.url` to `req.destination` directly through [`HttpTransfer`].
    pub fn transfer_to_dest(
        &self,
        req: &DirectTransferRequest,
        auth: &TransferAuth,
        cancelled: &(dyn Fn() -> bool + Sync),
        paused: &(dyn Fn() -> bool + Sync),
        progress: &mut dyn FnMut(DirectTransferProgress),
    ) -> Result<DirectTransferResult, DirectTransferError> {
        self.execute_inner(req, auth, None, cancelled, paused, progress, None)
    }

    /// Transfers `req.url` to a deterministic resumable staging file, executes
    /// `validator` on the staged bytes BEFORE promoting to `req.destination`,
    /// and atomically replaces `req.destination` only after validation passes.
    pub fn transfer_validated<V>(
        &self,
        req: &DirectTransferRequest,
        auth: &TransferAuth,
        cancelled: &(dyn Fn() -> bool + Sync),
        paused: &(dyn Fn() -> bool + Sync),
        progress: &mut dyn FnMut(DirectTransferProgress),
        validator: V,
    ) -> Result<DirectTransferResult, DirectTransferError>
    where
        V: FnOnce(&Path) -> Result<(), String>,
    {
        self.execute_inner(
            req,
            auth,
            None,
            cancelled,
            paused,
            progress,
            Some(Box::new(validator)),
        )
    }

    /// Same as [`Self::transfer_validated`] but supports one single-flight re-sign
    /// retry (for example, refreshing an expired SAS URL on HTTP 403).
    #[allow(clippy::too_many_arguments)]
    pub fn transfer_validated_with_resign<R, V>(
        &self,
        req: &DirectTransferRequest,
        auth: &TransferAuth,
        resign_url: R,
        cancelled: &(dyn Fn() -> bool + Sync),
        paused: &(dyn Fn() -> bool + Sync),
        progress: &mut dyn FnMut(DirectTransferProgress),
        validator: V,
    ) -> Result<DirectTransferResult, DirectTransferError>
    where
        R: FnOnce() -> Result<String, String>,
        V: FnOnce(&Path) -> Result<(), String>,
    {
        self.execute_inner(
            req,
            auth,
            Some(Box::new(resign_url)),
            cancelled,
            paused,
            progress,
            Some(Box::new(validator)),
        )
    }

    #[allow(clippy::type_complexity, clippy::too_many_arguments)]
    fn execute_inner<'a>(
        &self,
        req: &DirectTransferRequest,
        auth: &TransferAuth,
        resign_url: Option<Box<dyn FnOnce() -> Result<String, String> + 'a>>,
        cancelled: &(dyn Fn() -> bool + Sync),
        paused: &(dyn Fn() -> bool + Sync),
        progress: &mut dyn FnMut(DirectTransferProgress),
        validator: Option<Box<dyn FnOnce(&Path) -> Result<(), String> + 'a>>,
    ) -> Result<DirectTransferResult, DirectTransferError> {
        if cancelled() {
            return Err(cancelled_error(0));
        }
        if paused() {
            return Err(paused_error(0));
        }

        let parsed_url =
            validate_initial_url(&req.url, req.allow_loopback, req.host_allowlist.as_deref())?;
        let domain_profile = req
            .domain_profile
            .unwrap_or_else(|| DomainProfile::classify_url(&parsed_url));

        if let (Some(max_bytes), Some(expected)) = (req.max_bytes, req.expected_size) {
            if expected > max_bytes {
                return Err(DirectTransferError {
                    code: "PAYLOAD_TOO_LARGE".to_owned(),
                    reason_zh: format!(
                        "目标预期大小 ({expected} bytes) 超过单文件上限 ({max_bytes} bytes)"
                    ),
                    retryable: false,
                    cancelled: false,
                    paused: false,
                    http_status: None,
                    bytes_written: 0,
                });
            }
        }

        if req.destination.as_os_str().is_empty() {
            return Err(DirectTransferError {
                code: "INVALID_DESTINATION".to_owned(),
                reason_zh: "下载目标路径无效".to_owned(),
                retryable: false,
                cancelled: false,
                paused: false,
                http_status: None,
                bytes_written: 0,
            });
        }
        ensure_not_symlink(&req.destination, "目标路径为符号链接，拒绝写入")?;

        let parent = req
            .destination
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .ok_or_else(|| DirectTransferError {
                code: "INVALID_DESTINATION".to_owned(),
                reason_zh: "下载目标目录无效".to_owned(),
                retryable: false,
                cancelled: false,
                paused: false,
                http_status: None,
                bytes_written: 0,
            })?;
        fs::create_dir_all(parent).map_err(|e| DirectTransferError {
            code: "CREATE_DIR_FAILED".to_owned(),
            reason_zh: format!("创建目标目录失败 ({e})"),
            retryable: false,
            cancelled: false,
            paused: false,
            http_status: None,
            bytes_written: 0,
        })?;
        verify_parent_dir_nofollow(parent)?;

        let use_staging = validator.is_some();
        let transfer_dest = if use_staging {
            deterministic_staging_path(&req.destination, &req.task_id, &req.item_id)
        } else {
            req.destination.clone()
        };
        if use_staging {
            ensure_not_symlink(&transfer_dest, "暂存路径为符号链接，拒绝写入")?;
        }

        let _bhoonidhi_permit = if domain_profile == DomainProfile::IsroBhoonidhi {
            match acquire_bhoonidhi_execution_permit_with_shutdown(cancelled, paused) {
                Ok(permit) => Some(permit),
                Err(BhoonidhiExecutionStop::Cancelled) => {
                    return Err(cancelled_error(0));
                }
                Err(BhoonidhiExecutionStop::ShuttingDown) => {
                    if paused() && !cancelled() {
                        return Err(paused_error(0));
                    }
                    return Err(cancelled_error(0));
                }
            }
        } else {
            None
        };

        let profile_cfg = domain_profile.config();
        let effective_segments = req
            .per_file_segments
            .unwrap_or(profile_cfg.max_segments)
            .min(profile_cfg.max_segments)
            .max(1);
        let effective_proxy = req.proxy_policy.unwrap_or(self.default_proxy_policy);
        let options = req.options.unwrap_or(self.default_options);
        let pool_key = EnginePoolKey {
            proxy_token: insar_provider::network_proxy::ProxyFingerprint::for_policy(
                effective_proxy,
            )
            .token(),
            timeout_secs: options.timeout.as_secs(),
            max_attempts: options.max_attempts,
            domain_profile,
            per_file_segments: effective_segments,
            segment_threshold_bytes: req.segment_threshold_bytes,
        };
        let engine = self.get_or_build_engine(
            pool_key,
            options,
            effective_proxy,
            domain_profile,
            effective_segments,
            req.segment_threshold_bytes,
        )?;
        let seg_before = engine.segmented_transfers_count();

        let mut current_url = parsed_url;
        let mut resign_slot = resign_url;
        let result = loop {
            let mut transfer_req = TransferRequest::new(
                &req.task_id,
                &req.item_id,
                current_url.as_str(),
                transfer_dest.clone(),
                req.expected_size,
            )
            .map_err(|e| DirectTransferError {
                code: "INVALID_REQUEST".to_owned(),
                reason_zh: e.to_string(),
                retryable: false,
                cancelled: false,
                paused: false,
                http_status: None,
                bytes_written: 0,
            })?
            .with_checksum(req.checksum.clone())
            .with_strict_part_context(req.strict_part_context)
            .with_max_bytes(req.max_bytes)
            .with_probe_unknown_size_for_segmented(
                req.probe_unknown_size_for_segmented
                    && domain_profile != DomainProfile::IsroBhoonidhi,
            )
            .with_host_allowlist(req.host_allowlist.clone())
            .with_redirect_host_allowlist(req.redirect_host_allowlist.clone());

            // Prevent cross-host redirect reuse of an explicitly stale URL on retry.
            transfer_req.destination = transfer_dest.clone();

            let mut last_report = Instant::now();
            let mut window_started = Instant::now();
            let mut window_bytes = 0u64;
            let mut pending_delta = 0u64;
            let mut prev_bytes = 0u64;
            let mut last_total_bytes: Option<u64> = None;
            let mut ema_bps = 0.0_f64;
            let mut reported_once = false;
            let engine_ref = engine.as_ref();
            let res = engine_ref.download_authenticated(
                &transfer_req,
                auth,
                cancelled,
                paused,
                &mut |update| match update {
                    TransferUpdate::BodyStarted {
                        attempt,
                        bytes_completed,
                    } => {
                        prev_bytes = bytes_completed;
                        last_total_bytes = None;
                        pending_delta = 0;
                        window_bytes = 0;
                        window_started = Instant::now();
                        ema_bps = 0.0;
                        reported_once = false;
                        progress(DirectTransferProgress {
                            bytes_completed,
                            delta_bytes: 0,
                            total_bytes: req.expected_size,
                            bytes_per_second: 0.0,
                            attempt,
                            disk_staging_mode: engine_ref.last_disk_staging_mode(),
                            domain_profile,
                            stalled: false,
                            entering_verifying: false,
                            preparing_retry: false,
                        });
                    }
                    TransferUpdate::Progress(p) => {
                        let delta = p.bytes_completed.saturating_sub(prev_bytes);
                        prev_bytes = p.bytes_completed;
                        if p.total_bytes.is_some() {
                            last_total_bytes = p.total_bytes;
                        }
                        window_bytes = window_bytes.saturating_add(delta);
                        pending_delta = pending_delta.saturating_add(delta);
                        if !reported_once || last_report.elapsed() >= Duration::from_millis(200) {
                            let win_secs = window_started.elapsed().as_secs_f64().max(0.05);
                            let inst_bps = window_bytes as f64 / win_secs;
                            ema_bps = if ema_bps <= 0.0 {
                                inst_bps
                            } else {
                                ema_bps * 0.6 + inst_bps * 0.4
                            };
                            progress(DirectTransferProgress {
                                bytes_completed: p.bytes_completed,
                                delta_bytes: pending_delta,
                                total_bytes: p
                                    .total_bytes
                                    .or(last_total_bytes)
                                    .or(req.expected_size),
                                bytes_per_second: ema_bps,
                                attempt: p.attempt,
                                disk_staging_mode: engine_ref.last_disk_staging_mode(),
                                domain_profile,
                                stalled: false,
                                entering_verifying: false,
                                preparing_retry: false,
                            });
                            pending_delta = 0;
                            reported_once = true;
                            last_report = Instant::now();
                            if window_started.elapsed() >= Duration::from_millis(500) {
                                window_started = Instant::now();
                                window_bytes = 0;
                            }
                        }
                    }
                    TransferUpdate::ThroughputStalled {
                        attempt,
                        bytes_completed,
                    } => {
                        ema_bps = 0.0;
                        window_bytes = 0;
                        window_started = Instant::now();
                        progress(DirectTransferProgress {
                            bytes_completed,
                            delta_bytes: pending_delta,
                            total_bytes: last_total_bytes.or(req.expected_size),
                            bytes_per_second: 0.0,
                            attempt,
                            disk_staging_mode: engine_ref.last_disk_staging_mode(),
                            domain_profile,
                            stalled: true,
                            entering_verifying: false,
                            preparing_retry: false,
                        });
                        pending_delta = 0;
                    }
                    TransferUpdate::EnterVerifying { attempt } => {
                        ema_bps = 0.0;
                        window_bytes = 0;
                        window_started = Instant::now();
                        let flushed_delta = std::mem::take(&mut pending_delta);
                        let total_bytes = last_total_bytes
                            .or(req.expected_size)
                            .or((prev_bytes > 0).then_some(prev_bytes));
                        let completed = total_bytes.unwrap_or(prev_bytes);
                        prev_bytes = completed;
                        progress(DirectTransferProgress {
                            bytes_completed: completed,
                            delta_bytes: flushed_delta,
                            total_bytes,
                            bytes_per_second: 0.0,
                            attempt,
                            disk_staging_mode: engine_ref.last_disk_staging_mode(),
                            domain_profile,
                            stalled: false,
                            entering_verifying: true,
                            preparing_retry: false,
                        });
                    }
                    TransferUpdate::PreparingRetry { attempt } => {
                        ema_bps = 0.0;
                        window_bytes = 0;
                        window_started = Instant::now();
                        let flushed_delta = std::mem::take(&mut pending_delta);
                        progress(DirectTransferProgress {
                            bytes_completed: prev_bytes,
                            delta_bytes: flushed_delta,
                            total_bytes: last_total_bytes.or(req.expected_size),
                            bytes_per_second: 0.0,
                            attempt,
                            disk_staging_mode: engine_ref.last_disk_staging_mode(),
                            domain_profile,
                            stalled: false,
                            entering_verifying: false,
                            preparing_retry: true,
                        });
                    }
                    TransferUpdate::BodyStopped { .. } | TransferUpdate::StallReconnect { .. } => {}
                },
            );
            if pending_delta > 0 {
                let flushed_total_bytes = if matches!(res.outcome, DownloadOutcome::Completed) {
                    req.expected_size.or(last_total_bytes).or(Some(prev_bytes))
                } else {
                    req.expected_size.or(last_total_bytes)
                };
                progress(DirectTransferProgress {
                    bytes_completed: prev_bytes,
                    delta_bytes: pending_delta,
                    total_bytes: flushed_total_bytes,
                    bytes_per_second: ema_bps,
                    attempt: res.attempt_count.max(1),
                    disk_staging_mode: engine_ref.last_disk_staging_mode(),
                    domain_profile,
                    stalled: false,
                    entering_verifying: false,
                    preparing_retry: false,
                });
            }

            if matches!(res.outcome, DownloadOutcome::Failed) {
                let status = res
                    .failure
                    .as_ref()
                    .and_then(|f| extract_http_status(&f.code, &f.reason_zh));
                let is_auth_rej =
                    status == Some(403) || res.failure.as_ref().is_some_and(|f| f.code == "DL004");
                if is_auth_rej {
                    if let Some(resign_fn) = resign_slot.take() {
                        if let Ok(new_url_str) = resign_fn() {
                            if let Ok(new_url) = validate_initial_url(
                                &new_url_str,
                                req.allow_loopback,
                                req.host_allowlist.as_deref(),
                            ) {
                                rebind_part_meta_for_verified_resign(
                                    &transfer_dest,
                                    &current_url,
                                    &new_url,
                                );
                                current_url = new_url;
                                continue;
                            }
                        }
                    }
                }
            }
            break res;
        };

        let disk_staging_mode = engine.last_disk_staging_mode();
        let segmented = engine.segmented_transfers_count() > seg_before;
        let resp_meta = engine.take_response_metadata(&transfer_dest);
        match result.outcome {
            DownloadOutcome::Completed | DownloadOutcome::Skipped => {
                if let Some(max_bytes) = req.max_bytes {
                    if result.bytes_written > max_bytes {
                        cleanup_staging_and_part(&transfer_dest);
                        return Err(DirectTransferError {
                            code: "PAYLOAD_TOO_LARGE".to_owned(),
                            reason_zh: format!(
                                "下载字节数 ({}) 超过单文件上限 ({max_bytes} bytes)",
                                result.bytes_written
                            ),
                            retryable: false,
                            cancelled: false,
                            paused: false,
                            http_status: None,
                            bytes_written: 0,
                        });
                    }
                }
                if let Some(validate_fn) = validator {
                    if let Err(err) = validate_fn(&transfer_dest) {
                        cleanup_staging_and_part(&transfer_dest);
                        return Err(DirectTransferError {
                            code: "VALIDATION_FAILED".to_owned(),
                            reason_zh: err,
                            retryable: false,
                            cancelled: false,
                            paused: false,
                            http_status: None,
                            bytes_written: 0,
                        });
                    }
                    if let Err(err) = atomic_promote_verified(&transfer_dest, &req.destination) {
                        cleanup_staging_and_part(&transfer_dest);
                        return Err(err);
                    }
                }
                let sha256_hex = engine.take_landed_sha256(&transfer_dest);
                Ok(DirectTransferResult {
                    destination: req.destination.clone(),
                    bytes_written: result.bytes_written,
                    attempt_count: result.attempt_count,
                    already_exists: matches!(result.outcome, DownloadOutcome::Skipped),
                    segmented,
                    disk_staging_mode,
                    domain_profile,
                    sha256_hex,
                    final_url: resp_meta.as_ref().map(|m| m.final_url.clone()),
                    content_disposition: resp_meta
                        .as_ref()
                        .and_then(|m| m.content_disposition.clone()),
                    content_type: resp_meta.and_then(|m| m.content_type),
                })
            }
            DownloadOutcome::Cancelled | DownloadOutcome::Interrupted => {
                if paused() && !cancelled() {
                    Err(paused_error(result.bytes_written))
                } else {
                    Err(cancelled_error(result.bytes_written))
                }
            }
            DownloadOutcome::Failed => {
                let failure = result.failure.unwrap_or(insar_core::DownloadFailure {
                    code: "DL005".to_owned(),
                    reason_zh: "下载失败".to_owned(),
                    retryable: true,
                });
                let http_status = extract_http_status(&failure.code, &failure.reason_zh);
                if failure.code == "PAYLOAD_TOO_LARGE" {
                    cleanup_staging_and_part(&transfer_dest);
                }
                Err(DirectTransferError {
                    code: failure.code,
                    reason_zh: failure.reason_zh,
                    retryable: failure.retryable,
                    cancelled: false,
                    paused: false,
                    http_status,
                    bytes_written: result.bytes_written,
                })
            }
        }
    }
    fn get_or_build_engine(
        &self,
        key: EnginePoolKey,
        options: TransferOptions,
        effective_proxy: ProxyPolicy,
        domain_profile: DomainProfile,
        effective_segments: u8,
        threshold_bytes: Option<u64>,
    ) -> Result<Arc<HttpTransfer>, DirectTransferError> {
        {
            let guard = self
                .client_pool
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(existing) = guard.get(&key) {
                return Ok(Arc::clone(existing));
            }
        }
        let mut engine = HttpTransfer::new_with_proxy_policy(options, effective_proxy)
            .map_err(|e| DirectTransferError {
                code: "CLIENT_BUILD_FAILED".to_owned(),
                reason_zh: e.to_string(),
                retryable: false,
                cancelled: false,
                paused: false,
                http_status: None,
                bytes_written: 0,
            })?
            .with_domain_profile_override(Some(domain_profile))
            .with_per_file_segments(effective_segments)
            .with_host_concurrency_tracker(Arc::clone(&self.host_concurrency))
            .with_presigned_cache(Arc::clone(&self.presigned_cache));
        if let Some(threshold) = threshold_bytes {
            engine = engine.with_segment_threshold_bytes(threshold);
        }
        if let Some(ref limiter) = self.bandwidth_limiter {
            engine = engine.with_bandwidth_limiter(Arc::clone(limiter));
        }
        let arc = Arc::new(engine);
        let mut guard = self
            .client_pool
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.len() >= MAX_POOLED_ENGINES {
            guard.clear();
        }
        guard.insert(key, Arc::clone(&arc));
        Ok(arc)
    }
}

fn cancelled_error(bytes_written: u64) -> DirectTransferError {
    DirectTransferError {
        code: "CANCELLED".to_owned(),
        reason_zh: "下载已取消，已保留断点文件以支持续传。".to_owned(),
        retryable: true,
        cancelled: true,
        paused: false,
        http_status: None,
        bytes_written,
    }
}

fn paused_error(bytes_written: u64) -> DirectTransferError {
    DirectTransferError {
        code: "PAUSED".to_owned(),
        reason_zh: "下载已暂停，已保留断点文件以支持续传。".to_owned(),
        retryable: true,
        cancelled: false,
        paused: true,
        http_status: None,
        bytes_written,
    }
}

fn validate_initial_url(
    raw: &str,
    allow_loopback: bool,
    host_allowlist: Option<&(dyn Fn(&Url) -> bool + Send + Sync)>,
) -> Result<Url, DirectTransferError> {
    let url = Url::parse(raw.trim()).map_err(|e| DirectTransferError {
        code: "INVALID_URL".to_owned(),
        reason_zh: format!("下载地址无效 ({e})"),
        retryable: false,
        cancelled: false,
        paused: false,
        http_status: None,
        bytes_written: 0,
    })?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(DirectTransferError {
            code: "INVALID_URL".to_owned(),
            reason_zh: "仅支持 http/https 下载地址".to_owned(),
            retryable: false,
            cancelled: false,
            paused: false,
            http_status: None,
            bytes_written: 0,
        });
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(DirectTransferError {
            code: "SSRF_REJECTED_URL".to_owned(),
            reason_zh: "拒绝包含内嵌凭据的下载地址".to_owned(),
            retryable: false,
            cancelled: false,
            paused: false,
            http_status: None,
            bytes_written: 0,
        });
    }
    if is_loopback_url(&url) {
        if !allow_loopback {
            return Err(DirectTransferError {
                code: "SSRF_REJECTED_URL".to_owned(),
                reason_zh: "拒绝访问本地回环地址".to_owned(),
                retryable: false,
                cancelled: false,
                paused: false,
                http_status: None,
                bytes_written: 0,
            });
        }
        return Ok(url);
    }
    if url.scheme() != "https"
        || url.port_or_known_default() != Some(443)
        || is_disallowed_non_public_host(&url)
    {
        return Err(DirectTransferError {
            code: "SSRF_REJECTED_URL".to_owned(),
            reason_zh: "下载地址未通过安全域名与 HTTPS 校验".to_owned(),
            retryable: false,
            cancelled: false,
            paused: false,
            http_status: None,
            bytes_written: 0,
        });
    }
    let allowed = match host_allowlist {
        Some(custom) => custom(&url),
        None => is_public_initial_host_allowed(&url),
    };
    if !allowed {
        return Err(DirectTransferError {
            code: "SSRF_REJECTED_URL".to_owned(),
            reason_zh: "下载地址域名不在允许的安全白名单内".to_owned(),
            retryable: false,
            cancelled: false,
            paused: false,
            http_status: None,
            bytes_written: 0,
        });
    }
    Ok(url)
}

fn ensure_not_symlink(path: &Path, msg: &str) -> Result<(), DirectTransferError> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            return Err(DirectTransferError {
                code: "SYMLINK_REJECTED".to_owned(),
                reason_zh: msg.to_owned(),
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

fn verify_parent_dir_nofollow(parent: &Path) -> Result<(), DirectTransferError> {
    ensure_not_symlink(parent, "目标目录为符号链接，拒绝写入")?;
    let meta = fs::metadata(parent).map_err(|e| DirectTransferError {
        code: "INVALID_DESTINATION".to_owned(),
        reason_zh: format!("无法访问目标目录 ({e})"),
        retryable: false,
        cancelled: false,
        paused: false,
        http_status: None,
        bytes_written: 0,
    })?;
    if !meta.is_dir() {
        return Err(DirectTransferError {
            code: "INVALID_DESTINATION".to_owned(),
            reason_zh: "目标父路径不是目录".to_owned(),
            retryable: false,
            cancelled: false,
            paused: false,
            http_status: None,
            bytes_written: 0,
        });
    }
    Ok(())
}

/// Computes the deterministic staging path used by [`DirectTransferFacade::transfer_validated`].
pub fn deterministic_staging_path_for(dest: &Path, task_id: &str, item_id: &str) -> PathBuf {
    deterministic_staging_path(dest, task_id, item_id)
}

fn deterministic_staging_path(dest: &Path, task_id: &str, item_id: &str) -> PathBuf {
    let parent = dest.parent().unwrap_or_else(|| Path::new("."));
    let stem = dest
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("artifact");
    let mut hasher = Sha256::new();
    hasher.update(task_id.as_bytes());
    hasher.update(b"\0");
    hasher.update(item_id.as_bytes());
    hasher.update(b"\0");
    hasher.update(dest.to_string_lossy().as_bytes());
    let digest = hasher.finalize();
    let tag: String = digest.iter().take(4).map(|b| format!("{b:02x}")).collect();
    parent.join(format!(".{stem}.{tag}.eostage-stage"))
}

fn sha256_sidecar_path(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".sha256");
    PathBuf::from(os)
}

fn cleanup_sha256_sidecar(path: &Path) {
    let sidecar = sha256_sidecar_path(path);
    let _ = fs::remove_file(&sidecar);
    let mut tmp_os = sidecar.into_os_string();
    tmp_os.push(".tmp");
    let _ = fs::remove_file(PathBuf::from(tmp_os));
}

/// Removes a staging/destination target together with its `.sha256` sidecar,
/// `.part`, `.part.meta.json`, and any non-sparse `.part.seg-*` fragment files.
pub fn cleanup_staging_artifacts(staging: &Path) {
    cleanup_staging_and_part(staging);
}

fn active_ssd_staging_dirs() -> Vec<PathBuf> {
    let prefs = crate::transfer_engine_prefs::active_transfer_engine_prefs();
    let mut staging_dirs = Vec::new();
    if let Some(configured) = prefs.staging_dir_path() {
        staging_dirs.push(configured);
    }
    if let Some(default_dir) = crate::transfer_engine_prefs::active_default_ssd_staging_dir() {
        if !staging_dirs.iter().any(|existing| existing == &default_dir) {
            staging_dirs.push(default_dir);
        }
    }
    staging_dirs
}

fn rebind_part_meta_for_verified_resign(destination: &Path, old_url: &Url, new_url: &Url) {
    let old_canonical = crate::file_core::canonical_part_url_sha256(old_url.as_str());
    let new_canonical = crate::file_core::canonical_part_url_sha256(new_url.as_str());
    if old_canonical == new_canonical {
        return;
    }
    let old_raw = crate::file_core::part_url_sha256(old_url.as_str());
    let mut targets = vec![destination.to_path_buf()];
    for staging_dir in active_ssd_staging_dirs() {
        let staged = crate::file_core::staging_target_path(&staging_dir, destination);
        if staged != destination {
            targets.push(staged);
        }
    }
    for target in targets {
        if let Some(mut meta) = PartMetaCheckpoint::load(&target) {
            let has_strong_etag = meta
                .etag
                .as_deref()
                .is_some_and(crate::resolved_part_checkpoint::strong_etag);
            if has_strong_etag && (meta.url_sha256 == old_canonical || meta.url_sha256 == old_raw) {
                meta.url_sha256 = new_canonical.clone();
                let _ = meta.save(&target);
            }
        }
    }
}

fn cleanup_part_artifacts_at(destination: &Path) {
    let _ = fs::remove_file(part_path(destination));
    cleanup_segment_temp_files(destination);
    PartMetaCheckpoint::clear(destination);
}

/// Removes only partial/checkpoint artifacts (`.part`, `.part.meta.json`, `.part.seg-*`)
/// for `destination` and any configured/Auto-SSD staging target for `destination`,
/// without deleting an already-promoted destination file.
pub fn cleanup_part_artifacts(destination: &Path) {
    cleanup_part_artifacts_at(destination);
    for staging_dir in active_ssd_staging_dirs() {
        let staged = crate::file_core::staging_target_path(&staging_dir, destination);
        if staged != destination {
            cleanup_part_artifacts_at(&staged);
        }
    }
}

fn cleanup_staging_and_part(staging: &Path) {
    let _ = fs::remove_file(staging);
    cleanup_sha256_sidecar(staging);
    cleanup_part_artifacts(staging);
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn unique_promote_backup_path(dest: &Path) -> PathBuf {
    static BACKUP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let seq = BACKUP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let pid = std::process::id();
    let parent = dest.parent().unwrap_or_else(|| Path::new("."));
    let name = dest
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .unwrap_or("artifact");
    parent.join(format!(".{name}.eostage-promote-bak.{pid}.{seq}"))
}

/// Atomically replaces an existing `dest` with `staging` using a sibling backup
/// path and rolls back `backup -> dest` if moving `staging -> dest` fails.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn replace_existing_via_backup(staging: &Path, dest: &Path) -> Result<(), std::io::Error> {
    let backup = unique_promote_backup_path(dest);
    fs::rename(dest, &backup)?;
    match fs::rename(staging, dest) {
        Ok(()) => {
            let _ = fs::remove_file(&backup);
            Ok(())
        }
        Err(rename_err) => {
            let _ = fs::rename(&backup, dest);
            Err(rename_err)
        }
    }
}

fn atomic_promote_verified(staging: &Path, dest: &Path) -> Result<(), DirectTransferError> {
    ensure_not_symlink(staging, "暂存文件被替换为符号链接，拒绝提交")?;
    ensure_not_symlink(dest, "目标路径被替换为符号链接，拒绝覆盖")?;
    if let Err(err) = fs::rename(staging, dest) {
        // Windows rename may fail when destination already exists; fall back via
        // backup-rename + rollback so an existing destination is never destroyed
        // if promoting `staging` fails (e.g. EXDEV or transient AV lock).
        #[cfg(windows)]
        {
            if dest.exists() && replace_existing_via_backup(staging, dest).is_ok() {
                cleanup_sha256_sidecar(staging);
                return Ok(());
            }
        }
        return Err(DirectTransferError {
            code: "PROMOTE_FAILED".to_owned(),
            reason_zh: format!("原子替换目标文件失败 ({err})"),
            retryable: false,
            cancelled: false,
            paused: false,
            http_status: None,
            bytes_written: 0,
        });
    }
    cleanup_sha256_sidecar(staging);
    #[cfg(unix)]
    if let Some(parent) = dest.parent().filter(|p| !p.as_os_str().is_empty()) {
        if let Ok(dir) = fs::File::open(parent) {
            let _ = dir.sync_all();
        }
    }
    Ok(())
}

fn extract_http_status(code: &str, reason: &str) -> Option<u16> {
    if let Some(pos) = reason.find("status=") {
        let digits: String = reason[pos + 7..]
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        if let Ok(status) = digits.parse::<u16>() {
            if (100..=599).contains(&status) {
                return Some(status);
            }
        }
    }
    if let Some(pos) = reason.find("HTTP ") {
        let digits: String = reason[pos + 5..]
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        if let Ok(status) = digits.parse::<u16>() {
            if (100..=599).contains(&status) {
                return Some(status);
            }
        }
    }
    if code == "DL004" {
        return Some(401);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    fn sha256_hex(bytes: &[u8]) -> String {
        let digest = Sha256::digest(bytes);
        let mut out = String::with_capacity(64);
        for b in digest {
            use std::fmt::Write as _;
            let _ = write!(out, "{b:02x}");
        }
        out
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
                let n = stream.read(&mut req_buf).unwrap_or(0);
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

    #[test]
    fn enter_verifying_propagates_progress_with_zero_bps_and_flushes_pending_delta() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let tmp = std::env::temp_dir().join(format!(
            "eostage_direct_transfer_ev_{}_{nonce}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).expect("create temp dir");

        let payload = vec![0x42u8; 16 * 1024];
        let addr = spawn_sequence_http_server(vec![payload.clone()]);
        let dest = tmp.join("scene.bin");
        let req = DirectTransferRequest::new(
            "task-ev",
            "item-ev",
            format!("http://{addr}/scene.bin"),
            dest.clone(),
        )
        .with_expected_size(Some(payload.len() as u64))
        .with_allow_loopback(true);

        let mut events = Vec::<DirectTransferProgress>::new();
        let facade = DirectTransferFacade::new();
        let res = facade
            .transfer_validated(
                &req,
                &TransferAuth::None,
                &|| false,
                &|| false,
                &mut |p| events.push(p),
                |_| Ok(()),
            )
            .expect("transfer must succeed");

        assert_eq!(res.bytes_written, payload.len() as u64);
        let ev_idx = events
            .iter()
            .position(|p| p.entering_verifying)
            .expect("expected entering_verifying progress event");
        let ev = &events[ev_idx];
        assert_eq!(ev.bytes_per_second, 0.0);
        assert!(!ev.stalled);
        assert_eq!(ev.bytes_completed, payload.len() as u64);
        assert_eq!(ev.total_bytes, Some(payload.len() as u64));
        assert_eq!(
            ev_idx,
            events.len() - 1,
            "pending delta must be flushed inside EnterVerifying without a trailing positive-bps event"
        );
        let total_delta: u64 = events.iter().map(|p| p.delta_bytes).sum();
        assert_eq!(total_delta, payload.len() as u64);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn enter_verifying_followed_by_checksum_mismatch_retry_emits_body_started_and_recovers() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let tmp = std::env::temp_dir().join(format!(
            "eostage_direct_transfer_ev_retry_{}_{nonce}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).expect("create temp dir");

        let corrupt_payload = vec![0x11u8; 8192];
        let valid_payload = vec![0x22u8; 8192];
        let valid_sha = sha256_hex(&valid_payload);
        let addr = spawn_sequence_http_server(vec![corrupt_payload, valid_payload.clone()]);
        let dest = tmp.join("retry.bin");
        let req = DirectTransferRequest::new(
            "task-ev-retry",
            "item-ev-retry",
            format!("http://{addr}/retry.bin"),
            dest.clone(),
        )
        .with_expected_size(Some(valid_payload.len() as u64))
        .with_checksum(Some(
            ExpectedChecksum::new("sha256", &valid_sha).expect("valid sha256"),
        ))
        .with_allow_loopback(true)
        .with_options(Some(TransferOptions {
            max_attempts: 2,
            backoff: Duration::from_millis(10),
            timeout: Duration::from_secs(30),
            chunk_size: 1024 * 1024,
            max_accepted_polls: 1,
            accepted_poll_timeout: Duration::from_secs(5),
        }));

        let mut events = Vec::<DirectTransferProgress>::new();
        let facade = DirectTransferFacade::new();
        let res = facade
            .transfer_to_dest(&req, &TransferAuth::None, &|| false, &|| false, &mut |p| {
                events.push(p)
            })
            .expect("second attempt with valid checksum must succeed");

        assert_eq!(res.bytes_written, valid_payload.len() as u64);
        let verifying_indices: Vec<usize> = events
            .iter()
            .enumerate()
            .filter_map(|(idx, p)| p.entering_verifying.then_some(idx))
            .collect();
        assert_eq!(
            verifying_indices.len(),
            2,
            "expected EnterVerifying on both attempt 1 and attempt 2: {events:?}"
        );
        let retry_slice = &events[verifying_indices[0] + 1..verifying_indices[1]];
        let prep_idx = retry_slice
            .iter()
            .position(|p| p.preparing_retry && p.attempt >= 2)
            .expect("expected preparing_retry event before retry attempt body starts");
        let body_idx = retry_slice
            .iter()
            .position(|p| !p.entering_verifying && !p.preparing_retry && p.attempt >= 2)
            .expect("expected non-verifying retry progress after preparing_retry");
        assert!(
            prep_idx < body_idx,
            "preparing_retry must fire strictly before retry BodyStarted/Progress: {events:?}"
        );
        assert_eq!(
            verifying_indices[1],
            events.len() - 1,
            "no trailing progress event after final EnterVerifying"
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn preparing_retry_flushes_throttled_pending_delta_on_truncated_stream() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let tmp = std::env::temp_dir().join(format!(
            "eostage_direct_transfer_trunc_retry_{}_{nonce}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).expect("create temp dir");

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback server");
        let addr = listener.local_addr().expect("local addr");
        let (first_chunk_tx, first_chunk_rx) = std::sync::mpsc::channel::<()>();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept truncated request");
            let mut req_buf = [0u8; 1024];
            let _ = stream.read(&mut req_buf);
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 16\r\nConnection: close\r\n\r\n");
            let _ = stream.write_all(b"II*");
            let _ = stream.flush();
            first_chunk_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("client must report initial 3-byte chunk");
            let _ = stream.write_all(b"\0\0\0\0\0");
            let _ = stream.flush();
        });

        let dest = tmp.join("truncated.tif");
        let req = DirectTransferRequest::new(
            "task-trunc",
            "item-trunc",
            format!("http://{addr}/truncated.tif"),
            dest,
        )
        .with_allow_loopback(true)
        .with_options(Some(TransferOptions {
            max_attempts: 2,
            backoff: Duration::from_millis(10),
            timeout: Duration::from_secs(30),
            chunk_size: 1024 * 1024,
            max_accepted_polls: 1,
            accepted_poll_timeout: Duration::from_secs(5),
        }));

        let mut events = Vec::<DirectTransferProgress>::new();
        let mut notified_first_chunk = false;
        let facade = DirectTransferFacade::new();
        let result =
            facade.transfer_to_dest(&req, &TransferAuth::None, &|| false, &|| false, &mut |p| {
                if !notified_first_chunk && p.delta_bytes == 3 {
                    notified_first_chunk = true;
                    let _ = first_chunk_tx.send(());
                }
                events.push(p);
            });
        server.join().expect("server thread must exit cleanly");

        assert!(result.is_err(), "truncated single-shot server must fail");
        let prep_retry = events
            .iter()
            .find(|p| p.preparing_retry && p.attempt >= 2)
            .expect("expected preparing_retry event before retry attempt");
        assert_eq!(prep_retry.bytes_completed, 8);
        let total_delta: u64 = events.iter().map(|p| p.delta_bytes).sum();
        assert_eq!(
            total_delta, 8,
            "throttled bytes received before truncation must be flushed on PreparingRetry: {events:?}"
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn cleanup_part_artifacts_removes_configured_auto_ssd_staging_parts() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let tmp = std::env::temp_dir().join(format!(
            "eostage_cleanup_ssd_staging_{}_{nonce}",
            std::process::id()
        ));
        let staging_dir = tmp.join("ssd_staging");
        let output_dir = tmp.join("external_drive");
        fs::create_dir_all(&staging_dir).unwrap();
        fs::create_dir_all(&output_dir).unwrap();

        let dest = output_dir.join("scene.zip");
        fs::write(&dest, b"already-promoted-if-present").unwrap();

        let prev_default = crate::transfer_engine_prefs::active_default_ssd_staging_dir();
        crate::transfer_engine_prefs::set_active_default_ssd_staging_dir(Some(staging_dir.clone()));

        let staged = crate::file_core::staging_target_path(&staging_dir, &dest);
        fs::create_dir_all(staged.parent().unwrap()).unwrap();
        let staged_part = part_path(&staged);
        let staged_meta = crate::file_core::part_meta_path(&staged);
        let staged_seg = crate::file_core::segment_temp_part_path(&staged, 0);
        fs::write(&staged_part, b"partial-staged-bytes").unwrap();
        fs::write(&staged_meta, b"{}").unwrap();
        fs::write(&staged_seg, b"seg0").unwrap();

        cleanup_part_artifacts(&dest);

        crate::transfer_engine_prefs::set_active_default_ssd_staging_dir(prev_default);

        assert!(!staged_part.exists(), "staged .part must be removed");
        assert!(
            !staged_meta.exists(),
            "staged .part.meta.json must be removed"
        );
        assert!(!staged_seg.exists(), "staged .part.seg-0 must be removed");
        assert!(
            dest.exists(),
            "promoted destination file must stay untouched"
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn replace_existing_via_backup_preserves_destination_on_failed_rename_and_swaps_on_success() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let tmp = std::env::temp_dir().join(format!(
            "eostage_promote_backup_rollback_{}_{nonce}",
            std::process::id()
        ));
        fs::create_dir_all(&tmp).unwrap();

        let dest = tmp.join("product.tif");
        fs::write(&dest, b"existing-good-product").unwrap();

        // When promoting a missing/failing staging file, backup must roll back dest intact.
        let missing_staging = tmp.join(".missing.eostage-stage");
        assert!(replace_existing_via_backup(&missing_staging, &dest).is_err());
        assert_eq!(
            fs::read(&dest).unwrap(),
            b"existing-good-product",
            "existing destination must be restored intact on failed promote"
        );
        let leftover_backups: Vec<_> = fs::read_dir(&tmp)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .contains("eostage-promote-bak")
            })
            .collect();
        assert!(
            leftover_backups.is_empty(),
            "rollback must leave no backup files"
        );

        // When staging exists, backup swap promotes cleanly and removes the backup.
        let staging = tmp.join(".verified.eostage-stage");
        fs::write(&staging, b"new-verified-product").unwrap();
        replace_existing_via_backup(&staging, &dest).expect("backup swap should succeed");
        assert_eq!(fs::read(&dest).unwrap(), b"new-verified-product");
        assert!(!staging.exists());
        let leftover_backups_after: Vec<_> = fs::read_dir(&tmp)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .contains("eostage-promote-bak")
            })
            .collect();
        assert!(leftover_backups_after.is_empty());

        let _ = fs::remove_dir_all(&tmp);
    }
}
