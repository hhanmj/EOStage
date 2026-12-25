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

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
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
    HttpTransfer, TransferAuth, TransferOptions, TransferRequest, TransferUpdate,
};
use crate::presigned_cache::PresignedUrlCache;
use crate::redirect_policy::{default_redirect_target_allowed, is_loopback_url};
use crate::transfer_tuning::{
    global_host_concurrency_tracker, BandwidthLimiter, DomainProfile, HostConcurrencyTracker,
};
use crate::ExpectedChecksum;

/// Live progress snapshot emitted by [`DirectTransferFacade`].
#[derive(Clone, Debug)]
pub struct DirectTransferProgress {
    pub bytes_completed: u64,
    pub total_bytes: Option<u64>,
    pub bytes_per_second: f64,
    pub attempt: u32,
    pub disk_staging_mode: DiskStagingMode,
    pub domain_profile: DomainProfile,
    pub stalled: bool,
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
#[derive(Clone, Debug)]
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
}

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

        let parsed_url = validate_initial_url(&req.url, req.allow_loopback)?;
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
        if let Some(threshold) = req.segment_threshold_bytes {
            engine = engine.with_segment_threshold_bytes(threshold);
        }
        if let Some(ref limiter) = self.bandwidth_limiter {
            engine = engine.with_bandwidth_limiter(Arc::clone(limiter));
        }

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
            );

            // Prevent cross-host redirect reuse of an explicitly stale URL on retry.
            transfer_req.destination = transfer_dest.clone();

            let mut last_report = Instant::now();
            let mut window_started = Instant::now();
            let mut window_bytes = 0u64;
            let mut prev_bytes = 0u64;
            let mut ema_bps = 0.0_f64;
            let mut reported_once = false;
            let engine_ref = &engine;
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
                        window_bytes = 0;
                        window_started = Instant::now();
                        progress(DirectTransferProgress {
                            bytes_completed,
                            total_bytes: req.expected_size,
                            bytes_per_second: 0.0,
                            attempt,
                            disk_staging_mode: engine_ref.last_disk_staging_mode(),
                            domain_profile,
                            stalled: false,
                        });
                    }
                    TransferUpdate::Progress(p) => {
                        let delta = p.bytes_completed.saturating_sub(prev_bytes);
                        prev_bytes = p.bytes_completed;
                        window_bytes = window_bytes.saturating_add(delta);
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
                                total_bytes: p.total_bytes.or(req.expected_size),
                                bytes_per_second: ema_bps,
                                attempt: p.attempt,
                                disk_staging_mode: engine_ref.last_disk_staging_mode(),
                                domain_profile,
                                stalled: false,
                            });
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
                            total_bytes: req.expected_size,
                            bytes_per_second: 0.0,
                            attempt,
                            disk_staging_mode: engine_ref.last_disk_staging_mode(),
                            domain_profile,
                            stalled: true,
                        });
                    }
                    TransferUpdate::BodyStopped { .. } | TransferUpdate::StallReconnect { .. } => {}
                },
            );

            if matches!(res.outcome, DownloadOutcome::Failed) {
                let is_auth_rej = res
                    .failure
                    .as_ref()
                    .is_some_and(|f| f.code == "DL004" || f.reason_zh.contains("status=403"));
                if is_auth_rej {
                    if let Some(resign_fn) = resign_slot.take() {
                        if let Ok(new_url_str) = resign_fn() {
                            if let Ok(new_url) =
                                validate_initial_url(&new_url_str, req.allow_loopback)
                            {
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
        let segmented = engine.segmented_transfers_count() > 0;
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

fn validate_initial_url(raw: &str, allow_loopback: bool) -> Result<Url, DirectTransferError> {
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
    if url.scheme() != "https" || !default_redirect_target_allowed(&url, &url) {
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

fn cleanup_staging_and_part(staging: &Path) {
    let _ = fs::remove_file(staging);
    let _ = fs::remove_file(part_path(staging));
    cleanup_segment_temp_files(staging);
    PartMetaCheckpoint::clear(staging);
}

fn atomic_promote_verified(staging: &Path, dest: &Path) -> Result<(), DirectTransferError> {
    ensure_not_symlink(staging, "暂存文件被替换为符号链接，拒绝提交")?;
    ensure_not_symlink(dest, "目标路径被替换为符号链接，拒绝覆盖")?;
    if let Err(err) = fs::rename(staging, dest) {
        // Windows rename may fail when destination already exists; fall back safely.
        #[cfg(windows)]
        {
            if dest.exists() {
                let _ = fs::remove_file(dest);
                if fs::rename(staging, dest).is_ok() {
                    return Ok(());
                }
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
    #[cfg(unix)]
    if let Some(parent) = dest.parent().filter(|p| !p.as_os_str().is_empty()) {
        if let Ok(dir) = fs::File::open(parent) {
            let _ = dir.sync_all();
        }
    }
    Ok(())
}

fn extract_http_status(code: &str, reason: &str) -> Option<u16> {
    if code == "DL004" {
        return Some(401);
    }
    if let Some(pos) = reason.find("status=") {
        let digits: String = reason[pos + 7..]
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        if let Ok(status) = digits.parse::<u16>() {
            return Some(status);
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
    None
}
