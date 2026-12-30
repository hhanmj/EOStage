use std::collections::VecDeque;
use std::fmt;
use std::fs;
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use insar_core::{
    sanitize_external_error_message, AssetRole, DownloadFailure, DownloadOutcome, ProxyPolicy,
};
use quick_xml::events::Event;
use quick_xml::Reader;
use reqwest::blocking::{Client, RequestBuilder, Response};
use reqwest::cookie::{CookieStore, Jar};
use reqwest::header::{
    ACCEPT_ENCODING, ACCEPT_RANGES, CONTENT_RANGE, ETAG, IF_RANGE, LAST_MODIFIED, LOCATION, RANGE,
    RETRY_AFTER, WWW_AUTHENTICATE,
};
use reqwest::redirect::Policy;
use reqwest::{StatusCode, Url};
use thiserror::Error;
use zeroize::Zeroizing;

use crate::asset_resolver::{
    asf_extractor_signed_object_diagnostic, try_acquire_bhoonidhi_download_slot,
    BhoonidhiDownloadProbeError,
};
use crate::checksum::{ChecksumAccumulator, Sha256Accumulator};
use crate::disk_guard::{default_free_space_probe, FreeSpaceProbe};
use crate::file_core::{
    all_non_sparse_segments_present, canonical_part_url_sha256, check_ssd_staging_space,
    cleanup_segment_temp_files, file_mtime_tuple, finalize_part_cancellable,
    finalize_part_with_sha256_cancellable, is_slow_target_volume,
    merge_segment_temp_files_sequential, nearest_existing_ancestor, open_checked_download_read,
    open_part_preallocated_for_segmented_with_caps, open_segment_temp_file_nofollow,
    part_completed_bytes, part_url_sha256, probe_volume_capabilities,
    promote_staged_part_to_destination, read_exact_at, required_ssd_staging_bytes,
    save_part_meta_checkpoint_with_verification, segment_temp_part_path, staging_target_path,
    write_all_at, DiskStagingMode, FilesystemKind, PartMetaCheckpoint, PartVerificationContext,
    SegmentProgressEntry, VolumeCapabilities, EXFAT_STAGING_HEADROOM_FLOOR_BYTES,
};
use crate::hdf5_range_transfer::parse_canonical_http_date;
use crate::presigned_cache::{
    is_third_party_object_storage_host, should_strip_credentials_on_redirect, PresignedCacheKey,
    PresignedUrlCache, ResignResolveResult, ResignWaveOutcome,
};
use crate::segment_planner::{
    accept_ranges_supports_bytes, parse_content_range, parse_entity_tag,
    partition_half_open_ranges, plan_segments, validate_probe_response, validate_segment_response,
    EntityTag, FrozenChecksumAlgorithm, FrozenChecksumEvidence, LastModified, MaximumSegmentPolicy,
    RangeCapability, RemoteLength, SegmentLevel, SegmentPlan, SegmentPlanContext,
    SegmentPlanningDecision, SegmentPlanningInput, SegmentRange, SegmentResponseDecision,
    SegmentResponseEvidence, SegmentResponseStatus, StableObjectIdentity,
};
use crate::transfer_engine_prefs::{active_transfer_engine_prefs, normalize_per_file_segments};
use crate::transfer_tuning::{
    global_bandwidth_limiter, global_host_concurrency_tracker, parse_retry_after_or_reset_headers,
    AcquireOutcome, ActiveStreamGuard, BandwidthLimiter, CooldownWaitOutcome,
    DomainConnectionPermit, DomainProfile, DynamicSegmentPool, HostConcurrencyTracker,
    PermitWaitOutcome, RelativeSpeedConfig, RelativeSpeedTracker, DEFAULT_MIN_SPLIT_CHUNK_BYTES,
    DEFAULT_RESUME_OVERLAP_BYTES,
};
use crate::{
    inspect_destination, inspect_destination_verified, inspect_resolved_destination,
    open_part_for_transfer, part_path, transfer_admission::NormalizedOrigin, verify_file_checksum,
    ArtifactValidationError, ArtifactValidationPlan, AuthRefreshPolicyId, ChecksumAlgorithm,
    DownloadFileError, ExpectedChecksum, FilePreparation, RefreshDecision, RemoteValidator,
    ResolvedAsset, ResolvedMethod, ResolvedPartContext,
};

pub type HostAllowlistFn = Arc<dyn Fn(&Url) -> bool + Send + Sync>;

#[derive(Clone)]
pub struct TransferRequest {
    pub task_id: String,
    pub item_id: String,
    url: Url,
    pub destination: PathBuf,
    pub expected_size: Option<u64>,
    /// Provider (CMR UMM-G) checksum the completed file must verify against.
    pub checksum: Option<ExpectedChecksum>,
    /// When set, a recovered `.part` is only resumed or promoted after its
    /// recorded sidecar context verifies (see `inspect_destination_verified`).
    pub strict_part_context: bool,
    /// Optional hard upper bound on response/transferred bytes. When exceeded
    /// (via `Content-Length`, `Content-Range`, or streamed byte count), the
    /// transfer aborts cleanly with `PAYLOAD_TOO_LARGE` and removes `.part`.
    pub max_bytes: Option<u64>,
    /// When `expected_size` is unknown, issue a single `Range: bytes=0-0` probe
    /// to discover the authoritative remote size and unlock segmented Range
    /// delivery when the server supports `206 Partial Content`.
    pub probe_unknown_size_for_segmented: bool,
    /// Optional per-request URL allowlist enforced on the initial request and
    /// redirect hops when `redirect_host_allowlist` is unset.
    pub host_allowlist: Option<HostAllowlistFn>,
    /// Optional redirect-hop-only URL allowlist (e.g., permitting signed
    /// `*.cloudfront.net` redirects from a trusted Earthdata/ASF origin while
    /// keeping Hop 0 restricted to `host_allowlist`).
    pub redirect_host_allowlist: Option<HostAllowlistFn>,
}

#[derive(Clone, Debug)]
pub struct BurstAuthEndpoints {
    token_url: Url,
    authorize_url: Url,
    cookie_scope_url: Url,
}

impl BurstAuthEndpoints {
    pub fn new(
        token_url: impl AsRef<str>,
        authorize_url: impl AsRef<str>,
        cookie_scope_url: impl AsRef<str>,
    ) -> Result<Self, TransferRequestError> {
        let parse = |value: &str| {
            let url = Url::parse(value).map_err(|_| TransferRequestError::InvalidUrl)?;
            if !matches!(url.scheme(), "http" | "https") {
                return Err(TransferRequestError::InvalidUrl);
            }
            Ok(url)
        };
        Ok(Self {
            token_url: parse(token_url.as_ref())?,
            authorize_url: parse(authorize_url.as_ref())?,
            cookie_scope_url: parse(cookie_scope_url.as_ref())?,
        })
    }

    pub fn official() -> Self {
        Self::new(
            EARTHDATA_TOKEN_ENDPOINT,
            EARTHDATA_SESSION_ENDPOINT,
            EARTHDATA_SESSION_COOKIE_SCOPE,
        )
        .expect("official Burst authentication endpoints are valid")
    }
}

#[derive(Debug, Error)]
pub enum BurstSessionError {
    #[error("Sentinel-1 Burst requires an Earthdata account session cookie")]
    CookieRequired,
    #[error("Earthdata rejected the Burst account session")]
    CredentialRejected,
    #[error("Earthdata Burst session could not be established")]
    Remote,
}

impl BurstSessionError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::CookieRequired => "ASF_BURST_COOKIE_REQUIRED",
            Self::CredentialRejected => "DL004",
            Self::Remote => "DL005",
        }
    }

    pub fn reason_zh(&self) -> &'static str {
        match self {
            Self::CookieRequired => {
                "Sentinel-1 Burst 下载需要账号密码或 .netrc 建立 asf-urs Cookie；仅 Token 不可用。"
            }
            Self::CredentialRejected => "Earthdata 拒绝了账号会话，请检查账号密码或 .netrc。",
            Self::Remote => "暂时无法建立 Earthdata Burst 下载会话，请稍后重试。",
        }
    }
}

pub enum TransferAuth {
    None,
    Bearer(SecretString),
    Basic {
        username: SecretString,
        password: SecretString,
    },
}

/// Secret-free result of an explicit, non-mutating Earthdata credential check.
/// Basic credentials are verified against EDL's read-only token-list endpoint.
/// Bearer tokens remain ReachableUnverified because the documented renew
/// endpoint invalidates the submitted token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EarthdataAuthProbeOutcome {
    Valid,
    Invalid,
    ReachableUnverified,
    Unavailable,
}

pub struct SecretString(Zeroizing<String>);

impl fmt::Debug for SecretString {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("[REDACTED]")
    }
}

impl SecretString {
    pub(crate) fn new(value: String) -> Self {
        Self(Zeroizing::new(value))
    }

    fn expose(&self) -> &str {
        self.0.as_str()
    }
}

/// Read the bearer value out of a `TransferAuth::Bearer` credential for
/// authenticated metadata search of restricted collections. Crate-private
/// secret discipline stays intact: only this crate's reviewed call sites may
/// use it, and the value must never be persisted or logged.
pub(crate) fn expose_transfer_auth_bearer(token: &SecretString) -> String {
    token.expose().trim().to_owned()
}

impl TransferAuth {
    /// Apply this credential to one reqwest blocking request builder. The
    /// secret values never cross into a log, a Store, or a URL; callers must
    /// not persist the returned builder. This exists for the native DEM tile
    /// path, which reuses the shared Earthdata credential on its own client.
    pub fn apply_to_blocking_request(
        &self,
        builder: reqwest::blocking::RequestBuilder,
    ) -> reqwest::blocking::RequestBuilder {
        match self {
            Self::None => builder,
            Self::Bearer(token) => builder.bearer_auth(token.expose()),
            Self::Basic { username, password } => {
                builder.basic_auth(username.expose(), Some(password.expose()))
            }
        }
    }
}

impl fmt::Debug for TransferAuth {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match self {
            Self::None => "none",
            Self::Bearer(_) => "bearer",
            Self::Basic { .. } => "basic",
        };
        formatter
            .debug_struct("TransferAuth")
            .field("kind", &kind)
            .field("secret", &"[REDACTED]")
            .finish()
    }
}

impl TransferAuth {
    pub fn bearer(token: impl Into<String>) -> Result<Self, TransferRequestError> {
        let token = token.into();
        if token.trim().is_empty() {
            return Err(TransferRequestError::InvalidIdentity);
        }
        Ok(Self::Bearer(SecretString::new(token)))
    }

    pub fn basic(
        username: impl Into<String>,
        password: impl Into<String>,
    ) -> Result<Self, TransferRequestError> {
        let username = username.into();
        let password = password.into();
        if username.trim().is_empty() || password.is_empty() {
            return Err(TransferRequestError::InvalidIdentity);
        }
        Ok(Self::Basic {
            username: SecretString::new(username),
            password: SecretString::new(password),
        })
    }

    pub(crate) fn shadow_auth_kind(&self) -> crate::ShadowAuthKind {
        match self {
            Self::None => crate::ShadowAuthKind::None,
            Self::Bearer(_) => crate::ShadowAuthKind::EarthdataBearer,
            Self::Basic { .. } => crate::ShadowAuthKind::EarthdataBasic,
        }
    }

    pub(crate) fn credential_fingerprint_sha256(&self) -> String {
        use sha2::{Digest, Sha256};

        let mut hasher = Sha256::new();
        match self {
            Self::None => hasher.update(b"none"),
            Self::Bearer(token) => {
                hasher.update(b"bearer\0");
                hasher.update(token.expose().as_bytes());
            }
            Self::Basic { username, password } => {
                hasher.update(b"basic\0");
                hasher.update(username.expose().as_bytes());
                hasher.update(b"\0");
                hasher.update(password.expose().as_bytes());
            }
        }
        format!("{:x}", hasher.finalize())
    }
}

impl fmt::Debug for TransferRequest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("TransferRequest")
            .field("task_id", &self.task_id)
            .field("item_id", &self.item_id)
            .field("url", &"[REDACTED]")
            .field("destination", &self.destination)
            .field("expected_size", &self.expected_size)
            .finish()
    }
}

#[derive(Debug, Error)]
pub enum TransferRequestError {
    #[error("下载请求标识无效")]
    InvalidIdentity,
    #[error("下载地址无效")]
    InvalidUrl,
    #[error("下载目标路径无效")]
    InvalidDestination,
    #[error("下载器配置无效")]
    InvalidOptions,
    #[error("无法初始化 HTTP 下载器")]
    ClientBuild,
}

impl TransferRequest {
    pub fn new(
        task_id: impl Into<String>,
        item_id: impl Into<String>,
        url: &str,
        destination: PathBuf,
        expected_size: Option<u64>,
    ) -> Result<Self, TransferRequestError> {
        let task_id = task_id.into();
        let item_id = item_id.into();
        if task_id.trim().is_empty() || item_id.trim().is_empty() {
            return Err(TransferRequestError::InvalidIdentity);
        }
        if destination.as_os_str().is_empty() {
            return Err(TransferRequestError::InvalidDestination);
        }
        let url = Url::parse(url).map_err(|_| TransferRequestError::InvalidUrl)?;
        if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
            return Err(TransferRequestError::InvalidUrl);
        }
        Ok(Self {
            task_id,
            item_id,
            url,
            destination,
            expected_size,
            checksum: None,
            strict_part_context: false,
            max_bytes: None,
            probe_unknown_size_for_segmented: false,
            host_allowlist: None,
            redirect_host_allowlist: None,
        })
    }

    /// Attaches the Provider checksum the completed file must verify against.
    pub fn with_checksum(mut self, checksum: Option<ExpectedChecksum>) -> Self {
        self.checksum = checksum;
        self
    }

    /// Requires recovered `.part` sidecar context to verify before resume or
    /// promotion (checksum-verified resumable downloads).
    pub fn with_strict_part_context(mut self, strict: bool) -> Self {
        self.strict_part_context = strict;
        self
    }

    /// Enforces a hard upper bound on response and streamed bytes.
    pub fn with_max_bytes(mut self, max_bytes: Option<u64>) -> Self {
        self.max_bytes = max_bytes;
        self
    }

    /// Enables a `Range: bytes=0-0` discovery probe when `expected_size` is unknown
    /// so direct transfers can use multi-segment Range downloads when supported.
    pub fn with_probe_unknown_size_for_segmented(mut self, probe: bool) -> Self {
        self.probe_unknown_size_for_segmented = probe;
        self
    }

    /// Enforces a custom URL allowlist across the initial request and every redirect hop
    /// (unless [`Self::with_redirect_host_allowlist`] overrides redirect hops).
    pub fn with_host_allowlist(mut self, allowlist: Option<HostAllowlistFn>) -> Self {
        self.host_allowlist = allowlist;
        self
    }

    /// Enforces a separate URL allowlist strictly on redirect hops (`hop > 0`).
    pub fn with_redirect_host_allowlist(mut self, allowlist: Option<HostAllowlistFn>) -> Self {
        self.redirect_host_allowlist = allowlist;
        self
    }

    pub(crate) fn admission_origin(&self) -> Option<NormalizedOrigin> {
        NormalizedOrigin::from_url(&self.url)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct TransferOptions {
    pub max_attempts: u32,
    pub backoff: Duration,
    pub timeout: Duration,
    pub chunk_size: usize,
    pub max_accepted_polls: u32,
    pub accepted_poll_timeout: Duration,
}

impl Default for TransferOptions {
    fn default() -> Self {
        Self {
            max_attempts: 3,
            backoff: Duration::from_secs(2),
            timeout: Duration::from_secs(60),
            chunk_size: 1024 * 1024,
            max_accepted_polls: 60,
            accepted_poll_timeout: Duration::from_secs(30 * 60),
        }
    }
}

pub const MAX_REDIRECT_HOPS: u8 = 10;
#[cfg(feature = "nisar-subset-production")]
pub(crate) const MAX_REQUESTS_PER_TRUSTED_REDIRECT_SEND: u64 = MAX_REDIRECT_HOPS as u64 + 1;

const EARTHDATA_TOKEN_ENDPOINT: &str =
    "https://urs.earthdata.nasa.gov/api/users/find_or_create_token";
const EARTHDATA_REACHABILITY_ENDPOINT: &str = "https://urs.earthdata.nasa.gov/";
const EARTHDATA_SESSION_ENDPOINT: &str = "https://urs.earthdata.nasa.gov/oauth/authorize?splash=false&client_id=BO_n7nTIlMljdvU6kRRB3g&response_type=code&redirect_uri=https://auth.asf.alaska.edu/login";
const EARTHDATA_SESSION_COOKIE_SCOPE: &str = "https://auth.asf.alaska.edu/";
const MAX_EARTHDATA_TOKEN_RESPONSE_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug)]
struct ResolvedEarthdataSessionEndpoints {
    token_url: Url,
    authorize_url: Url,
    cookie_scope_url: Url,
}

impl ResolvedEarthdataSessionEndpoints {
    fn new(
        token_url: &str,
        authorize_url: &str,
        cookie_scope_url: &str,
    ) -> Result<Self, TransferRequestError> {
        let parse = |value: &str| {
            let url = Url::parse(value).map_err(|_| TransferRequestError::InvalidUrl)?;
            if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
                return Err(TransferRequestError::InvalidUrl);
            }
            Ok(url)
        };
        Ok(Self {
            token_url: parse(token_url)?,
            authorize_url: parse(authorize_url)?,
            cookie_scope_url: parse(cookie_scope_url)?,
        })
    }

    fn official() -> Self {
        Self::new(
            EARTHDATA_TOKEN_ENDPOINT,
            EARTHDATA_SESSION_ENDPOINT,
            EARTHDATA_SESSION_COOKIE_SCOPE,
        )
        .expect("fixed Earthdata session endpoints are valid")
    }
}

#[derive(Debug)]
pub struct TransferAttemptLedger {
    max_attempts: u32,
    attempts_used: u32,
}

impl TransferAttemptLedger {
    pub fn new(max_attempts: u32) -> Result<Self, TransferRequestError> {
        if max_attempts == 0 {
            return Err(TransferRequestError::InvalidOptions);
        }
        Ok(Self {
            max_attempts,
            attempts_used: 0,
        })
    }

    pub fn try_claim(&mut self) -> Option<u32> {
        if self.attempts_used >= self.max_attempts {
            return None;
        }
        self.attempts_used += 1;
        Some(self.attempts_used)
    }

    pub const fn attempts_used(&self) -> u32 {
        self.attempts_used
    }

    pub const fn remaining(&self) -> u32 {
        self.max_attempts - self.attempts_used
    }

    /// An attempt that only set a refused partial aside made no progress; the
    /// transfer from zero keeps an attempt of its own. Bounded: a refusal needs
    /// a partial, and the transfer that writes a new one uses a normal attempt.
    fn allow_one_more(&mut self) {
        self.max_attempts = self.max_attempts.saturating_add(1);
    }
}

#[derive(Debug)]
pub struct RedirectBudget {
    hops_remaining: u8,
}

impl Default for RedirectBudget {
    fn default() -> Self {
        Self {
            hops_remaining: MAX_REDIRECT_HOPS,
        }
    }
}

impl RedirectBudget {
    pub fn try_claim(&mut self) -> bool {
        if self.hops_remaining == 0 {
            return false;
        }
        self.hops_remaining -= 1;
        true
    }
}

#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
pub enum AcceptedPollBudgetError {
    #[error("accepted-response poll limit exhausted")]
    PollLimit,
    #[error("accepted-response polling deadline exhausted")]
    Deadline,
}

#[derive(Debug)]
pub struct AcceptedPollBudget {
    polls_remaining: u32,
    deadline: Instant,
}

impl AcceptedPollBudget {
    pub fn new(
        max_polls: u32,
        timeout: Duration,
        started_at: Instant,
    ) -> Result<Self, TransferRequestError> {
        if max_polls == 0 || timeout.is_zero() {
            return Err(TransferRequestError::InvalidOptions);
        }
        let deadline = started_at
            .checked_add(timeout)
            .ok_or(TransferRequestError::InvalidOptions)?;
        Ok(Self {
            polls_remaining: max_polls,
            deadline,
        })
    }

    pub fn try_claim(&mut self, now: Instant) -> Result<(), AcceptedPollBudgetError> {
        if now >= self.deadline {
            return Err(AcceptedPollBudgetError::Deadline);
        }
        if self.polls_remaining == 0 {
            return Err(AcceptedPollBudgetError::PollLimit);
        }
        self.polls_remaining -= 1;
        Ok(())
    }

    fn check_deadline(&self, now: Instant) -> Result<(), AcceptedPollBudgetError> {
        if now >= self.deadline {
            Err(AcceptedPollBudgetError::Deadline)
        } else {
            Ok(())
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TransferProgress {
    pub bytes_completed: u64,
    pub total_bytes: Option<u64>,
    pub attempt: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TransferUpdate {
    BodyStarted {
        attempt: u32,
        bytes_completed: u64,
    },
    Progress(TransferProgress),
    BodyStopped {
        attempt: u32,
    },
    /// Network body bytes are fully received and file handles are closed;
    /// the worker is entering local disk merge / SHA-256 / promote verification.
    EnterVerifying {
        attempt: u32,
    },
    /// Emitted at the start of a retry attempt (`attempt > 1`), strictly BEFORE
    /// any HTTP domain connection permit is acquired or any HTTP request is
    /// built. Callers that released an outer network slot on `EnterVerifying`
    /// must drop any verify slot and reacquire their network slot here so
    /// global lock ordering stays strictly `outer network slot -> HTTP domain permit`.
    PreparingRetry {
        attempt: u32,
    },
    StallReconnect {
        attempt: u32,
    },
    ThroughputStalled {
        attempt: u32,
        bytes_completed: u64,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct TransferResult {
    pub outcome: DownloadOutcome,
    pub bytes_written: u64,
    pub attempt_count: u32,
    pub failure: Option<DownloadFailure>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResponseHostClass {
    Approved,
    Unapproved,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AuthRejection {
    pub status_code: u16,
    pub response_host_class: ResponseHostClass,
    pub refresh_candidate: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ResolvedTransferResult {
    Finished(TransferResult),
    AuthRejected(AuthRejection),
}

use crate::resolved_part_checkpoint::{checkpoint_diagnostic, PartCheckpoint};

#[derive(Debug)]
pub struct ResolvedTransferSession {
    attempt_ledger: TransferAttemptLedger,
    prior_response_validator: Option<RemoteValidator>,
    part_predates_execution: Option<bool>,
    force_restart: bool,
    required_resume_offset: Option<u64>,
    identity: Option<ResolvedSessionIdentity>,
    attestation_identity: Arc<()>,
    recovery_identity: Option<String>,
    recovered_checkpoint: Option<PartCheckpoint>,
    checkpoint_checked: bool,
    speed_collapse: crate::stream_health::SpeedCollapseWatchdog,
}

#[derive(Debug, PartialEq, Eq)]
struct ResolvedSessionIdentity {
    task_id: String,
    item_id: String,
    destination: PathBuf,
    expected_size: Option<u64>,
    expected_checksum: Option<(String, String)>,
}

impl ResolvedTransferSession {
    pub fn new(max_attempts: u32) -> Result<Self, TransferRequestError> {
        Ok(Self {
            attempt_ledger: TransferAttemptLedger::new(max_attempts)?,
            prior_response_validator: None,
            part_predates_execution: None,
            force_restart: false,
            required_resume_offset: None,
            identity: None,
            attestation_identity: Arc::new(()),
            recovery_identity: None,
            recovered_checkpoint: None,
            checkpoint_checked: false,
            speed_collapse: crate::stream_health::SpeedCollapseWatchdog::new(Default::default()),
        })
    }

    pub(crate) fn set_recovery_identity(&mut self, identity: String) {
        self.recovery_identity = Some(identity);
    }

    pub const fn attempts_used(&self) -> u32 {
        self.attempt_ledger.attempts_used()
    }

    pub const fn attempts_remaining(&self) -> u32 {
        self.attempt_ledger.remaining()
    }

    pub(crate) fn attestation_identity(&self) -> Arc<()> {
        Arc::clone(&self.attestation_identity)
    }

    pub(crate) fn matches_attestation_identity(&self, identity: &Arc<()>) -> bool {
        Arc::ptr_eq(&self.attestation_identity, identity)
    }

    pub fn prior_response_validator(&self) -> Option<&RemoteValidator> {
        self.prior_response_validator.as_ref()
    }

    /// Test-only observation of the durable-evidence binding installed by the
    /// resolver runtime (B13 restart resume). Production never reads it here.
    #[doc(hidden)]
    pub fn recovery_identity(&self) -> Option<&str> {
        self.recovery_identity.as_deref()
    }

    /// Admit an externally checkpointed prefix while holding the destination lease.
    /// Both the old response and current resolved asset must bind the same
    /// validator — a strong ETag, or the Last-Modified plus exact total that
    /// `If-Range` itself accepts — and the exact on-disk prefix is hashed
    /// before admission. Ordinary recovered parts retain their conservative
    /// restart policy.
    #[allow(clippy::too_many_arguments)]
    pub fn resume_verified_part(
        &mut self,
        request: &TransferRequest,
        asset: &ResolvedAsset,
        validator: &RemoteValidator,
        prefix_len: u64,
        prefix_sha256: &str,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<(), DownloadFileError> {
        let invalid = || DownloadFileError::IntegrityMismatch;
        // The asset's expected size wins over the request's: the caller builds
        // the verification asset from the real response (remote total), while
        // the request may carry a frozen advisory size (USGS D806) that can
        // legitimately differ from the real object. For frozen-size routes the
        // two are equal, so this only fixes the remote-authoritative case.
        let expected = asset
            .expected_size()
            .or(request.expected_size)
            .ok_or_else(invalid)?;
        // A strong ETag binds the prefix; without one, a canonical
        // Last-Modified together with the exact total is the only other pair
        // `If-Range` may carry (RFC 9110 §13.1.5).
        let etag_valid = validator
            .etag
            .as_deref()
            .is_some_and(crate::resolved_part_checkpoint::strong_etag);
        let last_modified_valid = validator
            .last_modified
            .as_deref()
            .is_some_and(crate::resolved_part_checkpoint::canonical_http_date);
        let validator_valid =
            (etag_valid || last_modified_valid) && validator.content_length == Some(expected);
        // The current response must carry the same binding validator value.
        // Unrelated optional headers (for example a Last-Modified alongside a
        // matching ETag) must not turn an unchanged object into a rejection.
        let response = asset.remote_validator();
        let binding_matches = if etag_valid {
            response.etag.as_deref() == validator.etag.as_deref()
        } else {
            response.last_modified.as_deref() == validator.last_modified.as_deref()
        };
        // The request's size must match the asset's only when the asset does
        // not hold the remote-response size authority; an advisory request
        // size (USGS D806) may legitimately differ from the real object.
        let size_conflict = !asset.remote_response_size_is_authoritative()
            && request
                .expected_size
                .is_some_and(|size| asset.expected_size().is_some_and(|other| size != other));
        if self.identity.is_some()
            || self.attempts_used() != 0
            || request.url != *asset.effective_url()
            || size_conflict
            || prefix_len == 0
            || prefix_len >= expected
            || !validator_valid
            || response.content_length != Some(expected)
            || !binding_matches
            || prefix_sha256.len() != 64
            || !prefix_sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(invalid());
        }
        let path = part_path(&request.destination);
        let metadata = fs::symlink_metadata(&path).map_err(DownloadFileError::Filesystem)?;
        if !metadata.is_file() || metadata.file_type().is_symlink() || metadata.len() != prefix_len
        {
            return Err(invalid());
        }
        let mut file = crate::file_core::open_checked_download_read(&path)?;
        let mut hasher = Sha256Accumulator::default();
        let mut bytes = 0u64;
        let mut buffer = vec![0u8; STREAM_READ_BUFFER_BYTES];
        loop {
            if cancelled() {
                return Err(DownloadFileError::RecoveryRequired);
            }
            let count = file
                .read(&mut buffer)
                .map_err(DownloadFileError::Filesystem)?;
            if count == 0 {
                break;
            }
            bytes = bytes.checked_add(count as u64).ok_or_else(invalid)?;
            if bytes > prefix_len {
                return Err(invalid());
            }
            hasher.update(&buffer[..count]);
        }
        if bytes != prefix_len
            || hasher.finalize_hex() != prefix_sha256
            || file
                .metadata()
                .map_err(DownloadFileError::Filesystem)?
                .len()
                != prefix_len
            || !self.bind_request(request, asset)
        {
            return Err(invalid());
        }
        self.prior_response_validator = Some(validator.clone());
        self.part_predates_execution = Some(false);
        self.force_restart = false;
        self.required_resume_offset = Some(prefix_len);
        Ok(())
    }

    pub fn apply_refresh_decision(&mut self, decision: RefreshDecision) {
        // A refreshed SAS URL alone cannot invalidate an identity-bound prefix.
        // Its actual response still must pass the strict ETag/206 gate before append.
        if self.recovered_checkpoint.is_some() {
            return;
        }
        match decision {
            RefreshDecision::RestartFromBeginning => {
                self.force_restart = true;
                self.prior_response_validator = None;
                self.required_resume_offset = None;
            }
            RefreshDecision::ResumeFrom { offset } => {
                self.force_restart = false;
                self.required_resume_offset = Some(offset);
            }
        }
    }

    fn bind_request(&mut self, request: &TransferRequest, asset: &ResolvedAsset) -> bool {
        let identity = ResolvedSessionIdentity {
            task_id: request.task_id.clone(),
            item_id: request.item_id.clone(),
            destination: request.destination.clone(),
            expected_size: request.expected_size.or(asset.expected_size()),
            expected_checksum: asset.expected_checksum().map(|checksum| {
                (
                    checksum.algorithm.to_ascii_lowercase(),
                    checksum.value.to_ascii_lowercase(),
                )
            }),
        };
        match self.identity.as_ref() {
            Some(bound) => bound == &identity,
            None => {
                self.identity = Some(identity);
                true
            }
        }
    }

    fn observe_initial_part(&mut self, destination: &Path) {
        self.part_predates_execution
            .get_or_insert_with(|| part_path(destination).is_file());
    }

    fn part_context(&self) -> ResolvedPartContext {
        if self.part_predates_execution == Some(true) {
            ResolvedPartContext::RecoveredAfterRestart
        } else {
            ResolvedPartContext::CurrentExecution
        }
    }

    fn mark_part_opened(&mut self) {
        self.recovered_checkpoint = None;
        self.part_predates_execution = Some(false);
        self.force_restart = false;
        self.required_resume_offset = None;
    }

    fn forget_set_aside_part(&mut self) {
        self.prior_response_validator = None;
        self.part_predates_execution = Some(false);
        self.force_restart = false;
        self.required_resume_offset = None;
        self.attempt_ledger.allow_one_more();
    }

    fn record_response_validator(
        &mut self,
        validator: RemoteValidator,
        diagnostic: IntegrityDiagnostic,
    ) -> Result<(), AttemptError> {
        if let Some(previous) = self.prior_response_validator.as_mut() {
            ensure_response_validator_compatible(previous, &validator, diagnostic)?;
            if previous.etag.is_none() {
                previous.etag = validator.etag;
            }
            if previous.last_modified.is_none() {
                previous.last_modified = validator.last_modified;
            }
            if previous.content_length.is_none() {
                previous.content_length = validator.content_length;
            }
        } else {
            self.prior_response_validator = Some(validator);
        }
        Ok(())
    }
}

fn classify_auth_rejection(
    policy: crate::AuthRefreshPolicyId,
    status_code: u16,
    response_host_class: ResponseHostClass,
    auth_kind: crate::asset_resolver::ResolvedAuthKind,
    www_authenticate: Option<&[u8]>,
) -> AuthRejection {
    let approved = response_host_class == ResponseHostClass::Approved;
    let refresh_candidate = approved
        && match (policy, status_code) {
            (crate::AuthRefreshPolicyId::EarthdataStandardV1, 401) => true,
            (crate::AuthRefreshPolicyId::EarthdataStandardV1, 403) => {
                auth_kind == crate::asset_resolver::ResolvedAuthKind::Bearer
                    && www_authenticate.is_some_and(is_bounded_bearer_invalid_token)
            }
            (crate::AuthRefreshPolicyId::CdseOAuthBearerV1, 401)
            | (crate::AuthRefreshPolicyId::BhoonidhiOAuthBearerV1, 401)
            | (crate::AuthRefreshPolicyId::EarthdataBurstSessionV1, 401) => {
                auth_kind == crate::asset_resolver::ResolvedAuthKind::Bearer
            }
            (crate::AuthRefreshPolicyId::CdseOAuthBearerV1, 403) => {
                auth_kind == crate::asset_resolver::ResolvedAuthKind::Bearer
                    && www_authenticate.is_some_and(is_bounded_bearer_invalid_token)
            }
            (crate::AuthRefreshPolicyId::UsgsM2mSignedUrlV1, 401 | 403) => {
                auth_kind == crate::asset_resolver::ResolvedAuthKind::None
            }
            (crate::AuthRefreshPolicyId::PlanetaryComputerSasV1, 401 | 403) => {
                auth_kind == crate::asset_resolver::ResolvedAuthKind::None
            }
            _ => false,
        };
    AuthRejection {
        status_code,
        response_host_class,
        refresh_candidate,
    }
}

fn is_bounded_bearer_invalid_token(value: &[u8]) -> bool {
    if value.len() > 1024 || !value.is_ascii() {
        return false;
    }
    let Ok(value) = std::str::from_utf8(value) else {
        return false;
    };
    let Some((scheme, parameters)) = value.trim().split_once(char::is_whitespace) else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("bearer") {
        return false;
    }
    parameters.split(',').any(|parameter| {
        let Some((name, value)) = parameter.trim().split_once('=') else {
            return false;
        };
        name.trim().eq_ignore_ascii_case("error")
            && value
                .trim()
                .strip_prefix('"')
                .and_then(|value| value.strip_suffix('"'))
                == Some("invalid_token")
    })
}

fn large_archive(path: &Path, size: Option<u64>) -> bool {
    size.unwrap_or_default() > 1 << 30
        && path
            .extension()
            .and_then(|v| v.to_str())
            .is_some_and(|v| v.eq_ignore_ascii_case("zip") || v.eq_ignore_ascii_case("safe"))
}

fn direct_archive(path: &Path, slow: Option<bool>) -> bool {
    let Some(parent) = path.parent() else {
        return false;
    };
    if slow == Some(true) {
        return false;
    }
    // Fresh organized-layout subfolders (for example `<root>/SLC/*.zip`) do not
    // exist yet, so resolve volume locality and writability at the nearest
    // existing ancestor. Symlinks fail closed because `symlink_metadata`
    // reports them as neither a directory nor an existing regular parent.
    let Some(existing) = nearest_existing_ancestor(parent) else {
        return false;
    };
    if slow != Some(false) && !local_volume(&existing) {
        return false;
    }
    let part = part_path(path);
    match fs::symlink_metadata(&part) {
        Ok(meta) => meta.is_file() && fs::OpenOptions::new().write(true).open(part).is_ok(),
        Err(e) => {
            e.kind() == std::io::ErrorKind::NotFound
                && tempfile::NamedTempFile::new_in(&existing).is_ok()
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn local_volume(parent: &Path) -> bool {
    probe_volume_capabilities(parent).is_fast_sparse_local()
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn local_volume(parent: &Path) -> bool {
    !is_slow_target_volume(parent)
}

fn fresh_range_url(url: &Url) -> bool {
    crate::asset_resolver::scene_signature_fresh(
        url,
        chrono::DateTime::<chrono::Utc>::from(std::time::SystemTime::now()).timestamp(),
    )
}

fn resolved_redirect_allowed(
    policy: AuthRefreshPolicyId,
    candidate_allowed_by_host_policy: bool,
) -> bool {
    // CDSE `$value`, Bhoonidhi and Planetary Computer signed access use
    // exact frozen locators and reject redirects before a second request is sent.
    // USGS Landsat broker URLs are different: the current service can redirect
    // within the exact landsatlook.usgs.gov HTTPS origin. That redirect is allowed
    // only when the resolver-frozen host policy independently approves the target.
    !matches!(
        policy,
        AuthRefreshPolicyId::CdseOAuthBearerV1
            | AuthRefreshPolicyId::BhoonidhiOAuthBearerV1
            | AuthRefreshPolicyId::PlanetaryComputerSasV1
    ) && candidate_allowed_by_host_policy
}

#[cfg(test)]
fn apply_resolved_asset_access(
    asset: &ResolvedAsset,
    initial_url: &Url,
    current_url: &Url,
    runtime_bearer: Option<&SecretString>,
    builder: RequestBuilder,
    uncredentialed_client: Client,
) -> RequestBuilder {
    apply_resolved_asset_access_lazy(
        asset,
        initial_url,
        current_url,
        runtime_bearer,
        builder,
        || Ok(uncredentialed_client),
    )
    .ok()
    .expect("pre-built uncredentialed client")
}

fn apply_resolved_asset_access_lazy(
    asset: &ResolvedAsset,
    initial_url: &Url,
    current_url: &Url,
    runtime_bearer: Option<&SecretString>,
    builder: RequestBuilder,
    uncredentialed_client: impl FnOnce() -> Result<Client, AttemptError>,
) -> Result<RequestBuilder, AttemptError> {
    let carries_asset_access = current_url == initial_url
        || asset.host_policy().is_some_and(|policy| {
            policy.allows_authenticated_request_url(current_url)
                && auth_allowed_redirect(initial_url, current_url)
        });
    if !carries_asset_access {
        return Ok(uncredentialed_client()?.get(current_url.clone()));
    }
    Ok(match runtime_bearer {
        Some(token) => asset.apply_request_access_with_bearer(builder, token.expose()),
        None => asset.apply_request_access(builder),
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BurstPrewarmOutcome {
    ExtractionTriggered { retry_after: Option<Duration> },
    AlreadyWarm,
    AuthRequired,
    RateLimited { cooldown: Duration },
    Cancelled,
    Skipped(u16),
}

const BURST_PREWARM_WARM_STORAGE_DOMAINS: &[&str] = &[
    "amazonaws.com",
    "cloudfront.net",
    "earthdatacloud.nasa.gov",
    "blob.core.windows.net",
    "storage.googleapis.com",
];

fn is_burst_auth_or_login_redirect_url(url: &Url) -> bool {
    if let Some(host) = url.host_str() {
        if crate::redirect_policy::dns_domain_matches(host, "urs.earthdata.nasa.gov")
            || host.eq_ignore_ascii_case("auth.asf.alaska.edu")
        {
            return true;
        }
    }
    let path = url.path().to_ascii_lowercase();
    if path.contains("/oauth/authorize")
        || path.contains("/oauth/token")
        || path == "/login"
        || path.starts_with("/login/")
        || path.ends_with("/login")
        || path.contains("/signin")
        || path.contains("/authn")
    {
        return true;
    }
    let mut has_client_id = false;
    let mut has_redirect_uri = false;
    for (key, _) in url.query_pairs() {
        if key.eq_ignore_ascii_case("response_type") {
            return true;
        }
        if key.eq_ignore_ascii_case("client_id") {
            has_client_id = true;
        }
        if key.eq_ignore_ascii_case("redirect_uri") {
            has_redirect_uri = true;
        }
    }
    has_client_id && has_redirect_uri
}

pub(crate) fn classify_burst_prewarm_redirect(
    target_url: &Url,
    status: StatusCode,
    location: Option<&str>,
) -> BurstPrewarmOutcome {
    let Some(raw_location) = location.map(str::trim).filter(|v| !v.is_empty()) else {
        return BurstPrewarmOutcome::Skipped(status.as_u16());
    };
    let Ok(next_url) = target_url.join(raw_location) else {
        let lower = raw_location.to_ascii_lowercase();
        if lower.contains("urs.earthdata.nasa.gov")
            || lower.contains("/oauth/authorize")
            || lower.contains("/login")
        {
            return BurstPrewarmOutcome::AuthRequired;
        }
        return BurstPrewarmOutcome::Skipped(status.as_u16());
    };
    if is_burst_auth_or_login_redirect_url(&next_url) {
        return BurstPrewarmOutcome::AuthRequired;
    }
    if next_url == *target_url
        || !redirect_scheme_allowed(target_url, &next_url)
        || !next_url.username().is_empty()
        || next_url.password().is_some()
    {
        return BurstPrewarmOutcome::Skipped(status.as_u16());
    }
    if crate::redirect_policy::is_loopback_url(target_url)
        && crate::redirect_policy::is_loopback_url(&next_url)
    {
        return BurstPrewarmOutcome::AlreadyWarm;
    }
    if next_url.scheme() == "https" && next_url.port_or_known_default() == Some(443) {
        if let Some(host) = next_url.host_str() {
            let is_storage = BURST_PREWARM_WARM_STORAGE_DOMAINS
                .iter()
                .any(|domain| crate::redirect_policy::dns_domain_matches(host, domain));
            let is_asf_dist = crate::redirect_policy::dns_domain_matches(host, "asf.alaska.edu")
                && !host.eq_ignore_ascii_case("auth.asf.alaska.edu")
                && !crate::redirect_policy::same_origin(target_url, &next_url);
            if is_storage || is_asf_dist {
                return BurstPrewarmOutcome::AlreadyWarm;
            }
        }
    }
    BurstPrewarmOutcome::Skipped(status.as_u16())
}

const PART_BUF_WRITER_CAPACITY: usize = 8 * 1024 * 1024;
const STREAM_READ_BUFFER_BYTES: usize = 512 * 1024;
const HTTP_POOL_MAX_IDLE_PER_HOST: usize = 32;
const HTTP_POOL_IDLE_TIMEOUT: Duration = Duration::from_secs(90);
const DEFAULT_SEGMENT_THRESHOLD_BYTES: u64 = 16 * 1024 * 1024;
const DEFAULT_STALL_MIN_BPS: u64 = 32 * 1024;
const DEFAULT_STALL_WINDOW: Duration = Duration::from_secs(15);
const DEFAULT_MAX_STALL_RECONNECTS: u32 = 12;

#[derive(Clone, Debug)]
struct SsdStagingOverride {
    enabled: bool,
    auto_slow_disk: bool,
    staging_dir: Option<PathBuf>,
}

#[derive(Clone, Debug)]
struct TransferEngineRuntimeConfig {
    per_file_segments_override: Option<u8>,
    segment_threshold_bytes: u64,
    min_split_chunk_bytes: u64,
    segmented_resume_overlap_bytes: u64,
    single_stream_resume_overlap_bytes: u64,
    slow_shed_enabled: bool,
    relative_speed_config: RelativeSpeedConfig,
    stall_reconnect_override: Option<bool>,
    stall_min_bps: u64,
    stall_window: Duration,
    no_byte_stall_timeout: Duration,
    max_stall_reconnects: u32,
    ssd_staging_override: Option<SsdStagingOverride>,
    slow_target_override: Option<bool>,
    volume_sparse_override: Option<bool>,
    domain_profile_override: Option<DomainProfile>,
    speed_collapse_config: crate::stream_health::SpeedCollapseConfig,
}

impl Default for TransferEngineRuntimeConfig {
    fn default() -> Self {
        Self {
            per_file_segments_override: None,
            segment_threshold_bytes: DEFAULT_SEGMENT_THRESHOLD_BYTES,
            min_split_chunk_bytes: DEFAULT_MIN_SPLIT_CHUNK_BYTES,
            segmented_resume_overlap_bytes: DEFAULT_RESUME_OVERLAP_BYTES,
            // Single-stream default stays 0 so existing exact-offset Range probes preserve prior behavior;
            // segmented resumes verify 64-byte continuity by default and callers/tests may opt in to
            // single-stream overlap checks explicitly via `with_single_stream_resume_overlap_bytes`.
            single_stream_resume_overlap_bytes: 0,
            slow_shed_enabled: true,
            relative_speed_config: RelativeSpeedConfig::default(),
            stall_reconnect_override: None,
            stall_min_bps: DEFAULT_STALL_MIN_BPS,
            stall_window: DEFAULT_STALL_WINDOW,
            no_byte_stall_timeout: crate::stream_health::DEFAULT_NO_BYTE_STALL_TIMEOUT,
            max_stall_reconnects: DEFAULT_MAX_STALL_RECONNECTS,
            ssd_staging_override: None,
            slow_target_override: None,
            volume_sparse_override: None,
            domain_profile_override: None,
            speed_collapse_config: Default::default(),
        }
    }
}

pub struct HttpTransfer {
    clients: std::sync::RwLock<HttpClientBundle>,
    dns_resolver: Arc<crate::redirect_policy::SsrfPinnedDnsResolver>,
    proxy_policy: std::sync::RwLock<ProxyPolicy>,
    proxy_fingerprint: std::sync::RwLock<insar_provider::network_proxy::ProxyFingerprint>,
    cookie_jar: Arc<Jar>,
    resolved_earthdata_session_endpoints: ResolvedEarthdataSessionEndpoints,
    /// One Earthdata session (bearer plus the ASF cookie in `cookie_jar`) shared
    /// by every transfer of this client. Establishment is single-flight through
    /// `establishing`; the lock is never held across a network request, so a
    /// cancelled transfer stops waiting. The generation lets a rejection retire
    /// only the session it was sent with.
    earthdata_session: std::sync::Mutex<EarthdataSessionCache>,
    earthdata_session_ready: std::sync::Condvar,
    options: TransferOptions,
    #[cfg(test)]
    checkpoint_interval_bytes: Option<u64>,
    /// Downloader D3: the SHA-256 each streaming landing computed, keyed by
    /// destination, until the worker takes it for the landing ledger.
    landed_sha256: std::sync::Mutex<std::collections::HashMap<PathBuf, String>>,
    /// Final response URL and format headers captured for post-redirect filename/type discovery.
    response_metadata: std::sync::Mutex<std::collections::HashMap<PathBuf, ResponseHeaderSnapshot>>,
    engine_config: TransferEngineRuntimeConfig,
    staging_free_space_probe: Arc<dyn FreeSpaceProbe>,
    bandwidth_limiter_override: Option<Arc<BandwidthLimiter>>,
    host_concurrency_override: Option<Arc<HostConcurrencyTracker>>,
    resume_prefix_hash_skipped_count: AtomicU64,
    stall_reconnect_count: AtomicU64,
    segmented_transfers_count: AtomicU64,
    ssd_staging_promotions_count: AtomicU64,
    dynamic_segment_splits_count: AtomicU64,
    slow_connection_shed_count: AtomicU64,
    resume_overlap_verified_count: AtomicU64,
    /// Per-source-URL direct presigned URL caches shared across Stage 1 and
    /// Stage 2 exact-range requests (bounded to prevent unbounded growth).
    direct_range_urls:
        std::sync::Mutex<std::collections::HashMap<String, Arc<SharedDirectRangeUrl>>>,
    /// Process-shared single-flight 302/307 presigned URL cache with TTL parsing
    /// and 401/403 re-sign barrier.
    presigned_cache: Arc<PresignedUrlCache>,
    /// Tracks active disk staging mode (`0` DirectSparse, `1` AutoSsdStaging, `2` SequentialExfatSafe).
    last_disk_staging_mode: AtomicU8,
    /// Count of segmented opens that safely skipped `set_len(total_length)` on non-sparse volumes.
    set_len_skipped_non_sparse_count: AtomicU64,
    /// Per-host rolling transport error windows so transient jitter on one host
    /// never destroys healthy keep-alive pools serving sibling streams or hosts.
    transport_error_windows:
        std::sync::Mutex<std::collections::HashMap<String, TransportErrorWindow>>,
}

const MAX_SHARED_DIRECT_RANGE_URLS: usize = 64;
const MAX_TRANSPORT_ERROR_HOSTS: usize = 64;
const TRANSPORT_ERROR_REBUILD_WINDOW: Duration = Duration::from_secs(3);
const TRANSPORT_ERROR_REBUILD_THRESHOLD: u32 = 3;

#[derive(Debug)]
struct TransportErrorWindow {
    window_started: Instant,
    consecutive_errors: u32,
    force_close_next: bool,
}

impl Default for TransportErrorWindow {
    fn default() -> Self {
        Self {
            window_started: Instant::now(),
            consecutive_errors: 0,
            force_close_next: false,
        }
    }
}

/// Thread-safe, generation-versioned cache for a final presigned direct Range
/// URL (e.g. S3/CloudFront) resolved from a source URL via trusted redirects.
///
/// Security invariant: callers using a cached direct URL MUST send through the
/// uncredentialed client path with zero `Authorization` or `Cookie` headers.
pub(crate) struct SharedDirectRangeUrl {
    source_url: Url,
    state: std::sync::RwLock<SharedDirectRangeUrlState>,
    /// Single-flight mutex guarding cold resolution and 401/403 re-sign so
    /// concurrent workers never stampede ASF/URS.
    refresh_lock: std::sync::Mutex<()>,
    /// Set once the source URL responded directly with 2xx and no redirect so
    /// subsequent concurrent requests never serialize on `refresh_lock`.
    no_redirect_direct: AtomicBool,
    direct_url_hits: AtomicU64,
    resign_count: AtomicU64,
    redirect_hops: AtomicU64,
}

#[derive(Default)]
struct SharedDirectRangeUrlState {
    generation: u64,
    direct_url: Option<Url>,
}

impl SharedDirectRangeUrl {
    pub(crate) fn new(source_url: Url) -> Self {
        Self {
            source_url,
            state: std::sync::RwLock::new(SharedDirectRangeUrlState::default()),
            refresh_lock: std::sync::Mutex::new(()),
            no_redirect_direct: AtomicBool::new(false),
            direct_url_hits: AtomicU64::new(0),
            resign_count: AtomicU64::new(0),
            redirect_hops: AtomicU64::new(0),
        }
    }

    pub(crate) fn snapshot(&self) -> (u64, Option<Url>) {
        let state = self.state.read().unwrap_or_else(|e| e.into_inner());
        (state.generation, state.direct_url.clone())
    }

    fn matches_source(&self, source_url: &Url) -> bool {
        self.source_url == *source_url
    }

    fn record_resolved(&self, source_url: &Url, direct_url: Url, is_resign: bool) {
        if !self.matches_source(source_url) || direct_url == *source_url {
            return;
        }
        let mut state = self.state.write().unwrap_or_else(|e| e.into_inner());
        state.direct_url = Some(direct_url);
        state.generation = state.generation.saturating_add(1);
        self.no_redirect_direct.store(false, Ordering::Release);
        if is_resign {
            self.resign_count.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn mark_no_redirect_direct(&self) {
        self.no_redirect_direct.store(true, Ordering::Release);
    }

    fn is_no_redirect_direct(&self) -> bool {
        self.no_redirect_direct.load(Ordering::Acquire)
    }

    fn invalidate_if_generation(&self, seen_generation: u64) {
        let mut state = self.state.write().unwrap_or_else(|e| e.into_inner());
        if state.generation == seen_generation {
            state.direct_url = None;
        }
    }

    pub(crate) fn invalidate_current(&self) {
        let mut state = self.state.write().unwrap_or_else(|e| e.into_inner());
        state.direct_url = None;
        state.generation = state.generation.saturating_add(1);
    }

    fn record_direct_hit(&self) {
        self.direct_url_hits.fetch_add(1, Ordering::Relaxed);
    }

    fn record_redirect_hops(&self, hops: u64) {
        if hops > 0 {
            self.redirect_hops.fetch_add(hops, Ordering::Relaxed);
        }
    }

    fn try_lock_refresh_interruptible(
        &self,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Option<std::sync::MutexGuard<'_, ()>> {
        loop {
            match self.refresh_lock.try_lock() {
                Ok(guard) => return Some(guard),
                Err(std::sync::TryLockError::Poisoned(poisoned)) => {
                    return Some(poisoned.into_inner());
                }
                Err(std::sync::TryLockError::WouldBlock) => {
                    if cancelled() {
                        return None;
                    }
                    thread::sleep(Duration::from_millis(10));
                }
            }
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn direct_url_hits(&self) -> u64 {
        self.direct_url_hits.load(Ordering::Relaxed)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn resign_count(&self) -> u64 {
        self.resign_count.load(Ordering::Relaxed)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn redirect_hops(&self) -> u64 {
        self.redirect_hops.load(Ordering::Relaxed)
    }
}

struct HttpClientBundle {
    client: Client,
    range_client: OnceLock<Client>,
    uncredentialed_client: OnceLock<Client>,
}

fn effective_client_read_timeout(
    options_timeout: Duration,
    no_byte_stall_timeout: Duration,
) -> Duration {
    options_timeout
        .min(no_byte_stall_timeout)
        .max(Duration::from_millis(25))
}

fn pooled_client_builder() -> reqwest::blocking::ClientBuilder {
    // Note: `insar-download` compiles `reqwest` without the `http2` feature
    // (HTTP/1.1 keep-alive pool with up to 32 idle connections per host);
    // `.http2_adaptive_window(true)` is unavailable in this build configuration.
    Client::builder()
        .redirect(Policy::none())
        .pool_max_idle_per_host(HTTP_POOL_MAX_IDLE_PER_HOST)
        .pool_idle_timeout(HTTP_POOL_IDLE_TIMEOUT)
        .tcp_nodelay(true)
}

fn build_primary_client(
    options: TransferOptions,
    proxy_policy: ProxyPolicy,
    cookie_jar: Arc<Jar>,
    dns_resolver: Arc<crate::redirect_policy::SsrfPinnedDnsResolver>,
    no_byte_stall_timeout: Duration,
) -> Result<Client, reqwest::Error> {
    let read_timeout = effective_client_read_timeout(options.timeout, no_byte_stall_timeout);
    insar_provider::network_proxy::blocking_builder_with_proxy(
        pooled_client_builder()
            .cookie_provider(cookie_jar)
            .dns_resolver(dns_resolver)
            .timeout(read_timeout)
            .connect_timeout(options.timeout.min(Duration::from_secs(30))),
        proxy_policy,
    )
    .build()
}

#[derive(Default)]
struct EarthdataSessionCache {
    token: Option<SecretString>,
    generation: u64,
    establishing: bool,
    /// Bumped when every session is retired (credential change); a session
    /// requested under an older epoch is discarded.
    epoch: u64,
}

/// Bounded wait slice so a waiting transfer notices its cancellation.
const EARTHDATA_SESSION_WAIT_SLICE: Duration = Duration::from_millis(50);

/// Clears `establishing` and wakes waiters however the establishment ends.
struct EarthdataEstablishment<'a>(&'a HttpTransfer);

impl Drop for EarthdataEstablishment<'_> {
    fn drop(&mut self) {
        self.0.lock_earthdata_session().establishing = false;
        self.0.earthdata_session_ready.notify_all();
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ExactRangeRedirectEvidence {
    pub(crate) response_status: Option<u16>,
    pub(crate) redirect_occurred: bool,
    pub(crate) redirect_hop_index: Option<u8>,
    pub(crate) source_host_class: String,
    pub(crate) destination_host_class: String,
    pub(crate) source_path_class: String,
    pub(crate) destination_path_class: String,
    pub(crate) same_origin: bool,
    pub(crate) scheme_transition: String,
    pub(crate) policy_result: String,
    pub(crate) rejection_reason: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExactRangeTransportCause {
    RequestTimeout,
    RequestConnect,
    /// The server certificate could not be verified (see
    /// `request_error_is_tls_certificate`); no longer reported as a connect
    /// failure (L5 recheck 2026-10-19).
    TlsCertificate,
    RequestBody,
    RequestOther,
    RetryableHttpStatus,
}

impl ExactRangeTransportCause {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::RequestTimeout => "request_timeout",
            Self::RequestConnect => "request_connect",
            Self::TlsCertificate => "tls_certificate",
            Self::RequestBody => "request_body",
            Self::RequestOther => "request_other",
            Self::RetryableHttpStatus => "retryable_http_status",
        }
    }
}

/// The user-facing cause of a TLS certificate verification failure.
pub(crate) const TLS_CERTIFICATE_FAILURE_ZH: &str =
    "无法验证服务器证书（本机证书库无法读取或网络被拦截）";

/// How rustls describes a certificate it could not verify
/// (`Error::InvalidCertificate`, for example "invalid peer certificate:
/// UnknownIssuer").
const TLS_CERTIFICATE_ERROR_PREFIX: &str = "invalid peer certificate";

/// Whether a failed request could not verify the server certificate: rustls
/// reported an invalid peer certificate somewhere in the error's source chain.
/// L5 recheck 2026-10-19: the program ran as a low-integrity process (its
/// directory carried an explicit Low integrity label), which cannot open the
/// current user's certificate store; no native root certificate was loaded and
/// every NISAR Range request failed with UnknownIssuer while being reported as
/// request_connect.
pub(crate) fn request_error_is_tls_certificate(error: &(dyn std::error::Error + 'static)) -> bool {
    let mut current: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(error) = current {
        if error.to_string().starts_with(TLS_CERTIFICATE_ERROR_PREFIX) {
            return true;
        }
        current = error.source();
    }
    false
}

/// The same test on an already sanitized cause chain.
pub(crate) fn error_chain_names_tls_certificate(chain: &[String]) -> bool {
    chain
        .iter()
        .any(|cause| cause.starts_with(TLS_CERTIFICATE_ERROR_PREFIX))
}

#[cfg(any(test, feature = "nisar-subset-production"))]
#[derive(Clone, Copy)]
enum ExactRangeRateLimitWait {
    #[cfg(all(test, feature = "nisar-subset-production"))]
    Deadline(std::time::Instant),
    Budget(std::time::Duration),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ExactRangeTransportDiagnostic {
    pub(crate) cause: ExactRangeTransportCause,
    pub(crate) http_status: Option<u16>,
    pub(crate) retry_after: Option<std::time::Duration>,
}

impl ExactRangeTransportDiagnostic {
    fn from_request_error(error: &reqwest::Error) -> Self {
        let cause = if error.is_timeout() {
            ExactRangeTransportCause::RequestTimeout
        } else if request_error_is_tls_certificate(error) {
            ExactRangeTransportCause::TlsCertificate
        } else if error.is_connect() {
            ExactRangeTransportCause::RequestConnect
        } else if error.is_body() {
            ExactRangeTransportCause::RequestBody
        } else {
            ExactRangeTransportCause::RequestOther
        };
        Self {
            cause,
            http_status: None,
            retry_after: None,
        }
    }

    fn retryable_http_status_with_headers(
        status: u16,
        headers: &reqwest::header::HeaderMap,
    ) -> Self {
        let retry_after = headers
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .and_then(crate::transient_retry::parse_retry_after_header);
        Self {
            cause: ExactRangeTransportCause::RetryableHttpStatus,
            http_status: Some(status),
            retry_after,
        }
    }

    const fn defensive_fallback() -> Self {
        Self {
            cause: ExactRangeTransportCause::RequestOther,
            http_status: None,
            retry_after: None,
        }
    }
}

pub(crate) enum ExactRangeSendOutcome {
    Response {
        response: Response,
        request_count: u64,
    },
    Cancelled {
        request_count: u64,
    },
    RetryableExhausted {
        request_count: u64,
        diagnostic: ExactRangeTransportDiagnostic,
    },
    ProtocolRejected {
        request_count: u64,
    },
    TrustedRedirectRejected {
        request_count: u64,
        evidence: ExactRangeRedirectEvidence,
    },
    #[cfg(feature = "nisar-subset-production")]
    BudgetExceeded {
        request_count: u64,
    },
}

fn classify_earthdata_basic_probe_status(status: StatusCode) -> EarthdataAuthProbeOutcome {
    if status.is_success() {
        EarthdataAuthProbeOutcome::Valid
    } else if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
        EarthdataAuthProbeOutcome::Invalid
    } else if status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS {
        EarthdataAuthProbeOutcome::Unavailable
    } else {
        EarthdataAuthProbeOutcome::ReachableUnverified
    }
}

fn decode_base64url_bytes(segment: &str) -> Option<Vec<u8>> {
    let val = |b: u8| -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'-' | b'+' => Some(62),
            b'_' | b'/' => Some(63),
            _ => None,
        }
    };
    let clean = segment.trim_end_matches('=');
    let mut out = Vec::with_capacity((clean.len() * 3) / 4);
    let mut buf = 0u32;
    let mut bits = 0u8;
    for &b in clean.as_bytes() {
        let v = val(b)?;
        buf = (buf << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
            buf &= (1u32 << bits) - 1;
        }
    }
    Some(out)
}

fn decode_earthdata_jwt_payload(token: &str) -> Option<serde_json::Value> {
    let mut parts = token.split('.');
    let _header = parts.next()?;
    let payload_b64 = parts.next()?;
    let _sig = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    let bytes = decode_base64url_bytes(payload_b64)?;
    serde_json::from_slice(&bytes).ok()
}

/// Sequential per-segment temp file writer used on non-sparse volumes (ExFAT / FAT32 /
/// network shares) so multi-segment downloads never invoke `file.set_len(total_length)` and
/// issue strictly sequential writes per segment file.
struct SequentialSegmentWriter {
    destination: PathBuf,
    files: Mutex<std::collections::HashMap<u64, Arc<fs::File>>>,
}

impl SequentialSegmentWriter {
    fn new(destination: PathBuf) -> Self {
        Self {
            destination,
            files: Mutex::new(std::collections::HashMap::new()),
        }
    }

    fn get_or_open_file(&self, seg_start: u64) -> Result<Arc<fs::File>, std::io::Error> {
        let mut guard = self
            .files
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(existing) = guard.get(&seg_start) {
            return Ok(Arc::clone(existing));
        }
        let path = segment_temp_part_path(&self.destination, seg_start);
        let file = open_segment_temp_file_nofollow(&path).map_err(|err| match err {
            DownloadFileError::Filesystem(io) => io,
            other => std::io::Error::other(other.to_string()),
        })?;
        let handle = Arc::new(file);
        guard.insert(seg_start, Arc::clone(&handle));
        Ok(handle)
    }

    fn write_at(
        &self,
        _seg_id: usize,
        seg_start: u64,
        offset: u64,
        buf: &[u8],
    ) -> Result<(), std::io::Error> {
        let local_offset = offset.checked_sub(seg_start).ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "segment write underflow")
        })?;
        // Release the map mutex before performing blocking positional I/O.
        let file = self.get_or_open_file(seg_start)?;
        write_all_at(&file, buf, local_offset)
    }

    fn read_exact_at(
        &self,
        _seg_id: usize,
        seg_start: u64,
        offset: u64,
        buf: &mut [u8],
    ) -> Result<(), std::io::Error> {
        let local_offset = offset.checked_sub(seg_start).ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "segment read underflow")
        })?;
        let file = self.get_or_open_file(seg_start)?;
        read_exact_at(&file, buf, local_offset)
    }

    fn sync_all(&self) -> Result<(), std::io::Error> {
        let handles: Vec<Arc<fs::File>> = {
            let guard = self
                .files
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.values().cloned().collect()
        };
        for file in handles {
            file.sync_data()?;
        }
        Ok(())
    }
}

#[derive(Clone)]
enum SegmentWriteBackend {
    SparseShared(Arc<fs::File>),
    SequentialTemp(Arc<SequentialSegmentWriter>),
}

impl SegmentWriteBackend {
    fn write_at(
        &self,
        seg_id: usize,
        seg_start: u64,
        offset: u64,
        buf: &[u8],
    ) -> Result<(), std::io::Error> {
        match self {
            Self::SparseShared(file) => write_all_at(file, buf, offset),
            Self::SequentialTemp(writer) => writer.write_at(seg_id, seg_start, offset, buf),
        }
    }

    fn read_exact_at(
        &self,
        seg_id: usize,
        seg_start: u64,
        offset: u64,
        buf: &mut [u8],
    ) -> Result<(), std::io::Error> {
        match self {
            Self::SparseShared(file) => read_exact_at(file, buf, offset),
            Self::SequentialTemp(writer) => writer.read_exact_at(seg_id, seg_start, offset, buf),
        }
    }

    fn sync_all(&self) -> Result<(), std::io::Error> {
        match self {
            Self::SparseShared(file) => file.sync_data(),
            Self::SequentialTemp(writer) => writer.sync_all(),
        }
    }

    fn meta_file(&self, destination: &Path) -> Option<fs::File> {
        match self {
            Self::SparseShared(file) => file.try_clone().ok(),
            Self::SequentialTemp(_) => fs::File::open(part_path(destination)).ok(),
        }
    }
}

impl HttpTransfer {
    pub fn new(options: TransferOptions) -> Result<Self, TransferRequestError> {
        Self::new_with_proxy_policy(options, ProxyPolicy::System)
    }

    /// Construct the existing transfer state machine with an explicit route
    /// policy. The policy governs only system-proxy use; it does not change
    /// redirect, host, TLS, or authorization behavior.
    pub fn new_with_proxy_policy(
        options: TransferOptions,
        proxy_policy: ProxyPolicy,
    ) -> Result<Self, TransferRequestError> {
        Self::build(options, proxy_policy)
    }

    /// Construct the existing transfer state machine with system proxies disabled.
    ///
    /// This crate-private constructor is reserved for an explicitly opted-in
    /// acceptance harness; normal download construction retains its current
    /// system-proxy behavior.
    #[cfg(test)]
    pub(crate) fn new_without_system_proxy(
        options: TransferOptions,
    ) -> Result<Self, TransferRequestError> {
        Self::new_with_proxy_policy(options, ProxyPolicy::Direct)
    }

    pub fn proxy_policy(&self) -> ProxyPolicy {
        *self.proxy_policy.read().unwrap_or_else(|e| e.into_inner())
    }

    /// Contact Earthdata Login without creating, renewing, or revoking a token.
    /// No response body or credential material crosses this boundary.
    pub fn probe_earthdata_auth(&self, auth: &TransferAuth) -> EarthdataAuthProbeOutcome {
        let endpoint_origin_path = |path: &str| -> Url {
            let mut url = self
                .resolved_earthdata_session_endpoints
                .authorize_url
                .clone();
            url.set_path(path);
            url.set_query(None);
            url.set_fragment(None);
            url
        };
        match auth {
            TransferAuth::Basic { username, password } => {
                let url = endpoint_origin_path("/api/users/tokens");
                let response = self
                    .active_streaming_client()
                    .get(url)
                    .basic_auth(username.expose(), Some(password.expose()))
                    .send();
                match response {
                    Ok(response) => classify_earthdata_basic_probe_status(response.status()),
                    Err(_) => EarthdataAuthProbeOutcome::Unavailable,
                }
            }
            TransferAuth::Bearer(token) => {
                let raw_token = token.expose().trim();
                if raw_token.is_empty() {
                    return EarthdataAuthProbeOutcome::Invalid;
                }
                let mut uid_candidate: Option<String> = None;
                if let Some(claims) = decode_earthdata_jwt_payload(raw_token) {
                    let now_secs = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs())
                        .unwrap_or(0);
                    if let Some(exp) = claims.get("exp").and_then(|v| {
                        v.as_u64()
                            .or_else(|| v.as_i64().and_then(|n| u64::try_from(n).ok()))
                    }) {
                        if exp <= now_secs {
                            return EarthdataAuthProbeOutcome::Invalid;
                        }
                    }
                    if let Some(uid) = claims.get("uid").and_then(serde_json::Value::as_str) {
                        let uid = uid.trim();
                        if !uid.is_empty()
                            && uid.len() <= 64
                            && uid.bytes().all(|b| {
                                b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')
                            })
                        {
                            uid_candidate = Some(uid.to_owned());
                        }
                    }
                }
                if let Some(uid) = uid_candidate {
                    let profile_url = endpoint_origin_path(&format!("/api/users/{uid}"));
                    match self
                        .active_streaming_client()
                        .get(profile_url)
                        .bearer_auth(raw_token)
                        .send()
                    {
                        Ok(resp) if resp.status().is_success() => {
                            return EarthdataAuthProbeOutcome::Valid;
                        }
                        Ok(resp)
                            if matches!(
                                resp.status(),
                                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
                            ) =>
                        {
                            return EarthdataAuthProbeOutcome::Invalid;
                        }
                        Ok(resp)
                            if resp.status().is_server_error()
                                || resp.status() == StatusCode::TOO_MANY_REQUESTS =>
                        {
                            return EarthdataAuthProbeOutcome::Unavailable;
                        }
                        Ok(_) => {}
                        Err(_) => return EarthdataAuthProbeOutcome::Unavailable,
                    }
                }
                let auth_url = self
                    .resolved_earthdata_session_endpoints
                    .authorize_url
                    .clone();
                let response = self
                    .active_streaming_client()
                    .get(auth_url.clone())
                    .bearer_auth(raw_token)
                    .send();
                match response {
                    Ok(resp) => {
                        let status = resp.status();
                        if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
                            return EarthdataAuthProbeOutcome::Invalid;
                        }
                        if status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS {
                            return EarthdataAuthProbeOutcome::Unavailable;
                        }
                        if status.is_redirection() {
                            if let Some(loc) =
                                resp.headers().get(LOCATION).and_then(|v| v.to_str().ok())
                            {
                                if let Ok(next) = auth_url.join(loc) {
                                    let expected_host = self
                                        .resolved_earthdata_session_endpoints
                                        .cookie_scope_url
                                        .host_str();
                                    let has_code = next.query_pairs().any(|(k, _)| k == "code");
                                    if has_code || expected_host == next.host_str() {
                                        return EarthdataAuthProbeOutcome::Valid;
                                    }
                                    if next.path().starts_with("/login")
                                        || next.path().starts_with("/oauth/authorize")
                                        || next.query_pairs().any(|(k, _)| k == "error")
                                    {
                                        return EarthdataAuthProbeOutcome::Invalid;
                                    }
                                }
                            }
                            return EarthdataAuthProbeOutcome::ReachableUnverified;
                        }
                        if status.is_success() {
                            let is_html = resp
                                .headers()
                                .get(reqwest::header::CONTENT_TYPE)
                                .and_then(|v| v.to_str().ok())
                                .is_some_and(|ct| ct.to_ascii_lowercase().starts_with("text/html"));
                            return if is_html {
                                EarthdataAuthProbeOutcome::ReachableUnverified
                            } else {
                                EarthdataAuthProbeOutcome::Valid
                            };
                        }
                        EarthdataAuthProbeOutcome::ReachableUnverified
                    }
                    Err(_) => EarthdataAuthProbeOutcome::Unavailable,
                }
            }
            TransferAuth::None => {
                let Ok(client) = self.uncredentialed_client() else {
                    return EarthdataAuthProbeOutcome::Unavailable;
                };
                let response = client.get(EARTHDATA_REACHABILITY_ENDPOINT).send();
                match response {
                    Ok(response)
                        if !response.status().is_server_error()
                            && response.status() != StatusCode::TOO_MANY_REQUESTS =>
                    {
                        EarthdataAuthProbeOutcome::ReachableUnverified
                    }
                    Ok(_) | Err(_) => EarthdataAuthProbeOutcome::Unavailable,
                }
            }
        }
    }

    fn build(
        options: TransferOptions,
        proxy_policy: ProxyPolicy,
    ) -> Result<Self, TransferRequestError> {
        if options.max_attempts == 0
            || options.chunk_size == 0
            || options.timeout.is_zero()
            || options.max_accepted_polls == 0
            || options.accepted_poll_timeout.is_zero()
            || Instant::now()
                .checked_add(options.accepted_poll_timeout)
                .is_none()
        {
            return Err(TransferRequestError::InvalidOptions);
        }
        let cookie_jar = Arc::new(Jar::default());
        let dns_resolver = Arc::new(crate::redirect_policy::SsrfPinnedDnsResolver::new());
        let engine_config = TransferEngineRuntimeConfig::default();
        let client = build_primary_client(
            options,
            proxy_policy,
            cookie_jar.clone(),
            Arc::clone(&dns_resolver),
            engine_config.no_byte_stall_timeout,
        )
        .map_err(|_| TransferRequestError::ClientBuild)?;
        Ok(Self {
            clients: std::sync::RwLock::new(HttpClientBundle {
                client,
                range_client: OnceLock::new(),
                uncredentialed_client: OnceLock::new(),
            }),
            dns_resolver,
            proxy_policy: std::sync::RwLock::new(proxy_policy),
            proxy_fingerprint: std::sync::RwLock::new(
                insar_provider::network_proxy::ProxyFingerprint::for_policy(proxy_policy),
            ),
            cookie_jar,
            resolved_earthdata_session_endpoints: ResolvedEarthdataSessionEndpoints::official(),
            earthdata_session: std::sync::Mutex::new(EarthdataSessionCache::default()),
            earthdata_session_ready: std::sync::Condvar::new(),
            options,
            #[cfg(test)]
            checkpoint_interval_bytes: None,
            landed_sha256: std::sync::Mutex::new(std::collections::HashMap::new()),
            response_metadata: std::sync::Mutex::new(std::collections::HashMap::new()),
            engine_config,
            staging_free_space_probe: default_free_space_probe(),
            bandwidth_limiter_override: None,
            host_concurrency_override: None,
            resume_prefix_hash_skipped_count: AtomicU64::new(0),
            stall_reconnect_count: AtomicU64::new(0),
            segmented_transfers_count: AtomicU64::new(0),
            ssd_staging_promotions_count: AtomicU64::new(0),
            dynamic_segment_splits_count: AtomicU64::new(0),
            slow_connection_shed_count: AtomicU64::new(0),
            resume_overlap_verified_count: AtomicU64::new(0),
            direct_range_urls: std::sync::Mutex::new(std::collections::HashMap::new()),
            presigned_cache: Arc::new(PresignedUrlCache::new()),
            last_disk_staging_mode: AtomicU8::new(0),
            set_len_skipped_non_sparse_count: AtomicU64::new(0),
            transport_error_windows: std::sync::Mutex::new(std::collections::HashMap::new()),
        })
    }

    fn range_client(&self) -> Client {
        let clients = self.clients.read().unwrap_or_else(|e| e.into_inner());
        clients
            .range_client
            .get_or_init(|| {
                let read_timeout = effective_client_read_timeout(
                    self.options.timeout,
                    self.engine_config.no_byte_stall_timeout,
                )
                .min(Duration::from_secs(30));
                let range_client = pooled_client_builder()
                    // Earthdata/ASF cumulus objects resolve through an EDL OAuth 302
                    // chain that issues an `asf-urs` session cookie; the Range client
                    // must share the same cookie jar so the redirect chain converges.
                    .cookie_provider(self.cookie_jar.clone())
                    .dns_resolver(Arc::clone(&self.dns_resolver))
                    // reqwest blocking timeouts apply independently to connect, send,
                    // and each body read. Continuous progress therefore resets this
                    // idle-I/O bound; it is not a total deadline for the Range body.
                    // Bound by `no_byte_stall_timeout` (default 25s, injectable in tests)
                    // so half-open TCP reads exit cleanly instead of leaking blocked threads.
                    .timeout(read_timeout)
                    .connect_timeout(self.options.timeout.min(Duration::from_secs(30)));
                insar_provider::network_proxy::blocking_builder_with_proxy(
                    range_client,
                    self.proxy_policy(),
                )
                .build()
                .unwrap_or_else(|_| clients.client.clone())
            })
            .clone()
    }

    fn try_build_uncredentialed_client_with<F>(&self, build: F) -> Result<Client, AttemptError>
    where
        F: FnOnce(reqwest::blocking::ClientBuilder) -> Result<Client, reqwest::Error>,
    {
        let clients = self.clients.read().unwrap_or_else(|e| e.into_inner());
        if let Some(client) = clients.uncredentialed_client.get() {
            return Ok(client.clone());
        }
        let read_timeout = effective_client_read_timeout(
            self.options.timeout,
            self.engine_config.no_byte_stall_timeout,
        );
        let builder = pooled_client_builder()
            .dns_resolver(Arc::clone(&self.dns_resolver))
            .timeout(read_timeout)
            .connect_timeout(self.options.timeout.min(Duration::from_secs(30)));
        // Never fail open to the credentialed `clients.client` (which carries
        // `self.cookie_jar`). On builder error, leave the OnceLock unset and
        // return an explicit retryable transport error.
        let built = build(builder).map_err(|_| {
            AttemptError::from_parts(
                DownloadFailure {
                    code: "DL005".to_string(),
                    reason_zh: "无法初始化无凭证 HTTP 下载客户端，已拒绝回退到带凭证连接池。"
                        .to_string(),
                    retryable: true,
                },
                true,
                PartAction::Keep,
            )
        })?;
        Ok(clients.uncredentialed_client.get_or_init(|| built).clone())
    }

    fn uncredentialed_client(&self) -> Result<Client, AttemptError> {
        let proxy_policy = self.proxy_policy();
        self.try_build_uncredentialed_client_with(|builder| {
            insar_provider::network_proxy::blocking_builder_with_proxy(builder, proxy_policy)
                .build()
        })
    }

    fn build_pinned_proxy_hop_client(
        &self,
        local_bridge_url: &str,
        with_cookies: bool,
    ) -> Result<Client, AttemptError> {
        let read_timeout = effective_client_read_timeout(
            self.options.timeout,
            self.engine_config.no_byte_stall_timeout,
        );
        let proxy = reqwest::Proxy::all(local_bridge_url).map_err(|_| AttemptError::fatal())?;
        let mut builder = Client::builder()
            .redirect(Policy::none())
            .no_proxy()
            .proxy(proxy)
            .pool_max_idle_per_host(0)
            .tcp_nodelay(true)
            .timeout(read_timeout)
            .connect_timeout(self.options.timeout.min(Duration::from_secs(30)));
        if with_cookies {
            builder = builder.cookie_provider(Arc::clone(&self.cookie_jar));
        }
        builder.build().map_err(AttemptError::transport)
    }

    fn build_validated_upstream_proxy_hop_client(
        &self,
        current_url: &Url,
        upstream_proxy_url: &str,
        proxy_host: &str,
        proxy_addrs: Vec<std::net::SocketAddr>,
        with_cookies: bool,
    ) -> Result<Client, AttemptError> {
        let read_timeout = effective_client_read_timeout(
            self.options.timeout,
            self.engine_config.no_byte_stall_timeout,
        );
        let proxy = reqwest::Proxy::all(upstream_proxy_url).map_err(|_| {
            AttemptError::proxy_policy_rejected(
                current_url,
                crate::redirect_policy::ProxyPolicyRejectionKind::UnpinnableProxyScheme,
            )
        })?;
        let scoped_dns = Arc::new(crate::redirect_policy::ProxyScopedDnsResolver::new(
            proxy_host,
            proxy_addrs,
            Arc::clone(&self.dns_resolver),
        ));
        let mut builder = Client::builder()
            .redirect(Policy::none())
            .no_proxy()
            .proxy(proxy)
            .dns_resolver(scoped_dns)
            .pool_max_idle_per_host(0)
            .tcp_nodelay(true)
            .timeout(read_timeout)
            .connect_timeout(self.options.timeout.min(Duration::from_secs(30)));
        if with_cookies {
            builder = builder.cookie_provider(Arc::clone(&self.cookie_jar));
        }
        builder.build().map_err(AttemptError::transport)
    }

    fn map_proxy_bridge_error(
        &self,
        current_url: &Url,
        err: crate::redirect_policy::ProxyBridgeError,
    ) -> AttemptError {
        match err {
            crate::redirect_policy::ProxyBridgeError::TransientProxyDns(detail) => {
                self.record_host_transport_error(current_url, true);
                AttemptError::proxy_dns_transient(current_url, &detail)
            }
            crate::redirect_policy::ProxyBridgeError::TransientBridgeInit(detail) => {
                self.record_host_transport_error(current_url, true);
                AttemptError::proxy_bridge_init_transient(current_url, &detail)
            }
            crate::redirect_policy::ProxyBridgeError::PolicyRejected { kind, .. } => {
                AttemptError::proxy_policy_rejected(current_url, kind)
            }
        }
    }

    fn prepare_proxy_hop_dispatch(
        &self,
        proxy_policy: ProxyPolicy,
        upstream_proxy_url: Option<&str>,
        current_url: &Url,
        with_cookies: bool,
        dns_result: Result<Vec<std::net::SocketAddr>, crate::redirect_policy::SsrfDnsError>,
    ) -> Result<ProxyHopDispatch, AttemptError> {
        // Allow RFC 1918 LAN/campus/WSL2 and RFC 6598 CGNAT/Tailscale
        // upstream proxies under both Manual and System proxy policies
        // while keeping cloud metadata (169.254.0.0/16, fe80::/10) and
        // unspecified/reserved proxy IPs strictly blocked.
        let allow_private_upstream =
            matches!(proxy_policy, ProxyPolicy::Manual(_) | ProxyPolicy::System);
        let needs_proxy_scoped_dns = |parsed_proxy: &Url| -> Option<String> {
            let raw_host = parsed_proxy
                .host_str()?
                .trim_matches(['[', ']'])
                .to_ascii_lowercase();
            if raw_host.is_empty()
                || raw_host == "localhost"
                || raw_host.parse::<std::net::IpAddr>().is_ok()
                || crate::redirect_policy::host_equals_normalized(current_url, parsed_proxy)
            {
                return None;
            }
            Some(raw_host)
        };
        match dns_result {
            Ok(pinned_addrs) => {
                if let Some(upstream_proxy_url) = upstream_proxy_url {
                    let (parsed_proxy, up_addrs) =
                        crate::redirect_policy::validate_upstream_proxy_url_with_options(
                            upstream_proxy_url,
                            allow_private_upstream,
                        )
                        .map_err(|err| self.map_proxy_bridge_error(current_url, err))?;
                    let scheme = parsed_proxy.scheme().to_ascii_lowercase();
                    match scheme.as_str() {
                        "http" if current_url.scheme() == "https" => {
                            let expected_host = current_url.host_str().unwrap_or("");
                            let expected_port = current_url.port_or_known_default().unwrap_or(443);
                            let (guard, local_bridge_url) =
                                crate::redirect_policy::IpPinnedConnectProxyGuard::spawn_validated(
                                    parsed_proxy,
                                    up_addrs,
                                    expected_host,
                                    expected_port,
                                    &pinned_addrs,
                                    self.options.timeout.as_secs().clamp(5, 1800),
                                )
                                .map_err(|err| self.map_proxy_bridge_error(current_url, err))?;
                            let pinned_client = self
                                .build_pinned_proxy_hop_client(&local_bridge_url, with_cookies)?;
                            return Ok(ProxyHopDispatch::PinnedBridge(guard, pinned_client));
                        }
                        "http" | "https" | "socks4" | "socks4a" | "socks5" | "socks5h" => {
                            // Upstream proxy host/IP already validated against
                            // link-local/metadata SSRF above, and target host/IPs
                            // are validated & pinned in `self.dns_resolver`. For
                            // hostname-based proxies (e.g. campus/Tailscale DNS
                            // resolving to RFC 1918 / RFC 6598 IPs), pin only the
                            // proxy hostname to its validated `up_addrs` so
                            // `SsrfPinnedDnsResolver` stays strictly fail-closed
                            // for target hosts.
                            if let Some(proxy_host) = needs_proxy_scoped_dns(&parsed_proxy) {
                                let hop_client = self.build_validated_upstream_proxy_hop_client(
                                    current_url,
                                    upstream_proxy_url,
                                    &proxy_host,
                                    up_addrs,
                                    with_cookies,
                                )?;
                                return Ok(ProxyHopDispatch::ValidatedHopClient(hop_client));
                            }
                        }
                        _ => {
                            return Err(AttemptError::proxy_policy_rejected(
                                current_url,
                                crate::redirect_policy::ProxyPolicyRejectionKind::UnpinnableProxyScheme,
                            ));
                        }
                    }
                }
                Ok(ProxyHopDispatch::DirectOrClient)
            }
            Err(dns_err) => {
                if dns_err.is_transient() {
                    // When an active proxy capable of remote DNS resolution is
                    // configured and validated (still blocking 169.254.0.0/16
                    // metadata, unsupported schemes, and invalid proxy URLs), and
                    // the target is a valid non-private public hostname without
                    // userinfo, delegate DNS resolution to the proxy instead of
                    // aborting on local DNS timeout/failure.
                    let mut proxy_handles_dns = false;
                    let mut hop_client = None;
                    if let Some(upstream_proxy_url) = upstream_proxy_url {
                        let (parsed_proxy, up_addrs) =
                            crate::redirect_policy::validate_upstream_proxy_url_with_options(
                                upstream_proxy_url,
                                allow_private_upstream,
                            )
                            .map_err(|err| self.map_proxy_bridge_error(current_url, err))?;
                        let scheme = parsed_proxy.scheme().to_ascii_lowercase();
                        if matches!(scheme.as_str(), "http" | "https" | "socks4a" | "socks5h")
                            && !crate::redirect_policy::is_disallowed_non_public_host(current_url)
                            && !crate::redirect_policy::host_equals_normalized(
                                current_url,
                                &parsed_proxy,
                            )
                            && current_url.username().is_empty()
                            && current_url.password().is_none()
                        {
                            proxy_handles_dns = true;
                            if let Some(proxy_host) = needs_proxy_scoped_dns(&parsed_proxy) {
                                hop_client = Some(self.build_validated_upstream_proxy_hop_client(
                                    current_url,
                                    upstream_proxy_url,
                                    &proxy_host,
                                    up_addrs,
                                    with_cookies,
                                )?);
                            }
                        }
                    }
                    if !proxy_handles_dns {
                        self.record_host_transport_error(current_url, true);
                        return Err(AttemptError::dns_transient(current_url, &dns_err));
                    }
                    return Ok(match hop_client {
                        Some(client) => ProxyHopDispatch::ValidatedHopClient(client),
                        None => ProxyHopDispatch::DirectOrClient,
                    });
                }
                Err(AttemptError::ssrf_blocked(current_url, &dns_err))
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn with_dns_resolver_for_test(
        mut self,
        resolver: Arc<crate::redirect_policy::SsrfPinnedDnsResolver>,
    ) -> Self {
        self.dns_resolver = resolver;
        self.rebuild_after_transport_error();
        self
    }

    /// Rebuild all connection pools when the effective route changes. Existing
    /// responses retain their old sockets; the next request uses the new route.
    pub fn set_proxy_policy(&self, proxy_policy: ProxyPolicy) -> bool {
        let fingerprint = insar_provider::network_proxy::ProxyFingerprint::for_policy(proxy_policy);
        if proxy_policy == self.proxy_policy()
            && fingerprint
                == *self
                    .proxy_fingerprint
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
        {
            return false;
        }
        let Ok(client) = build_primary_client(
            self.options,
            proxy_policy,
            Arc::clone(&self.cookie_jar),
            Arc::clone(&self.dns_resolver),
            self.engine_config.no_byte_stall_timeout,
        ) else {
            return false;
        };
        let mut clients = self.clients.write().unwrap_or_else(|e| e.into_inner());
        *clients = HttpClientBundle {
            client,
            range_client: OnceLock::new(),
            uncredentialed_client: OnceLock::new(),
        };
        *self.proxy_policy.write().unwrap_or_else(|e| e.into_inner()) = proxy_policy;
        *self
            .proxy_fingerprint
            .write()
            .unwrap_or_else(|e| e.into_inner()) = fingerprint;
        // Cached presigned URLs are bound to the proxy route they were resolved over.
        self.presigned_cache.clear();
        self.direct_range_urls
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        true
    }

    /// A failed transport must never leave a poisoned keep-alive circuit in
    /// reuse. The route itself stays unchanged, but every pool is fresh.
    pub fn rebuild_after_transport_error(&self) {
        if let Ok(client) = build_primary_client(
            self.options,
            self.proxy_policy(),
            Arc::clone(&self.cookie_jar),
            Arc::clone(&self.dns_resolver),
            self.engine_config.no_byte_stall_timeout,
        ) {
            let mut clients = self.clients.write().unwrap_or_else(|e| e.into_inner());
            *clients = HttpClientBundle {
                client,
                range_client: OnceLock::new(),
                uncredentialed_client: OnceLock::new(),
            };
        }
    }

    /// Rebuilds the shared connection pools only after repeated consecutive
    /// connect/timeout failures within a short window, preventing a single
    /// transient hiccup or body read error from wiping healthy sibling pools.
    pub(crate) fn record_transport_error_and_maybe_rebuild(&self, is_connect_or_timeout: bool) {
        if !is_connect_or_timeout {
            return;
        }
        let should_rebuild = {
            let mut windows = self
                .transport_error_windows
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let entry = windows.entry(String::new()).or_default();
            let now = Instant::now();
            if now.duration_since(entry.window_started) > TRANSPORT_ERROR_REBUILD_WINDOW {
                entry.window_started = now;
                entry.consecutive_errors = 1;
            } else {
                entry.consecutive_errors = entry.consecutive_errors.saturating_add(1);
            }
            if entry.consecutive_errors >= TRANSPORT_ERROR_REBUILD_THRESHOLD {
                entry.window_started = now;
                entry.consecutive_errors = 0;
                true
            } else {
                false
            }
        };
        if should_rebuild {
            self.rebuild_after_transport_error();
        }
    }

    pub(crate) fn record_host_transport_error(&self, url: &Url, is_connect_or_timeout: bool) {
        if !is_connect_or_timeout {
            return;
        }
        let host_key = crate::transfer_tuning::canonical_host_key(url).unwrap_or_default();
        let mut windows = self
            .transport_error_windows
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if windows.len() >= MAX_TRANSPORT_ERROR_HOSTS && !windows.contains_key(&host_key) {
            if let Some(oldest) = windows
                .iter()
                .min_by_key(|(_, w)| w.window_started)
                .map(|(k, _)| k.clone())
            {
                windows.remove(&oldest);
            }
        }
        let entry = windows.entry(host_key).or_default();
        let now = Instant::now();
        if now.duration_since(entry.window_started) > TRANSPORT_ERROR_REBUILD_WINDOW {
            entry.window_started = now;
            entry.consecutive_errors = 1;
        } else {
            entry.consecutive_errors = entry.consecutive_errors.saturating_add(1);
        }
        if entry.consecutive_errors >= TRANSPORT_ERROR_REBUILD_THRESHOLD {
            entry.window_started = now;
            entry.consecutive_errors = 0;
            entry.force_close_next = true;
        }
    }

    pub(crate) fn take_host_force_close(&self, url: &Url) -> bool {
        let host_key = crate::transfer_tuning::canonical_host_key(url).unwrap_or_default();
        let mut windows = self
            .transport_error_windows
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        windows
            .get_mut(&host_key)
            .is_some_and(|entry| std::mem::replace(&mut entry.force_close_next, false))
    }

    pub(crate) fn record_transport_success(&self) {
        let mut windows = self
            .transport_error_windows
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = windows.get_mut("") {
            entry.consecutive_errors = 0;
        }
    }

    pub(crate) fn record_host_transport_success(&self, url: &Url) {
        let host_key = crate::transfer_tuning::canonical_host_key(url).unwrap_or_default();
        let mut windows = self
            .transport_error_windows
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = windows.get_mut(&host_key) {
            entry.consecutive_errors = 0;
        }
    }

    /// Returns the bounded per-source-URL direct presigned URL cache shared
    /// across Stage 1 metadata bootstrap and Stage 2 science range transfers.
    pub(crate) fn shared_direct_range_url_for(
        &self,
        source_url: &Url,
    ) -> Arc<SharedDirectRangeUrl> {
        let key = source_url.as_str();
        let mut cache = self
            .direct_range_urls
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = cache.get(key) {
            return Arc::clone(existing);
        }
        if cache.len() >= MAX_SHARED_DIRECT_RANGE_URLS {
            cache.clear();
        }
        let entry = Arc::new(SharedDirectRangeUrl::new(source_url.clone()));
        cache.insert(key.to_owned(), Arc::clone(&entry));
        entry
    }

    /// Overrides the per-file HTTP Range connection count (`1`, `2`, `4`, or `8`).
    pub fn with_per_file_segments(mut self, segments: u8) -> Self {
        self.engine_config.per_file_segments_override = Some(normalize_per_file_segments(segments));
        self
    }

    /// Overrides the minimum known file size threshold at which multi-segment Range kicks in.
    pub fn with_segment_threshold_bytes(mut self, threshold_bytes: u64) -> Self {
        self.engine_config.segment_threshold_bytes = threshold_bytes.max(1);
        self
    }

    /// Configures the sliding-window low-speed stall watchdog (`min_bps` over `window`).
    pub fn with_stall_watchdog(
        mut self,
        enabled: bool,
        min_bps: u64,
        window: Duration,
        max_reconnects: u32,
    ) -> Self {
        self.engine_config.stall_reconnect_override = Some(enabled);
        self.engine_config.stall_min_bps = min_bps.max(1);
        self.engine_config.stall_window = window.max(Duration::from_millis(25));
        self.engine_config.max_stall_reconnects = max_reconnects;
        self
    }

    /// Configures the zero-byte stream stall timeout (used in tests for fast half-open TCP stall detection).
    pub fn with_no_byte_stall_timeout_for_test(mut self, timeout: Duration) -> Self {
        self.engine_config.no_byte_stall_timeout = timeout.max(Duration::from_millis(25));
        self.rebuild_after_transport_error();
        self
    }

    /// Overrides SSD staging preferences for this [`HttpTransfer`] instance.
    pub fn with_ssd_staging(
        mut self,
        enabled: bool,
        auto_slow_disk: bool,
        staging_dir: Option<PathBuf>,
    ) -> Self {
        self.engine_config.ssd_staging_override = Some(SsdStagingOverride {
            enabled,
            auto_slow_disk,
            staging_dir,
        });
        self
    }

    /// Overrides destination volume slowness detection for deterministic testing.
    pub fn with_slow_target_volume_override(mut self, slow: Option<bool>) -> Self {
        self.engine_config.slow_target_override = slow;
        self
    }

    /// Overrides destination volume sparse-file capability detection for deterministic testing.
    pub fn with_volume_sparse_override(mut self, supports_sparse: Option<bool>) -> Self {
        self.engine_config.volume_sparse_override = supports_sparse;
        self
    }

    /// Overrides upstream [`DomainProfile`] classification (for loopback guardrail testing).
    pub fn with_domain_profile_override(mut self, profile: Option<DomainProfile>) -> Self {
        self.engine_config.domain_profile_override = profile;
        self
    }

    /// Overrides the shared [`PresignedUrlCache`] used by this transfer instance.
    pub fn with_presigned_cache(mut self, cache: Arc<PresignedUrlCache>) -> Self {
        self.presigned_cache = cache;
        self
    }

    /// Returns the shared [`PresignedUrlCache`] owned by this transfer instance.
    pub fn presigned_cache(&self) -> &Arc<PresignedUrlCache> {
        &self.presigned_cache
    }

    /// Returns the last [`DiskStagingMode`] selected by this transfer instance.
    pub fn last_disk_staging_mode(&self) -> DiskStagingMode {
        match self.last_disk_staging_mode.load(Ordering::Relaxed) {
            1 => DiskStagingMode::AutoSsdStaging,
            2 => DiskStagingMode::SequentialExfatSafe,
            _ => DiskStagingMode::DirectSparse,
        }
    }

    fn set_disk_staging_mode(&self, mode: DiskStagingMode) {
        let code = match mode {
            DiskStagingMode::DirectSparse => 0,
            DiskStagingMode::AutoSsdStaging => 1,
            DiskStagingMode::SequentialExfatSafe => 2,
        };
        self.last_disk_staging_mode.store(code, Ordering::Relaxed);
    }

    /// Number of segmented opens that safely skipped `set_len(total_length)` on non-sparse volumes.
    pub fn set_len_skipped_non_sparse_count(&self) -> u64 {
        self.set_len_skipped_non_sparse_count
            .load(Ordering::Relaxed)
    }

    fn effective_volume_capabilities(&self, path: &Path) -> VolumeCapabilities {
        let mut caps = probe_volume_capabilities(path);
        if let Some(supports_sparse) = self.engine_config.volume_sparse_override {
            caps.supports_sparse = supports_sparse;
            if !supports_sparse {
                caps.kind = FilesystemKind::ExFat;
            }
        }
        caps
    }

    /// Computes a non-plaintext cache scope isolating domain profile, proxy route,
    /// credential/session identity, and active origin cookies so presigned URLs never
    /// bleed across accounts, logouts, or proxies.
    fn presigned_cache_scope(
        &self,
        profile: DomainProfile,
        initial_url: &Url,
        auth_context_tag: &str,
    ) -> String {
        let proxy_fp = format!(
            "{:?}",
            *self
                .proxy_fingerprint
                .read()
                .unwrap_or_else(|e| e.into_inner())
        );
        let edl_epoch_gen = {
            let cache = self.lock_earthdata_session();
            format!("{}:{}", cache.epoch, cache.generation)
        };
        let cookie_digest = self
            .cookie_jar
            .cookies(initial_url)
            .and_then(|v| v.to_str().ok().map(part_url_sha256))
            .unwrap_or_default();
        let auth_digest = part_url_sha256(&format!(
            "{auth_context_tag}|edl={edl_epoch_gen}|ck={cookie_digest}"
        ));
        let proxy_digest = part_url_sha256(&proxy_fp);
        format!(
            "{}:p={}:a={}",
            profile.config().id,
            &proxy_digest[..12],
            &auth_digest[..16]
        )
    }

    fn effective_domain_profile(&self, url: &Url) -> DomainProfile {
        self.engine_config
            .domain_profile_override
            .unwrap_or_else(|| DomainProfile::classify_url(url))
    }

    /// Overrides the free-space probe used when validating `ssd_staging_dir` headroom.
    pub fn with_staging_free_space_probe(mut self, probe: Arc<dyn FreeSpaceProbe>) -> Self {
        self.staging_free_space_probe = probe;
        self
    }

    /// Overrides the minimum per-side chunk size used when dynamically bisecting slow tail segments.
    pub fn with_min_split_chunk_bytes(mut self, min_split_chunk_bytes: u64) -> Self {
        self.engine_config.min_split_chunk_bytes = min_split_chunk_bytes.max(1);
        self
    }

    /// Overrides the byte overlap re-read on resumed segmented HTTP Range requests (`0` disables).
    pub fn with_segmented_resume_overlap_bytes(mut self, overlap_bytes: u64) -> Self {
        self.engine_config.segmented_resume_overlap_bytes = overlap_bytes.min(4096);
        self
    }

    /// Overrides the byte overlap re-read on single-stream HTTP Range resumes (`0` default).
    pub fn with_single_stream_resume_overlap_bytes(mut self, overlap_bytes: u64) -> Self {
        self.engine_config.single_stream_resume_overlap_bytes = overlap_bytes.min(4096);
        self
    }

    /// Configures relative slow-connection shedding across concurrent segment workers.
    pub fn with_slow_connection_shedding(
        mut self,
        enabled: bool,
        config: RelativeSpeedConfig,
    ) -> Self {
        self.engine_config.slow_shed_enabled = enabled;
        self.engine_config.relative_speed_config = config;
        self
    }

    /// Overrides the shared bandwidth limiter used by this [`HttpTransfer`] instance.
    pub fn with_bandwidth_limiter(mut self, limiter: Arc<BandwidthLimiter>) -> Self {
        self.bandwidth_limiter_override = Some(limiter);
        self
    }

    /// Overrides the per-host learned concurrency tracker used by this [`HttpTransfer`] instance.
    pub fn with_host_concurrency_tracker(mut self, tracker: Arc<HostConcurrencyTracker>) -> Self {
        self.host_concurrency_override = Some(tracker);
        self
    }

    /// Number of single-stream `.part` resumes that safely skipped prefix SHA-256 re-hashing.
    pub fn resume_prefix_hash_skipped_count(&self) -> u64 {
        self.resume_prefix_hash_skipped_count
            .load(Ordering::Relaxed)
    }

    /// Number of low-speed stall reconnects performed across this transfer client.
    pub fn stall_reconnect_count(&self) -> u64 {
        self.stall_reconnect_count.load(Ordering::Relaxed)
    }

    /// Number of transfers completed via multi-connection HTTP Range segmentation.
    pub fn segmented_transfers_count(&self) -> u64 {
        self.segmented_transfers_count.load(Ordering::Relaxed)
    }

    /// Number of verified `.part` files sequentially promoted out of SSD staging.
    pub fn ssd_staging_promotions_count(&self) -> u64 {
        self.ssd_staging_promotions_count.load(Ordering::Relaxed)
    }

    /// Number of dynamic work-stealing segment bisections performed across segmented transfers.
    pub fn dynamic_segment_splits_count(&self) -> u64 {
        self.dynamic_segment_splits_count.load(Ordering::Relaxed)
    }

    /// Number of relatively slow segment connections shed and re-acquired cleanly.
    pub fn slow_connection_shed_count(&self) -> u64 {
        self.slow_connection_shed_count.load(Ordering::Relaxed)
    }

    /// Number of resume responses verified via overlapping local prefix byte comparison.
    pub fn resume_overlap_verified_count(&self) -> u64 {
        self.resume_overlap_verified_count.load(Ordering::Relaxed)
    }

    fn effective_bandwidth_limiter(&self) -> &Arc<BandwidthLimiter> {
        self.bandwidth_limiter_override
            .as_ref()
            .unwrap_or_else(|| global_bandwidth_limiter())
    }

    fn effective_host_concurrency(&self) -> &Arc<HostConcurrencyTracker> {
        self.host_concurrency_override
            .as_ref()
            .unwrap_or_else(|| global_host_concurrency_tracker())
    }

    fn bhoonidhi_aware_retry_after(
        url: &Url,
        status: StatusCode,
        headers: &reqwest::header::HeaderMap,
    ) -> Option<Duration> {
        let explicit = parse_retry_after_or_reset_headers(
            &{
                let mut only_ra = reqwest::header::HeaderMap::new();
                if let Some(v) = headers.get(RETRY_AFTER) {
                    only_ra.insert(RETRY_AFTER, v.clone());
                }
                only_ra
            },
            status,
            SystemTime::now(),
        );
        if explicit.is_some() {
            return explicit;
        }
        if status == StatusCode::TOO_MANY_REQUESTS
            && crate::asset_resolver::bhoonidhi::is_bhoonidhi_download_host(url)
        {
            return crate::asset_resolver::bhoonidhi::parse_rate_limit_wait_from_headers(
                status.as_u16(),
                headers,
            );
        }
        parse_retry_after_or_reset_headers(headers, status, SystemTime::now())
    }

    fn resolve_segment_policy(
        auth_refresh_policy: Option<AuthRefreshPolicyId>,
        url: &Url,
    ) -> (&'static str, MaximumSegmentPolicy) {
        let is_bhoonidhi = auth_refresh_policy == Some(AuthRefreshPolicyId::BhoonidhiOAuthBearerV1)
            || url
                .host_str()
                .is_some_and(|host| host.to_ascii_lowercase().contains("bhoonidhi"));
        if is_bhoonidhi {
            (
                "isro_bhoonidhi",
                MaximumSegmentPolicy::AtMost(SegmentLevel::One),
            )
        } else {
            ("", MaximumSegmentPolicy::Unbounded)
        }
    }

    fn effective_per_file_segments(&self) -> u8 {
        self.effective_per_file_segments_for_provider("")
    }

    fn effective_per_file_segments_for_provider(&self, provider_id: &str) -> u8 {
        normalize_per_file_segments(
            self.engine_config
                .per_file_segments_override
                .unwrap_or_else(|| {
                    active_transfer_engine_prefs().effective_segments_for_provider(provider_id)
                }),
        )
    }

    fn effective_stall_enabled(&self) -> bool {
        self.engine_config
            .stall_reconnect_override
            .unwrap_or_else(|| active_transfer_engine_prefs().stall_reconnect_enabled)
    }

    fn active_streaming_client(&self) -> Client {
        self.clients
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .client
            .clone()
    }

    pub(crate) fn completed_part_bytes(&self, destination: &Path) -> u64 {
        let mut best = part_completed_bytes(destination);
        let mut staging_dirs = Vec::new();
        if let Some(override_cfg) = &self.engine_config.ssd_staging_override {
            if let Some(dir) = &override_cfg.staging_dir {
                staging_dirs.push(dir.clone());
            }
        } else {
            let prefs = active_transfer_engine_prefs();
            if let Some(dir) = prefs.staging_dir_path() {
                staging_dirs.push(dir);
            }
            if let Some(dir) = crate::transfer_engine_prefs::active_default_ssd_staging_dir() {
                if !staging_dirs.iter().any(|existing| existing == &dir) {
                    staging_dirs.push(dir);
                }
            }
        }
        for staging_dir in staging_dirs {
            let staged = staging_target_path(&staging_dir, destination);
            if staged != destination {
                best = best.max(part_completed_bytes(&staged));
            }
        }
        best
    }

    fn resolve_ssd_staging_dir(&self, destination: &Path, size: Option<u64>) -> Option<PathBuf> {
        let (enabled, auto_slow, dir) = match &self.engine_config.ssd_staging_override {
            Some(override_cfg) => (
                override_cfg.enabled,
                override_cfg.auto_slow_disk,
                override_cfg.staging_dir.clone(),
            ),
            None => {
                let prefs = active_transfer_engine_prefs();
                (
                    prefs.ssd_staging_enabled,
                    prefs.ssd_staging_auto_slow_disk,
                    prefs
                        .staging_dir_path()
                        .or_else(crate::transfer_engine_prefs::active_default_ssd_staging_dir),
                )
            }
        };
        let staging_dir = dir?;
        let target_caps = self.effective_volume_capabilities(destination);
        let non_sparse_target = !target_caps.supports_sparse;
        let slow_disk = self
            .engine_config
            .slow_target_override
            .unwrap_or_else(|| non_sparse_target || is_slow_target_volume(destination));
        let stage_requested = enabled || (auto_slow && slow_disk);
        if !stage_requested {
            return None;
        }
        // For ANY auto-staging mode (sparse or non-sparse slow target), require a
        // sparse-capable local SSD staging directory with known size and safe headroom
        // (>= 1.5x + 4 GiB); when size is unknown, conservatively write directly to target
        // so unknown multi-GB payloads never exhaust the system drive.
        if !enabled {
            let stage_caps = probe_volume_capabilities(&staging_dir);
            if !stage_caps.supports_sparse {
                return None;
            }
            let total = size?;
            let required = required_ssd_staging_bytes(total);
            let has_headroom = self
                .staging_free_space_probe
                .volume_space(&staging_dir)
                .is_some_and(|space| space.free_bytes >= required);
            if !has_headroom {
                return None;
            }
            if large_archive(destination, size)
                && !part_path(&staging_target_path(&staging_dir, destination)).exists()
                && direct_archive(destination, self.engine_config.slow_target_override)
            {
                return None;
            }
            self.set_disk_staging_mode(DiskStagingMode::AutoSsdStaging);
            return Some(staging_dir);
        }
        if large_archive(destination, size) {
            // Keep the original landing path for a resumable staged transfer.
            if part_path(&staging_target_path(&staging_dir, destination)).exists()
                || !direct_archive(destination, self.engine_config.slow_target_override)
            {
                self.set_disk_staging_mode(DiskStagingMode::AutoSsdStaging);
                return Some(staging_dir);
            }
            return None;
        }
        self.set_disk_staging_mode(DiskStagingMode::AutoSsdStaging);
        Some(staging_dir)
    }

    /// Downloader D3: takes the SHA-256 the last streaming landing at
    /// `destination` computed while writing it, if any.
    pub(crate) fn take_landed_sha256(&self, destination: &Path) -> Option<String> {
        self.landed_sha256.lock().ok()?.remove(destination)
    }

    fn record_response_metadata(&self, destination: &Path, response: &Response) {
        let snapshot = Self::snapshot_response_headers(response);
        if let Ok(mut map) = self.response_metadata.lock() {
            if map.len() >= 1024 {
                map.clear();
            }
            map.insert(destination.to_path_buf(), snapshot);
        }
    }

    fn record_response_metadata_if_absent(&self, destination: &Path, response: &Response) {
        let snapshot = Self::snapshot_response_headers(response);
        if let Ok(mut map) = self.response_metadata.lock() {
            if map.len() >= 1024 && !map.contains_key(destination) {
                map.clear();
            }
            map.entry(destination.to_path_buf()).or_insert(snapshot);
        }
    }

    fn snapshot_response_headers(response: &Response) -> ResponseHeaderSnapshot {
        ResponseHeaderSnapshot {
            final_url: response.url().as_str().to_owned(),
            content_disposition: response
                .headers()
                .get(reqwest::header::CONTENT_DISPOSITION)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned),
            content_type: response
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned),
        }
    }

    pub(crate) fn take_response_metadata(
        &self,
        destination: &Path,
    ) -> Option<ResponseHeaderSnapshot> {
        self.response_metadata.lock().ok()?.remove(destination)
    }

    fn lock_earthdata_session(&self) -> std::sync::MutexGuard<'_, EarthdataSessionCache> {
        self.earthdata_session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Return the shared Earthdata session, establishing it first if none is
    /// held. Concurrent callers wait for one establishment instead of each
    /// requesting a token; a waiter leaves as soon as it is cancelled.
    fn ensure_earthdata_session(
        &self,
        authorize: &dyn Fn(RequestBuilder) -> RequestBuilder,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<(SecretString, u64), DownloadFailure> {
        let mut cache = self.lock_earthdata_session();
        loop {
            if let Some(token) = &cache.token {
                return Ok((
                    SecretString::new(token.expose().to_owned()),
                    cache.generation,
                ));
            }
            if cancelled() {
                return Err(earthdata_session_cancelled_failure());
            }
            if !cache.establishing {
                break;
            }
            cache = self
                .earthdata_session_ready
                .wait_timeout(cache, EARTHDATA_SESSION_WAIT_SLICE)
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
        cache.establishing = true;
        let epoch = cache.epoch;
        drop(cache);
        let establishment = EarthdataEstablishment(self);
        let token = self.establish_earthdata_session(authorize, cancelled)?;
        let mut cache = self.lock_earthdata_session();
        if cache.epoch != epoch {
            // The saved credential changed while this request was in flight.
            drop(cache);
            return Err(earthdata_session_retired_failure());
        }
        cache.generation = cache.generation.wrapping_add(1);
        let shared = SecretString::new(token.expose().to_owned());
        cache.token = Some(token);
        let generation = cache.generation;
        drop(cache);
        drop(establishment);
        Ok((shared, generation))
    }

    /// Retire the session a rejected request carried; a newer session that
    /// another transfer already established is kept.
    fn invalidate_earthdata_session(&self, generation: u64) {
        let mut cache = self.lock_earthdata_session();
        if cache.generation == generation {
            cache.token = None;
            cache.epoch = cache.epoch.wrapping_add(1);
            drop(cache);
            self.presigned_cache
                .invalidate_scope_containing("asf_earthdata:");
        }
    }

    /// Retire every Earthdata session of this client, e.g. after the saved
    /// credential changed; the next transfer establishes a new one.
    pub fn invalidate_all_earthdata_sessions(&self) {
        let mut cache = self.lock_earthdata_session();
        cache.token = None;
        cache.epoch = cache.epoch.wrapping_add(1);
        drop(cache);
        self.presigned_cache
            .invalidate_scope_containing("asf_earthdata:");
    }

    /// Whether a shared Earthdata session is currently held. Reads no
    /// credential and makes no request.
    pub fn has_earthdata_session(&self) -> bool {
        self.lock_earthdata_session().token.is_some()
    }

    /// The shared Earthdata session token, when one is currently held. Reads
    /// no credential and makes no request; the returned value is the opaque
    /// bearer token authenticated metadata search of restricted collections
    /// needs. Callers must never persist or log it.
    pub fn earthdata_session_token(&self) -> Option<String> {
        self.lock_earthdata_session()
            .token
            .as_ref()
            .map(|token| token.expose().to_owned())
    }

    /// Establish the shared Earthdata session from a saved Basic credential
    /// before any task is admitted, so the first transfer reuses it.
    pub fn ensure_earthdata_session_with_credential(
        &self,
        auth: &TransferAuth,
    ) -> Result<(), DownloadFailure> {
        let TransferAuth::Basic { username, password } = auth else {
            return Err(earthdata_session_credential_failure());
        };
        let authorize = |builder: RequestBuilder| {
            builder.basic_auth(username.expose(), Some(password.expose()))
        };
        self.ensure_earthdata_session(&authorize, &|| false)
            .map(|_| ())
    }

    fn establish_earthdata_session(
        &self,
        authorize: &dyn Fn(RequestBuilder) -> RequestBuilder,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<SecretString, DownloadFailure> {
        let endpoints = &self.resolved_earthdata_session_endpoints;
        if cancelled() {
            return Err(earthdata_session_cancelled_failure());
        }

        let token_response = authorize(
            self.active_streaming_client()
                .post(endpoints.token_url.clone()),
        )
        .send()
        .map_err(|err| earthdata_session_transport_failure_for_reqwest(&err))?;
        let token_status = token_response.status();
        if matches!(
            token_status,
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
        ) {
            return Err(earthdata_session_credential_failure());
        }
        if !token_status.is_success() {
            return Err(earthdata_session_http_failure(token_status));
        }
        let mut token_body = Vec::new();
        token_response
            .take(MAX_EARTHDATA_TOKEN_RESPONSE_BYTES as u64)
            .read_to_end(&mut token_body)
            .map_err(|err| earthdata_session_transport_failure_for_io(&err))?;
        let token = serde_json::from_slice::<serde_json::Value>(&token_body)
            .ok()
            .and_then(|value| {
                value
                    .get("access_token")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned)
            })
            .map(|value| value.trim().to_owned())
            .filter(|value| {
                !value.is_empty()
                    && value.len() <= MAX_EARTHDATA_TOKEN_RESPONSE_BYTES
                    && !value.chars().any(char::is_control)
            })
            .ok_or_else(earthdata_session_invalid_failure)?;

        if cancelled() {
            return Err(DownloadFailure {
                code: "DL001".to_string(),
                reason_zh: "Earthdata 会话建立在传输开始前被取消。".to_string(),
                retryable: true,
            });
        }

        let initial = endpoints.authorize_url.clone();
        let mut current = initial.clone();
        let mut redirect_budget = RedirectBudget::default();
        loop {
            if cancelled() {
                return Err(DownloadFailure {
                    code: "DL001".to_string(),
                    reason_zh: "Earthdata 会话建立在传输开始前被取消。".to_string(),
                    retryable: true,
                });
            }
            let mut builder = self.active_streaming_client().get(current.clone());
            if same_origin(&initial, &current) {
                builder = authorize(builder);
            }
            let response = builder
                .send()
                .map_err(|err| earthdata_session_transport_failure_for_reqwest(&err))?;
            let status = response.status();
            if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
                return Err(earthdata_session_credential_failure());
            }
            if status.is_redirection() {
                let location = response
                    .headers()
                    .get(LOCATION)
                    .and_then(|value| value.to_str().ok())
                    .ok_or_else(earthdata_session_redirect_failure)?;
                if !redirect_budget.try_claim() {
                    return Err(earthdata_session_redirect_failure());
                }
                let next = current
                    .join(location)
                    .map_err(|_| earthdata_session_redirect_failure())?;
                if next == current
                    || !redirect_scheme_allowed(&initial, &next)
                    || !auth_allowed_redirect(&initial, &next)
                {
                    return Err(earthdata_session_redirect_failure());
                }
                current = next;
                continue;
            }
            if !status.is_success() {
                return Err(earthdata_session_http_failure(status));
            }
            break;
        }

        let has_asf_cookie = self
            .cookie_jar
            .cookies(&endpoints.cookie_scope_url)
            .and_then(|value| value.to_str().ok().map(str::to_owned))
            .is_some_and(|value| {
                value.split(';').any(|cookie| {
                    cookie
                        .trim()
                        .split_once('=')
                        .is_some_and(|(name, content)| {
                            name == "asf-urs" && !content.trim().is_empty()
                        })
                })
            });
        if !has_asf_cookie {
            return Err(earthdata_session_credential_failure());
        }
        Ok(SecretString::new(token))
    }

    pub(crate) fn send_resolved_exact_range(
        &self,
        asset: &ResolvedAsset,
        start: u64,
        end_exclusive: u64,
        if_range: &str,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> ExactRangeSendOutcome {
        self.send_resolved_exact_range_inner(
            asset,
            start,
            end_exclusive,
            Some(if_range),
            None,
            cancelled,
            self.options.max_attempts,
            true,
            None,
            false,
            None,
            None,
            None,
            false,
        )
    }

    #[cfg(all(test, feature = "nisar-subset-production"))]
    pub(crate) fn send_resolved_exact_range_once_trusted_redirect(
        &self,
        asset: &ResolvedAsset,
        start: u64,
        end_exclusive: u64,
        if_range: &str,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> ExactRangeSendOutcome {
        self.send_resolved_exact_range_inner(
            asset,
            start,
            end_exclusive,
            Some(if_range),
            None,
            cancelled,
            1,
            true,
            None,
            true,
            None,
            None,
            None,
            false,
        )
    }

    #[cfg(all(test, feature = "nisar-subset-production"))]
    pub(crate) fn send_resolved_exact_range_once_trusted_redirect_with_deadline(
        &self,
        asset: &ResolvedAsset,
        start: u64,
        end_exclusive: u64,
        if_range: &str,
        cancelled: &(dyn Fn() -> bool + Sync),
        rate_limit_deadline: std::time::Instant,
    ) -> ExactRangeSendOutcome {
        self.send_resolved_exact_range_inner(
            asset,
            start,
            end_exclusive,
            Some(if_range),
            None,
            cancelled,
            1,
            true,
            None,
            true,
            Some(ExactRangeRateLimitWait::Deadline(rate_limit_deadline)),
            None,
            None,
            false,
        )
    }

    #[cfg(feature = "nisar-subset-production")]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn send_resolved_exact_range_once_trusted_redirect_with_wait_budget_tracked_and_bearer(
        &self,
        asset: &ResolvedAsset,
        start: u64,
        end_exclusive: u64,
        if_range: &str,
        runtime_bearer: Option<&SecretString>,
        cancelled: &(dyn Fn() -> bool + Sync),
        reserve_request: &dyn Fn() -> bool,
        rate_limit_wait_budget: std::time::Duration,
        rate_limit_waited: &mut std::time::Duration,
    ) -> ExactRangeSendOutcome {
        self.send_resolved_exact_range_inner(
            asset,
            start,
            end_exclusive,
            Some(if_range),
            runtime_bearer,
            cancelled,
            1,
            true,
            Some(reserve_request),
            true,
            Some(ExactRangeRateLimitWait::Budget(rate_limit_wait_budget)),
            Some(rate_limit_waited),
            None,
            true,
        )
    }

    #[cfg(feature = "nisar-subset-production")]
    #[allow(dead_code, clippy::too_many_arguments)]
    pub(crate) fn send_resolved_exact_range_once_with_request_gate(
        &self,
        asset: &ResolvedAsset,
        start: u64,
        end_exclusive: u64,
        if_range: &str,
        cancelled: &(dyn Fn() -> bool + Sync),
        reserve_request: &dyn Fn() -> bool,
    ) -> ExactRangeSendOutcome {
        self.send_resolved_exact_range_once_with_request_gate_and_bearer(
            asset,
            start,
            end_exclusive,
            if_range,
            None,
            cancelled,
            reserve_request,
        )
    }

    #[cfg(feature = "nisar-subset-production")]
    #[cfg_attr(not(test), allow(dead_code))]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn send_resolved_exact_range_once_with_request_gate_and_bearer(
        &self,
        asset: &ResolvedAsset,
        start: u64,
        end_exclusive: u64,
        if_range: &str,
        runtime_bearer: Option<&SecretString>,
        cancelled: &(dyn Fn() -> bool + Sync),
        reserve_request: &dyn Fn() -> bool,
    ) -> ExactRangeSendOutcome {
        self.send_resolved_exact_range_once_with_request_gate_bearer_and_direct_url(
            asset,
            start,
            end_exclusive,
            if_range,
            runtime_bearer,
            cancelled,
            reserve_request,
            None,
        )
    }

    #[cfg(feature = "nisar-subset-production")]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn send_resolved_exact_range_once_with_request_gate_bearer_and_direct_url(
        &self,
        asset: &ResolvedAsset,
        start: u64,
        end_exclusive: u64,
        if_range: &str,
        runtime_bearer: Option<&SecretString>,
        cancelled: &(dyn Fn() -> bool + Sync),
        reserve_request: &dyn Fn() -> bool,
        shared_direct_url: Option<&SharedDirectRangeUrl>,
    ) -> ExactRangeSendOutcome {
        self.send_resolved_exact_range_inner(
            asset,
            start,
            end_exclusive,
            Some(if_range),
            runtime_bearer,
            cancelled,
            1,
            true,
            Some(reserve_request),
            true,
            None,
            None,
            shared_direct_url,
            false,
        )
    }

    #[cfg(all(test, feature = "nisar-subset-production"))]
    pub(crate) fn send_resolved_preflight_range_once_trusted_redirect(
        &self,
        asset: &ResolvedAsset,
        start: u64,
        end_exclusive: u64,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> ExactRangeSendOutcome {
        self.send_resolved_exact_range_inner(
            asset,
            start,
            end_exclusive,
            None,
            None,
            cancelled,
            1,
            true,
            None,
            true,
            None,
            None,
            None,
            false,
        )
    }

    #[cfg(feature = "nisar-subset-production")]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn send_resolved_preflight_range_once_trusted_redirect_with_wait_budget_tracked_and_bearer(
        &self,
        asset: &ResolvedAsset,
        start: u64,
        end_exclusive: u64,
        runtime_bearer: Option<&SecretString>,
        cancelled: &(dyn Fn() -> bool + Sync),
        reserve_request: &dyn Fn() -> bool,
        rate_limit_wait_budget: std::time::Duration,
        rate_limit_waited: &mut std::time::Duration,
    ) -> ExactRangeSendOutcome {
        self.send_resolved_exact_range_inner(
            asset,
            start,
            end_exclusive,
            None,
            runtime_bearer,
            cancelled,
            1,
            true,
            Some(reserve_request),
            true,
            Some(ExactRangeRateLimitWait::Budget(rate_limit_wait_budget)),
            Some(rate_limit_waited),
            None,
            true,
        )
    }

    #[cfg(feature = "nisar-subset-production")]
    pub(crate) fn send_resolved_preflight_range(
        &self,
        asset: &ResolvedAsset,
        start: u64,
        end_exclusive: u64,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> ExactRangeSendOutcome {
        self.send_resolved_exact_range_inner(
            asset,
            start,
            end_exclusive,
            None,
            None,
            cancelled,
            self.options.max_attempts,
            true,
            None,
            false,
            None,
            None,
            None,
            false,
        )
    }

    #[cfg(feature = "nisar-subset-production")]
    pub(crate) fn send_resolved_exact_range_with_nisar_budget(
        &self,
        asset: &ResolvedAsset,
        start: u64,
        end_exclusive: u64,
        if_range: &str,
        cancelled: &(dyn Fn() -> bool + Sync),
        budget: &crate::hdf5_range_transfer::NisarLiveNetworkBudgetV1,
    ) -> ExactRangeSendOutcome {
        self.send_resolved_exact_range_inner(
            asset,
            start,
            end_exclusive,
            Some(if_range),
            None,
            cancelled,
            self.options.max_attempts,
            true,
            Some(&|| budget.reserve_request().is_ok()),
            false,
            None,
            None,
            None,
            false,
        )
    }

    #[cfg(feature = "nisar-subset-production")]
    pub(crate) fn send_resolved_preflight_range_with_nisar_budget(
        &self,
        asset: &ResolvedAsset,
        start: u64,
        end_exclusive: u64,
        cancelled: &(dyn Fn() -> bool + Sync),
        budget: &crate::hdf5_range_transfer::NisarLiveNetworkBudgetV1,
    ) -> ExactRangeSendOutcome {
        self.send_resolved_exact_range_inner(
            asset,
            start,
            end_exclusive,
            None,
            None,
            cancelled,
            self.options.max_attempts,
            true,
            Some(&|| budget.reserve_request().is_ok()),
            false,
            None,
            None,
            None,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn send_resolved_exact_range_inner(
        &self,
        asset: &ResolvedAsset,
        start: u64,
        end_exclusive: u64,
        if_range: Option<&str>,
        runtime_bearer: Option<&SecretString>,
        cancelled: &(dyn Fn() -> bool + Sync),
        maximum_attempts: u32,
        allow_redirects: bool,
        #[cfg(feature = "nisar-subset-production")] request_budget: Option<&dyn Fn() -> bool>,
        #[cfg(not(feature = "nisar-subset-production"))] _request_budget: Option<()>,
        capture_trusted_redirect_evidence: bool,
        rate_limit_wait: Option<ExactRangeRateLimitWait>,
        mut rate_limit_waited: Option<&mut std::time::Duration>,
        shared_direct_url: Option<&SharedDirectRangeUrl>,
        warm_from_instance_cache: bool,
    ) -> ExactRangeSendOutcome {
        if asset.method() != ResolvedMethod::Get
            || start >= end_exclusive
            || if_range.is_some_and(str::is_empty)
            || !range_url_allowed(asset, asset.effective_url())
        {
            return ExactRangeSendOutcome::ProtocolRejected { request_count: 0 };
        }
        let initial = asset.effective_url().clone();
        let instance_direct_cache = if shared_direct_url.is_none()
            && warm_from_instance_cache
            && allow_redirects
            && capture_trusted_redirect_evidence
        {
            Some(self.shared_direct_range_url_for(&initial))
        } else {
            None
        };
        let active_direct_cache = if allow_redirects && capture_trusted_redirect_evidence {
            shared_direct_url
                .or(instance_direct_cache.as_deref())
                .filter(|cache| cache.matches_source(&initial))
        } else {
            None
        };
        let mut request_count = 0_u64;
        let mut waited_within_wait_budget = std::time::Duration::ZERO;
        for attempt in 1..=maximum_attempts {
            if cancelled() {
                return ExactRangeSendOutcome::Cancelled { request_count };
            }
            let mut current = initial.clone();
            let mut redirect_budget = RedirectBudget::default();
            let mut redirect_hop_index = 0_u8;
            let mut used_cached_direct_url = false;
            let mut seen_direct_generation = 0_u64;
            let mut direct_auth_retried = false;
            let mut is_resign_attempt = false;
            let mut single_flight_refresh_guard: Option<std::sync::MutexGuard<'_, ()>> = None;
            if let Some(cache) = active_direct_cache {
                let (seen_gen, maybe_cached) = cache.snapshot();
                if let Some(cached_url) = maybe_cached.filter(|url| {
                    range_url_allowed(asset, url)
                        && redirect_scheme_allowed(&initial, url)
                        && !same_origin(&initial, url)
                }) {
                    current = cached_url;
                    used_cached_direct_url = true;
                    seen_direct_generation = seen_gen;
                } else if !cache.is_no_redirect_direct() {
                    let Some(guard) = cache.try_lock_refresh_interruptible(cancelled) else {
                        return ExactRangeSendOutcome::Cancelled { request_count };
                    };
                    let (re_gen, re_cached) = cache.snapshot();
                    if let Some(cached_url) = re_cached.filter(|url| {
                        range_url_allowed(asset, url)
                            && redirect_scheme_allowed(&initial, url)
                            && !same_origin(&initial, url)
                    }) {
                        drop(guard);
                        current = cached_url;
                        used_cached_direct_url = true;
                        seen_direct_generation = re_gen;
                    } else if !cache.is_no_redirect_direct() {
                        single_flight_refresh_guard = Some(guard);
                    }
                }
            }
            let response = loop {
                if cancelled() {
                    return ExactRangeSendOutcome::Cancelled { request_count };
                }
                if let Some(wait_constraint) = rate_limit_wait {
                    let remaining_budget = match wait_constraint {
                        #[cfg(all(test, feature = "nisar-subset-production"))]
                        ExactRangeRateLimitWait::Deadline(deadline) => {
                            deadline.saturating_duration_since(Instant::now())
                        }
                        ExactRangeRateLimitWait::Budget(total_budget) => {
                            total_budget.saturating_sub(waited_within_wait_budget)
                        }
                    };
                    let wait_started = Instant::now();
                    let wait_outcome = crate::asset_resolver::bhoonidhi::wait_for_bhoonidhi_rate_limit_window_with_budget(
                        &current,
                        remaining_budget,
                        cancelled,
                    );
                    let slept = wait_started.elapsed();
                    waited_within_wait_budget = waited_within_wait_budget.saturating_add(slept);
                    if let Some(tracked) = rate_limit_waited.as_deref_mut() {
                        *tracked = tracked.saturating_add(slept);
                    }
                    match wait_outcome {
                        crate::asset_resolver::bhoonidhi::BhoonidhiRateLimitWaitOutcome::Ready => {}
                        crate::asset_resolver::bhoonidhi::BhoonidhiRateLimitWaitOutcome::Cancelled => {
                            return ExactRangeSendOutcome::Cancelled { request_count };
                        }
                        crate::asset_resolver::bhoonidhi::BhoonidhiRateLimitWaitOutcome::BudgetExhausted => {
                            return ExactRangeSendOutcome::RetryableExhausted {
                                request_count,
                                diagnostic: ExactRangeTransportDiagnostic {
                                    cause: ExactRangeTransportCause::RequestTimeout,
                                    http_status: Some(429),
                                    retry_after: None,
                                },
                            };
                        }
                    }
                } else if crate::asset_resolver::bhoonidhi::wait_for_bhoonidhi_rate_limit_window(
                    &current, cancelled,
                ) {
                    return ExactRangeSendOutcome::Cancelled { request_count };
                }
                if crate::asset_resolver::bhoonidhi::pace_bhoonidhi_request(&current, cancelled) {
                    return ExactRangeSendOutcome::Cancelled { request_count };
                }
                // SECURITY INVARIANT: cached direct URLs (presigned S3/CloudFront)
                // NEVER receive Authorization or Cookie headers.
                let carries_asset_access = if used_cached_direct_url {
                    false
                } else {
                    same_origin(&initial, &current)
                        || (asset.host_policy().is_some_and(|policy| {
                            policy.allows_authenticated_request_url(&current)
                        }) && auth_allowed_redirect(&initial, &current))
                };
                let request_client = if carries_asset_access {
                    self.range_client()
                } else {
                    match self.uncredentialed_client() {
                        Ok(client) => client,
                        Err(_) => {
                            return ExactRangeSendOutcome::RetryableExhausted {
                                request_count,
                                diagnostic: ExactRangeTransportDiagnostic {
                                    cause: ExactRangeTransportCause::RequestConnect,
                                    http_status: None,
                                    retry_after: None,
                                },
                            };
                        }
                    }
                };
                let mut builder = request_client
                    .get(current.clone())
                    .header(RANGE, format!("bytes={start}-{}", end_exclusive - 1))
                    .header(ACCEPT_ENCODING, "identity");
                if let Some(if_range) = if_range {
                    builder = builder.header(IF_RANGE, if_range);
                }
                if carries_asset_access {
                    builder = match runtime_bearer {
                        Some(token) => {
                            asset.apply_request_access_with_bearer(builder, token.expose())
                        }
                        None => asset.apply_request_access(builder),
                    };
                }
                let Some(next_request_count) = request_count.checked_add(1) else {
                    return ExactRangeSendOutcome::ProtocolRejected { request_count };
                };
                #[cfg(feature = "nisar-subset-production")]
                if let Some(budget) = request_budget {
                    if !budget() {
                        return ExactRangeSendOutcome::BudgetExceeded { request_count };
                    }
                }
                request_count = next_request_count;
                let response = match builder.send() {
                    Ok(response) => {
                        self.record_transport_success();
                        crate::asset_resolver::bhoonidhi::record_bhoonidhi_rate_limit_headers(
                            response.url(),
                            response.status().as_u16(),
                            response.headers(),
                        );
                        response
                    }
                    Err(error) if attempt < maximum_attempts => {
                        self.record_transport_error_and_maybe_rebuild(
                            error.is_connect() || error.is_timeout(),
                        );
                        if used_cached_direct_url {
                            if let Some(cache) = active_direct_cache {
                                cache.invalidate_if_generation(seen_direct_generation);
                            }
                        }
                        break None;
                    }
                    Err(error) => {
                        self.record_transport_error_and_maybe_rebuild(
                            error.is_connect() || error.is_timeout(),
                        );
                        if used_cached_direct_url {
                            if let Some(cache) = active_direct_cache {
                                cache.invalidate_if_generation(seen_direct_generation);
                            }
                        }
                        return ExactRangeSendOutcome::RetryableExhausted {
                            request_count,
                            diagnostic: ExactRangeTransportDiagnostic::from_request_error(&error),
                        };
                    }
                };
                if !response.status().is_redirection() {
                    if used_cached_direct_url
                        && !direct_auth_retried
                        && matches!(
                            response.status(),
                            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
                        )
                    {
                        if let Some(cache) = active_direct_cache {
                            drop(response);
                            direct_auth_retried = true;
                            let Some(guard) = cache.try_lock_refresh_interruptible(cancelled)
                            else {
                                return ExactRangeSendOutcome::Cancelled { request_count };
                            };
                            let (cur_gen, cur_url) = cache.snapshot();
                            if cur_gen > seen_direct_generation {
                                if let Some(refreshed_url) = cur_url.filter(|url| {
                                    range_url_allowed(asset, url)
                                        && redirect_scheme_allowed(&initial, url)
                                        && !same_origin(&initial, url)
                                }) {
                                    drop(guard);
                                    current = refreshed_url;
                                    used_cached_direct_url = true;
                                    seen_direct_generation = cur_gen;
                                    redirect_budget = RedirectBudget::default();
                                    redirect_hop_index = 0;
                                    continue;
                                }
                            }
                            cache.invalidate_if_generation(seen_direct_generation);
                            single_flight_refresh_guard = Some(guard);
                            current = initial.clone();
                            used_cached_direct_url = false;
                            is_resign_attempt = true;
                            redirect_budget = RedirectBudget::default();
                            redirect_hop_index = 0;
                            continue;
                        }
                    }
                    if let Some(cache) = active_direct_cache {
                        if used_cached_direct_url {
                            if response.status().is_success() {
                                cache.record_direct_hit();
                            }
                        } else if redirect_hop_index > 0 {
                            cache.record_redirect_hops(u64::from(redirect_hop_index));
                            if response.status().is_success() {
                                if !carries_asset_access && !same_origin(&initial, &current) {
                                    cache.record_resolved(
                                        &initial,
                                        current.clone(),
                                        is_resign_attempt,
                                    );
                                } else {
                                    // Authenticated redirect targets (e.g. *.earthdatacloud.nasa.gov)
                                    // and same-origin endpoints must NOT strip credentials and must
                                    // NOT serialize concurrent workers behind `refresh_lock`.
                                    cache.mark_no_redirect_direct();
                                }
                            }
                        } else if response.status().is_success() {
                            cache.mark_no_redirect_direct();
                        }
                    }
                    drop(single_flight_refresh_guard.take());
                    break Some(response);
                }
                let response_status = response.status();
                if !allow_redirects {
                    let evidence = trusted_redirect_evidence(
                        &initial,
                        Some(&current),
                        Some(response_status),
                        Some(redirect_hop_index.saturating_add(1)),
                        "rejected",
                        "redirects_disabled",
                    );
                    return if capture_trusted_redirect_evidence {
                        ExactRangeSendOutcome::TrustedRedirectRejected {
                            request_count,
                            evidence,
                        }
                    } else {
                        ExactRangeSendOutcome::ProtocolRejected { request_count }
                    };
                }
                let Some(location) = response
                    .headers()
                    .get(LOCATION)
                    .and_then(|value| value.to_str().ok())
                else {
                    let evidence = trusted_redirect_evidence(
                        &initial,
                        Some(&current),
                        Some(response_status),
                        Some(redirect_hop_index.saturating_add(1)),
                        "rejected",
                        "missing_or_invalid_location",
                    );
                    return if capture_trusted_redirect_evidence {
                        ExactRangeSendOutcome::TrustedRedirectRejected {
                            request_count,
                            evidence,
                        }
                    } else {
                        ExactRangeSendOutcome::ProtocolRejected { request_count }
                    };
                };
                if !redirect_budget.try_claim() {
                    let evidence = trusted_redirect_evidence(
                        &initial,
                        Some(&current),
                        Some(response_status),
                        Some(redirect_hop_index.saturating_add(1)),
                        "rejected",
                        "hop_budget_exhausted",
                    );
                    return if capture_trusted_redirect_evidence {
                        ExactRangeSendOutcome::TrustedRedirectRejected {
                            request_count,
                            evidence,
                        }
                    } else {
                        ExactRangeSendOutcome::ProtocolRejected { request_count }
                    };
                }
                redirect_hop_index = redirect_hop_index.saturating_add(1);
                let Ok(candidate) = current.join(location) else {
                    let evidence = trusted_redirect_evidence(
                        &initial,
                        None,
                        Some(response_status),
                        Some(redirect_hop_index),
                        "rejected",
                        "malformed_location",
                    );
                    return if capture_trusted_redirect_evidence {
                        ExactRangeSendOutcome::TrustedRedirectRejected {
                            request_count,
                            evidence,
                        }
                    } else {
                        ExactRangeSendOutcome::ProtocolRejected { request_count }
                    };
                };
                let policy_allowed = asset.host_policy().map_or_else(
                    || {
                        crate::redirect_policy::default_redirect_target_allowed(
                            &initial, &candidate,
                        )
                    },
                    |policy| policy.allows_redirect(&initial, &candidate),
                );
                let scheme_allowed = redirect_scheme_allowed(&initial, &candidate);
                let range_allowed = range_url_allowed(asset, &candidate);
                let rejection_reason = if candidate == current {
                    "redirect_loop"
                } else if !scheme_allowed {
                    "scheme_transition_rejected"
                } else if !range_allowed || !policy_allowed {
                    "destination_policy_rejected"
                } else {
                    "redirect_accepted"
                };
                if candidate == current || !range_allowed || !scheme_allowed || !policy_allowed {
                    let evidence = trusted_redirect_evidence(
                        &initial,
                        Some(&candidate),
                        Some(response_status),
                        Some(redirect_hop_index),
                        "rejected",
                        rejection_reason,
                    );
                    return if capture_trusted_redirect_evidence {
                        ExactRangeSendOutcome::TrustedRedirectRejected {
                            request_count,
                            evidence,
                        }
                    } else {
                        ExactRangeSendOutcome::ProtocolRejected { request_count }
                    };
                }
                current = candidate;
            };
            if let Some(response) = response {
                let retryable = response.status() == StatusCode::TOO_MANY_REQUESTS
                    || response.status().is_server_error();
                if !retryable {
                    return ExactRangeSendOutcome::Response {
                        response,
                        request_count,
                    };
                }
                if attempt == maximum_attempts {
                    return ExactRangeSendOutcome::RetryableExhausted {
                        request_count,
                        diagnostic:
                            ExactRangeTransportDiagnostic::retryable_http_status_with_headers(
                                response.status().as_u16(),
                                response.headers(),
                            ),
                    };
                }
            }
            if wait_backoff(self.options.backoff, cancelled) {
                return ExactRangeSendOutcome::Cancelled { request_count };
            }
        }
        ExactRangeSendOutcome::RetryableExhausted {
            request_count,
            diagnostic: ExactRangeTransportDiagnostic::defensive_fallback(),
        }
    }

    fn send_with_controls<F, R>(
        &self,
        initial_url: &Url,
        resume_from: u64,
        if_range: Option<&str>,
        cancelled: &(dyn Fn() -> bool + Sync),
        apply_access: F,
        redirect_allowed: R,
    ) -> Result<Option<Response>, AttemptError>
    where
        F: FnMut(RequestBuilder, &Url) -> Result<RequestBuilder, AttemptError>,
        R: FnMut(&Url, &Url) -> bool,
    {
        let range_header = (resume_from > 0).then(|| format!("bytes={resume_from}-"));
        self.send_with_range_header(
            &self.active_streaming_client(),
            initial_url,
            range_header.as_deref(),
            if_range,
            cancelled,
            apply_access,
            redirect_allowed,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn send_with_range_header<F, R>(
        &self,
        client: &Client,
        initial_url: &Url,
        range_header: Option<&str>,
        if_range: Option<&str>,
        cancelled: &(dyn Fn() -> bool + Sync),
        apply_access: F,
        redirect_allowed: R,
    ) -> Result<Option<Response>, AttemptError>
    where
        F: FnMut(RequestBuilder, &Url) -> Result<RequestBuilder, AttemptError>,
        R: FnMut(&Url, &Url) -> bool,
    {
        self.send_with_range_header_ex(
            client,
            initial_url,
            range_header,
            if_range,
            false,
            cancelled,
            &|| false,
            apply_access,
            redirect_allowed,
            &auth_allowed_redirect,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn send_with_range_header_ex<F, R>(
        &self,
        client: &Client,
        initial_url: &Url,
        range_header: Option<&str>,
        if_range: Option<&str>,
        force_connection_close: bool,
        cancelled: &(dyn Fn() -> bool + Sync),
        paused: &(dyn Fn() -> bool + Sync),
        mut apply_access: F,
        mut redirect_allowed: R,
        can_carry_credentials: &(dyn Fn(&Url, &Url) -> bool + Sync),
    ) -> Result<Option<Response>, AttemptError>
    where
        F: FnMut(RequestBuilder, &Url) -> Result<RequestBuilder, AttemptError>,
        R: FnMut(&Url, &Url) -> bool,
    {
        // Keep origin domain profile fixed across redirects so CDN/S3 hops stay
        // accounted under the upstream provider's rate-limit budget.
        let origin_profile = self.effective_domain_profile(initial_url);
        let mut current_url = initial_url.clone();
        let mut redirect_budget = RedirectBudget::default();
        let mut left_initial_url = false;
        let mut returned_to_initial_url = false;
        let mut accepted_poll_budget = AcceptedPollBudget::new(
            self.options.max_accepted_polls,
            self.options.accepted_poll_timeout,
            Instant::now(),
        )
        .map_err(|_| AttemptError::bounded())?;
        loop {
            if cancelled() || paused() {
                return Ok(None);
            }
            if crate::asset_resolver::bhoonidhi::wait_for_bhoonidhi_rate_limit_window(
                &current_url,
                cancelled,
            ) {
                return Ok(None);
            }
            if origin_profile != DomainProfile::Generic
                && self
                    .effective_host_concurrency()
                    .sleep_profile_cooldown_pausable(origin_profile, cancelled, paused)
                    != CooldownWaitOutcome::Completed
            {
                return Ok(None);
            }
            let strip_on_hop = current_url != *initial_url
                && should_strip_credentials_on_redirect(initial_url, &current_url, |a, b| {
                    can_carry_credentials(a, b)
                });
            let mut builder = if strip_on_hop {
                self.uncredentialed_client()?.get(current_url.clone())
            } else {
                apply_access(client.get(current_url.clone()), &current_url)?
            };
            let auto_close = self.take_host_force_close(&current_url);
            if force_connection_close || auto_close {
                builder = builder.header(reqwest::header::CONNECTION, "close");
            }
            if let Some(range) = range_header {
                builder = builder
                    .header(RANGE, range)
                    .header(ACCEPT_ENCODING, "identity");
                if let Some(if_range) = if_range {
                    builder = builder.header(IF_RANGE, if_range);
                }
            }
            let proxy_dispatch = if !crate::redirect_policy::is_loopback_url(initial_url) {
                let proxy_policy = self.proxy_policy();
                let upstream_proxy_url =
                    crate::redirect_policy::resolve_effective_http_proxy_for_url(
                        proxy_policy,
                        &current_url,
                    );
                let with_cookies = !strip_on_hop
                    && (current_url == *initial_url
                        || can_carry_credentials(initial_url, &current_url));
                let dns_timeout = self
                    .options
                    .timeout
                    .clamp(Duration::from_secs(5), Duration::from_secs(10));
                let dns_result = self
                    .dns_resolver
                    .resolve_and_validate_url_typed(&current_url, dns_timeout);
                self.prepare_proxy_hop_dispatch(
                    proxy_policy,
                    upstream_proxy_url.as_deref(),
                    &current_url,
                    with_cookies,
                    dns_result,
                )?
            } else {
                ProxyHopDispatch::DirectOrClient
            };
            let send_result = match proxy_dispatch {
                ProxyHopDispatch::PinnedBridge(_guard, pinned_client) => {
                    let request = builder.build().map_err(AttemptError::transport)?;
                    pinned_client.execute(request)
                }
                ProxyHopDispatch::ValidatedHopClient(hop_client) => {
                    let request = builder.build().map_err(AttemptError::transport)?;
                    hop_client.execute(request)
                }
                ProxyHopDispatch::DirectOrClient => builder.send(),
            };
            let response = send_result.map_err(|error| {
                self.record_host_transport_error(
                    &current_url,
                    error.is_connect() || error.is_timeout(),
                );
                AttemptError::transport(error)
            })?;
            self.record_host_transport_success(&current_url);
            crate::asset_resolver::bhoonidhi::record_bhoonidhi_rate_limit_headers(
                response.url(),
                response.status().as_u16(),
                response.headers(),
            );
            if response.status() == StatusCode::ACCEPTED {
                accepted_poll_budget
                    .try_claim(Instant::now())
                    .map_err(|_| AttemptError::bounded())?;
                let delay = response
                    .headers()
                    .get(RETRY_AFTER)
                    .and_then(|value| value.to_str().ok())
                    .and_then(|value| value.trim().parse::<u64>().ok())
                    .map(|seconds| Duration::from_secs(seconds.min(300)))
                    .unwrap_or(self.options.backoff);
                drop(response);
                if wait_backoff(delay, cancelled) {
                    return Ok(None);
                }
                accepted_poll_budget
                    .check_deadline(Instant::now())
                    .map_err(|_| AttemptError::bounded())?;
                continue;
            }
            if !response.status().is_redirection() {
                return Ok(Some(response));
            }
            let Some(location) = response
                .headers()
                .get(LOCATION)
                .and_then(|value| value.to_str().ok())
            else {
                return Ok(Some(response));
            };
            if !redirect_budget.try_claim() {
                return Err(AttemptError::bounded());
            }
            let candidate = current_url.join(location).map_err(|_| {
                AttemptError::redirect_rejected(
                    initial_url,
                    None,
                    RedirectRejectionReason::InvalidLocation,
                )
            })?;
            let returns_to_initial = candidate == *initial_url;
            let one_oauth_return = returns_to_initial
                && current_url != *initial_url
                && left_initial_url
                && !returned_to_initial_url;
            let rejection_reason = if candidate == current_url {
                Some(RedirectRejectionReason::SelfRedirect)
            } else if !redirect_scheme_allowed(initial_url, &candidate) {
                Some(RedirectRejectionReason::SchemeRejected)
            } else if !redirect_allowed(initial_url, &candidate) {
                Some(RedirectRejectionReason::PolicyRejected)
            } else if returns_to_initial && !one_oauth_return {
                Some(RedirectRejectionReason::RepeatOauthReturn)
            } else {
                None
            };
            if let Some(reason) = rejection_reason {
                return Err(AttemptError::redirect_rejected(
                    initial_url,
                    Some(&candidate),
                    reason,
                ));
            }
            if returns_to_initial {
                returned_to_initial_url = true;
            } else {
                left_initial_url = true;
            }
            current_url = candidate;
        }
    }

    pub fn resolved_session(&self) -> ResolvedTransferSession {
        let mut session = ResolvedTransferSession::new(self.options.max_attempts)
            .expect("validated transfer options always create a resolved session");
        session.speed_collapse = crate::stream_health::SpeedCollapseWatchdog::new(
            self.engine_config.speed_collapse_config,
        );
        session
    }

    #[cfg(test)]
    fn with_speed_collapse_config_for_test(
        mut self,
        config: crate::stream_health::SpeedCollapseConfig,
    ) -> Self {
        self.engine_config.speed_collapse_config = config;
        self
    }

    #[cfg(test)]
    pub(crate) fn set_resolved_earthdata_session_endpoints_for_test(
        &mut self,
        token_url: &str,
        authorize_url: &str,
        cookie_scope_url: &str,
    ) -> Result<(), TransferRequestError> {
        self.resolved_earthdata_session_endpoints =
            ResolvedEarthdataSessionEndpoints::new(token_url, authorize_url, cookie_scope_url)?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn download_resolved(
        &self,
        request: &TransferRequest,
        asset: &ResolvedAsset,
        auth_refresh_policy: AuthRefreshPolicyId,
        session: &mut ResolvedTransferSession,
        cancelled: &(dyn Fn() -> bool + Sync),
        paused: &(dyn Fn() -> bool + Sync),
        progress: &mut dyn FnMut(TransferUpdate),
    ) -> ResolvedTransferResult {
        let result = self.download_resolved_inner(
            request,
            asset,
            auth_refresh_policy,
            None,
            session,
            cancelled,
            paused,
            progress,
        );
        self.clear_completed_checkpoint(request, session, result)
    }

    fn clear_completed_checkpoint(
        &self,
        request: &TransferRequest,
        session: &ResolvedTransferSession,
        result: ResolvedTransferResult,
    ) -> ResolvedTransferResult {
        if matches!(&result, ResolvedTransferResult::Finished(value)
            if matches!(value.outcome, DownloadOutcome::Completed | DownloadOutcome::Skipped))
        {
            if let Some(binding) = &session.recovery_identity {
                if PartCheckpoint::clear(&request.destination, binding).is_err() {
                    checkpoint_diagnostic(
                        "checkpoint_clear_failed",
                        "\"reason\":\"completion_cleanup_failed\"",
                    );
                }
            }
        }
        result
    }

    #[allow(clippy::too_many_arguments)]
    pub fn download_resolved_validated(
        &self,
        request: &TransferRequest,
        asset: &ResolvedAsset,
        auth_refresh_policy: AuthRefreshPolicyId,
        validation_plan: &ArtifactValidationPlan,
        session: &mut ResolvedTransferSession,
        cancelled: &(dyn Fn() -> bool + Sync),
        paused: &(dyn Fn() -> bool + Sync),
        progress: &mut dyn FnMut(TransferUpdate),
    ) -> ResolvedTransferResult {
        let result = self.download_resolved_inner(
            request,
            asset,
            auth_refresh_policy,
            Some(validation_plan),
            session,
            cancelled,
            paused,
            progress,
        );
        self.clear_completed_checkpoint(request, session, result)
    }

    #[allow(clippy::too_many_arguments)]
    fn download_resolved_inner(
        &self,
        request: &TransferRequest,
        asset: &ResolvedAsset,
        auth_refresh_policy: AuthRefreshPolicyId,
        validation_plan: Option<&ArtifactValidationPlan>,
        session: &mut ResolvedTransferSession,
        cancelled: &(dyn Fn() -> bool + Sync),
        paused: &(dyn Fn() -> bool + Sync),
        progress: &mut dyn FnMut(TransferUpdate),
    ) -> ResolvedTransferResult {
        let validation = CompletedArtifactValidationInvocation {
            registered: validation_plan.map(|plan| ArtifactValidationInvocation { plan, asset }),
            burst: BurstArtifactValidationKind::from_policy(auth_refresh_policy, asset),
        };
        if asset.method() != ResolvedMethod::Get
            || request.url != *asset.effective_url()
            || matches!(
                (request.expected_size, asset.expected_size()),
                (Some(left), Some(right)) if left != right
            )
        {
            return ResolvedTransferResult::Finished(resolved_failure(
                &request.destination,
                session.attempts_used(),
                "DL005",
                "解析后的下载资产与冻结任务不一致，未开始传输。",
                false,
            ));
        }

        let checksum = match asset.expected_checksum() {
            Some(checksum) => match ExpectedChecksum::new(&checksum.algorithm, &checksum.value) {
                Ok(checksum) => Some(checksum),
                Err(_) => {
                    let diagnostic = IntegrityDiagnostic {
                        subtype: IntegritySubtype::ResolvedChecksumInvalid,
                        response_status: IntegrityResponseStatusClass::Other,
                        resume: IntegrityResumeState::Fresh,
                        remote_total: IntegrityRemoteTotalPresence::Unknown,
                        size_relation: IntegritySizeRelation::Unknown,
                    };
                    let reason =
                        integrity_reason("解析后的下载校验信息无效，未生成最终文件。", diagnostic);
                    return ResolvedTransferResult::Finished(resolved_failure(
                        &request.destination,
                        session.attempts_used(),
                        "DL002",
                        &reason,
                        false,
                    ));
                }
            },
            None => None,
        };
        let expected_size = if resolved_size_is_remote_authoritative(
            auth_refresh_policy,
            asset,
            validation.burst,
        ) {
            None
        } else {
            request.expected_size.or(asset.expected_size())
        };

        // Fast skip when final destination is already complete and valid before staging setup.
        if let Ok(FilePreparation::SkipComplete { bytes }) = inspect_resolved_destination(
            &request.destination,
            expected_size,
            checksum.as_ref(),
            session.part_context(),
        ) {
            if let Err(error) = validate_completed_artifact(validation, &request.destination) {
                return ResolvedTransferResult::Finished(artifact_validation_failure(
                    bytes,
                    session.attempts_used(),
                    &error,
                ));
            }
            return ResolvedTransferResult::Finished(success(
                DownloadOutcome::Skipped,
                bytes,
                session.attempts_used(),
            ));
        }

        let effective_request_owned: Option<TransferRequest> = if let Some(staging_dir) = self
            .resolve_ssd_staging_dir(
                &request.destination,
                request.expected_size.or(asset.expected_size()),
            ) {
            let staged_dest = staging_target_path(&staging_dir, &request.destination);
            let required_bytes = request
                .expected_size
                .or(asset.expected_size())
                .unwrap_or(0)
                .saturating_sub(part_allocated_size(&staged_dest))
                .saturating_add(EXFAT_STAGING_HEADROOM_FLOOR_BYTES);
            if let Err(error) = check_ssd_staging_space(
                &*self.staging_free_space_probe,
                &staging_dir,
                required_bytes,
            ) {
                return ResolvedTransferResult::Finished(file_failure(
                    error,
                    session.attempts_used(),
                ));
            }
            let mut cloned = request.clone();
            cloned.destination = staged_dest;
            Some(cloned)
        } else {
            None
        };
        let effective_request = effective_request_owned.as_ref().unwrap_or(request);

        // Promotion may have completed immediately before a crash, leaving a
        // checkpoint but no part. Let the normal final-file validation run
        // before clearing that bound record; never treat the record as proof.
        let promoted_without_part = matches!(
            fs::symlink_metadata(part_path(&effective_request.destination)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound
        ) && fs::symlink_metadata(&request.destination).is_ok();
        if !promoted_without_part
            && !session.checkpoint_checked
            && session.identity.is_none()
            && asset.expected_checksum().is_none()
        {
            session.checkpoint_checked = true;
            if let Some(binding) = &session.recovery_identity {
                // For a remote-authoritative size (USGS D806 advisory
                // filesize), the saved total is validated against the real
                // response instead: the exact 206 Content-Range gate in
                // matches_response_range. The frozen advisory must not be
                // compared here (live B13 2026-10-31: advisory 957,283,399 vs
                // real 957,306,880 rejected a valid checkpoint).
                let expected_for_checkpoint = if resolved_size_is_remote_authoritative(
                    auth_refresh_policy,
                    asset,
                    validation.burst,
                ) {
                    None
                } else {
                    request.expected_size.or(asset.expected_size())
                };
                match PartCheckpoint::load(
                    &effective_request.destination,
                    binding,
                    expected_for_checkpoint,
                    cancelled,
                ) {
                    Ok(Some(saved)) => {
                        session.prior_response_validator = Some(saved.validator());
                        session.required_resume_offset = Some(saved.bytes);
                        session.recovered_checkpoint = Some(saved);
                    }
                    Ok(None) => {}
                    Err(_unprovable) => {
                        // An unprovable checkpoint is not authority to fail
                        // the USGS archive task: both the `.part` and its
                        // record are quarantined under a conflict name (never
                        // deleted, D3 owner rule 2026-10-18) and the transfer
                        // restarts cleanly from zero within the normal attempt
                        // budget. The MPC route keeps its verified fail-closed
                        // contract (issue #20); only an unquarantinable prefix
                        // fails closed here, because a fresh start would
                        // truncate surviving evidence.
                        if auth_refresh_policy != AuthRefreshPolicyId::UsgsM2mSignedUrlV1
                            || !checkpoint_quarantine_unprovable(&effective_request.destination)
                        {
                            return ResolvedTransferResult::Finished(file_failure(
                                DownloadFileError::RecoveryRequired,
                                session.attempts_used(),
                            ));
                        }
                    }
                }
            }
        }
        if !session.bind_request(request, asset) {
            let diagnostic = IntegrityDiagnostic {
                subtype: IntegritySubtype::ResolvedIdentityMismatch,
                response_status: IntegrityResponseStatusClass::Other,
                resume: IntegrityResumeState::Fresh,
                remote_total: IntegrityRemoteTotalPresence::Unknown,
                size_relation: IntegritySizeRelation::Unknown,
            };
            let reason = integrity_reason(
                "认证刷新后的任务或完整性身份发生变化，未继续传输。",
                diagnostic,
            );
            return ResolvedTransferResult::Finished(resolved_failure(
                &request.destination,
                session.attempts_used(),
                "DL002",
                &reason,
                false,
            ));
        }
        session.observe_initial_part(&effective_request.destination);
        let preparation = match inspect_resolved_for_session(
            session,
            &effective_request.destination,
            expected_size,
            checksum.as_ref(),
        ) {
            Ok(preparation) => preparation,
            Err(error) => {
                return ResolvedTransferResult::Finished(file_failure(
                    error,
                    session.attempts_used(),
                ));
            }
        };
        match preparation {
            FilePreparation::SkipComplete { bytes } => {
                if let Err(error) =
                    validate_completed_artifact(validation, &effective_request.destination)
                {
                    return ResolvedTransferResult::Finished(artifact_validation_failure(
                        bytes,
                        session.attempts_used(),
                        &error,
                    ));
                }
                return ResolvedTransferResult::Finished(success(
                    DownloadOutcome::Skipped,
                    bytes,
                    session.attempts_used(),
                ));
            }
            FilePreparation::FinalizePart { bytes } => {
                if let Err(error) = validate_completed_artifact(
                    validation,
                    &part_path(&effective_request.destination),
                ) {
                    if error.clears_part() {
                        remove_part(&effective_request.destination);
                    }
                    return ResolvedTransferResult::Finished(artifact_validation_failure(
                        bytes,
                        session.attempts_used(),
                        &error,
                    ));
                }
                let fin_result = if effective_request.destination != request.destination {
                    verify_and_hash_part(
                        &part_path(&effective_request.destination),
                        checksum.as_ref(),
                        expected_size,
                        IntegrityResponseStatusClass::Other,
                        IntegrityResumeState::Resume,
                        expected_size,
                        cancelled,
                    )
                    .and_then(|sha| {
                        self.finalize_and_promote(
                            &effective_request.destination,
                            &request.destination,
                            expected_size,
                            validation,
                            sha,
                            cancelled,
                        )
                    })
                } else {
                    finalize_part_cancellable(&request.destination, expected_size, Some(cancelled))
                        .map(|_| ())
                        .map_err(AttemptError::file)
                };
                return ResolvedTransferResult::Finished(match fin_result {
                    Ok(()) => success(DownloadOutcome::Completed, bytes, session.attempts_used()),
                    Err(err) if err.cancelled => {
                        interrupted(&effective_request.destination, session.attempts_used())
                    }
                    Err(err) => TransferResult {
                        outcome: DownloadOutcome::Failed,
                        bytes_written: 0,
                        attempt_count: session.attempts_used(),
                        failure: Some(err.failure),
                    },
                });
            }
            FilePreparation::Resume { .. } | FilePreparation::Restart => {}
        }
        if cancelled() {
            return ResolvedTransferResult::Finished(interrupted(
                &effective_request.destination,
                session.attempts_used(),
            ));
        }

        // The provider allows at most three simultaneous downloads per user/IP.
        // Acquire the process-wide permit only after local completion checks and
        // keep it alive through the complete response-body transfer.
        let _bhoonidhi_download_permit =
            if auth_refresh_policy == AuthRefreshPolicyId::BhoonidhiOAuthBearerV1 {
                match try_acquire_bhoonidhi_download_slot() {
                    Ok(permit) => Some(permit),
                    Err(BhoonidhiDownloadProbeError::Status(412)) => {
                        return ResolvedTransferResult::Finished(resolved_failure(
                            &request.destination,
                            session.attempts_used(),
                            "BHOONIDHI_CONCURRENCY_LIMIT",
                            "Bhoonidhi 当前同时下载数已达上限，请稍后重试。",
                            false,
                        ));
                    }
                    Err(_) => {
                        return ResolvedTransferResult::Finished(resolved_failure(
                            &request.destination,
                            session.attempts_used(),
                            "BHOONIDHI_TRANSFER_ADMISSION_FAILED",
                            "Bhoonidhi 下载并发闸门不可用，未开始传输。",
                            false,
                        ));
                    }
                }
            } else {
                None
            };

        let runtime_bearer = if asset.requires_earthdata_session() {
            let authorize = |builder: RequestBuilder| asset.apply_request_access(builder);
            match self.ensure_earthdata_session(&authorize, cancelled) {
                Ok(session) => Some(session),
                Err(failure) => {
                    let failure = if auth_refresh_policy
                        == AuthRefreshPolicyId::EarthdataBurstSessionV1
                        && failure.code == "DL004"
                    {
                        earthdata_session_cookie_required_failure()
                    } else {
                        failure
                    };
                    return ResolvedTransferResult::Finished(resolved_failure(
                        &request.destination,
                        session.attempts_used(),
                        &failure.code,
                        &failure.reason_zh,
                        failure.retryable,
                    ));
                }
            }
        } else {
            None
        };

        let progress_continuation_cap = self.options.max_attempts.saturating_mul(3);
        let mut last_failure = transient_failure();
        while let Some(attempt) = session.attempt_ledger.try_claim() {
            if cancelled() {
                return ResolvedTransferResult::Finished(interrupted(
                    &effective_request.destination,
                    attempt - 1,
                ));
            }
            if attempt > 1 {
                progress(TransferUpdate::PreparingRetry { attempt });
                if cancelled() {
                    return ResolvedTransferResult::Finished(interrupted(
                        &effective_request.destination,
                        attempt - 1,
                    ));
                }
            }
            let bytes_before = part_size(&effective_request.destination);
            let next_retry_after = match self.attempt_resolved(
                effective_request,
                &request.destination,
                asset,
                runtime_bearer.as_ref().map(|(token, _)| token),
                auth_refresh_policy,
                checksum.as_ref(),
                validation,
                session,
                attempt,
                cancelled,
                paused,
                progress,
            ) {
                Ok(result) => {
                    if let (ResolvedTransferResult::AuthRejected(_), Some((_, generation))) =
                        (&result, &runtime_bearer)
                    {
                        // The caller's single refresh then establishes one new
                        // session for every transfer instead of reusing this one.
                        self.invalidate_earthdata_session(*generation);
                    }
                    return self.clear_completed_checkpoint(effective_request, session, result);
                }
                Err(error) => {
                    if error.cancelled {
                        return ResolvedTransferResult::Finished(interrupted(
                            &effective_request.destination,
                            session.attempts_used(),
                        ));
                    }
                    if error.failure.reason_zh.contains("network_cause=") {
                        self.record_host_transport_error(&effective_request.url, true);
                    }
                    last_failure = error.failure;
                    if !apply_part_action(&effective_request.destination, error.part) {
                        return ResolvedTransferResult::Finished(part_set_aside_failure(
                            &effective_request.destination,
                            session.attempts_used(),
                        ));
                    }
                    if error.part == PartAction::SetAside {
                        session.forget_set_aside_part();
                    }
                    let made_progress = part_size(&effective_request.destination) > bytes_before;
                    if error.retryable
                        && error.part == PartAction::Keep
                        && made_progress
                        && self.options.max_attempts > 1
                        && !session.force_restart
                        && session.attempts_remaining() == 0
                        && session.attempts_used() < progress_continuation_cap
                    {
                        session.attempt_ledger.allow_one_more();
                    }
                    if !error.retryable || session.attempts_remaining() == 0 {
                        return ResolvedTransferResult::Finished(TransferResult {
                            outcome: DownloadOutcome::Failed,
                            bytes_written: part_size(&effective_request.destination),
                            attempt_count: session.attempts_used(),
                            failure: Some(last_failure),
                        });
                    }
                    error.retry_after_hint
                }
            };
            let base_delay = self.options.backoff.saturating_mul(attempt);
            let delay = next_retry_after.map_or(base_delay, |hint| base_delay.max(hint));
            if wait_backoff_pausable(delay, cancelled, paused) != CooldownWaitOutcome::Completed {
                return ResolvedTransferResult::Finished(interrupted(
                    &effective_request.destination,
                    session.attempts_used(),
                ));
            }
        }
        ResolvedTransferResult::Finished(TransferResult {
            outcome: DownloadOutcome::Failed,
            bytes_written: part_size(&effective_request.destination),
            attempt_count: session.attempts_used(),
            failure: Some(last_failure),
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn attempt_resolved(
        &self,
        request: &TransferRequest,
        final_destination: &Path,
        asset: &ResolvedAsset,
        runtime_bearer: Option<&SecretString>,
        auth_refresh_policy: AuthRefreshPolicyId,
        checksum: Option<&ExpectedChecksum>,
        validation: CompletedArtifactValidationInvocation<'_>,
        session: &mut ResolvedTransferSession,
        attempt: u32,
        cancelled: &(dyn Fn() -> bool + Sync),
        paused: &(dyn Fn() -> bool + Sync),
        progress: &mut dyn FnMut(TransferUpdate),
    ) -> Result<ResolvedTransferResult, AttemptError> {
        let remote_size_authoritative =
            resolved_size_is_remote_authoritative(auth_refresh_policy, asset, validation.burst);
        let advisory_size_hint = request.expected_size.or(asset.expected_size());
        let expected_size = if remote_size_authoritative {
            None
        } else {
            advisory_size_hint
        };
        let segmented_size_hint = expected_size.or(advisory_size_hint);
        let initial_url = asset.effective_url().clone();
        let classify_rejection = |resp: &Response| {
            let response_host_class = if asset
                .host_policy()
                .is_some_and(|policy| policy.allows_response_url(resp.url()))
            {
                ResponseHostClass::Approved
            } else {
                ResponseHostClass::Unapproved
            };
            let www_authenticate = resp
                .headers()
                .get(WWW_AUTHENTICATE)
                .map(|value| value.as_bytes());
            ResolvedTransferResult::AuthRejected(classify_auth_rejection(
                auth_refresh_policy,
                resp.status().as_u16(),
                response_host_class,
                runtime_bearer.map_or_else(
                    || asset.auth_kind(),
                    |_| crate::asset_resolver::ResolvedAuthKind::Bearer,
                ),
                www_authenticate,
            ))
        };

        let mut stall_reconnects: u32 = 0;
        let mut last_stall_bytes: u64 = 0;
        let mut zero_progress_stalls: u32 = 0;
        let mut is_stall_retry = false;

        loop {
            let preparation = inspect_resolved_for_session(
                session,
                &request.destination,
                expected_size,
                checksum,
            )
            .map_err(AttemptError::file)?;
            let mut resume_from = match preparation {
                FilePreparation::SkipComplete { bytes } => {
                    validate_completed_artifact(validation, &request.destination)
                        .map_err(AttemptError::artifact_validation)?;
                    return Ok(ResolvedTransferResult::Finished(success(
                        DownloadOutcome::Skipped,
                        bytes,
                        attempt - 1,
                    )));
                }
                FilePreparation::FinalizePart { bytes } => {
                    validate_completed_artifact(validation, &part_path(&request.destination))
                        .map_err(AttemptError::artifact_validation)?;
                    if request.destination != final_destination {
                        let sha = verify_and_hash_part(
                            &part_path(&request.destination),
                            checksum,
                            expected_size,
                            IntegrityResponseStatusClass::Other,
                            IntegrityResumeState::Resume,
                            expected_size,
                            cancelled,
                        )?;
                        self.finalize_and_promote(
                            &request.destination,
                            final_destination,
                            expected_size,
                            validation,
                            sha,
                            cancelled,
                        )?;
                    } else {
                        finalize_part_cancellable(
                            final_destination,
                            expected_size,
                            Some(cancelled),
                        )
                        .map_err(AttemptError::file)?;
                    }
                    return Ok(ResolvedTransferResult::Finished(success(
                        DownloadOutcome::Completed,
                        bytes,
                        attempt - 1,
                    )));
                }
                FilePreparation::Resume { offset } => offset,
                FilePreparation::Restart => 0,
            };

            let allow_resume_existing_meta =
                matches!(preparation, FilePreparation::Resume { .. }) && !session.force_restart;
            let mut prefetched_response: Option<(Response, Option<DomainConnectionPermit>)> = None;
            let resolved_auth_tag = format!(
                "resolved:{}:{}:{}:{}",
                auth_refresh_policy as u8,
                asset.auth_kind() as u8,
                asset.credential_fingerprint_sha256(),
                runtime_bearer
                    .map(|b| part_url_sha256(b.expose()))
                    .unwrap_or_default()
            );
            let part_identity_digest = part_url_identity_digest(&request.url, Some(session));
            if asset
                .host_policy()
                .is_some_and(|policy| policy.allows_response_url(&initial_url))
            {
                self.dns_resolver.allow_tun_fake_ip_url(&initial_url);
            }
            let resolved_can_carry_creds = |init: &Url, target: &Url| -> bool {
                asset.host_policy().is_some_and(|policy| {
                    policy.allows_authenticated_request_url(target)
                        && auth_allowed_redirect(init, target)
                })
            };
            if !is_stall_retry
                && self.should_attempt_segmented_with_authority(
                    &request.destination,
                    &request.url,
                    &part_identity_digest,
                    expected_size,
                    segmented_size_hint,
                    remote_size_authoritative,
                    resume_from,
                    allow_resume_existing_meta,
                )
            {
                let expected_remote_validator = asset.remote_validator().clone();
                match self.try_segmented_download_with_authority(
                    request,
                    final_destination,
                    &part_identity_digest,
                    expected_size,
                    segmented_size_hint,
                    remote_size_authoritative,
                    checksum,
                    validation,
                    attempt,
                    allow_resume_existing_meta,
                    Some(auth_refresh_policy),
                    Some(&expected_remote_validator),
                    Some(session),
                    &resolved_auth_tag,
                    cancelled,
                    paused,
                    progress,
                    &|builder, current_url| {
                        apply_resolved_asset_access_lazy(
                            asset,
                            &initial_url,
                            current_url,
                            runtime_bearer,
                            builder,
                            || self.uncredentialed_client(),
                        )
                    },
                    &|_, candidate| {
                        let allowed = resolved_redirect_allowed(
                            auth_refresh_policy,
                            asset.host_policy().map_or_else(
                                || {
                                    crate::redirect_policy::default_redirect_target_allowed(
                                        &initial_url,
                                        candidate,
                                    )
                                },
                                |policy| policy.allows_redirect(&initial_url, candidate),
                            ),
                        );
                        if allowed {
                            self.dns_resolver.allow_tun_fake_ip_url(candidate);
                        }
                        allowed
                    },
                    &resolved_can_carry_creds,
                )? {
                    SegmentedAttemptOutcome::Completed(result) => {
                        return Ok(ResolvedTransferResult::Finished(result));
                    }
                    SegmentedAttemptOutcome::AuthRejected(resp) => {
                        return Ok(classify_rejection(&resp));
                    }
                    SegmentedAttemptOutcome::FallbackWithFullResponse(resp, permit) => {
                        resume_from = 0;
                        prefetched_response = Some((resp, permit));
                    }
                    SegmentedAttemptOutcome::NotApplicable
                    | SegmentedAttemptOutcome::FallbackSingleStream => {}
                }
            }

            if prefetched_response.is_none()
                && resume_from > 0
                && PartMetaCheckpoint::load(&request.destination)
                    .is_some_and(|meta| meta.segmented.is_some())
            {
                if checksum.is_some() && session.recovered_checkpoint.is_none() {
                    return Err(AttemptError::resume_refused(
                        IntegrityDiagnostic::for_response(
                            IntegritySubtype::ResponsePreparation,
                            StatusCode::OK,
                            resume_from,
                            Some(expected_size),
                            IntegritySizeRelation::Unknown,
                        ),
                    ));
                }
                if session.required_resume_offset.is_some() {
                    return Err(AttemptError::file(DownloadFileError::IntegrityMismatch));
                }
                cleanup_segment_temp_files(&request.destination);
                PartMetaCheckpoint::clear(&request.destination);
                resume_from = 0;
            }

            let resolved_profile = self.effective_domain_profile(&request.url);
            let (response, single_overlap, mut single_stream_permit) = if let Some((resp, permit)) =
                prefetched_response
            {
                (resp, 0_u64, permit)
            } else {
                let permit = if resolved_profile != DomainProfile::Generic {
                    match self
                        .effective_host_concurrency()
                        .acquire_profile_permit_pausable(resolved_profile, cancelled, paused)
                    {
                        PermitWaitOutcome::Acquired(p) => Some(p),
                        PermitWaitOutcome::Paused | PermitWaitOutcome::Cancelled => {
                            return Ok(ResolvedTransferResult::Finished(interrupted(
                                &request.destination,
                                attempt,
                            )));
                        }
                    }
                } else {
                    None
                };
                let single_overlap = if resume_from > 0 && session.recovered_checkpoint.is_none() {
                    resume_from.min(self.engine_config.single_stream_resume_overlap_bytes)
                } else {
                    0
                };
                let request_offset = resume_from.saturating_sub(single_overlap);
                let if_range = session.prior_response_validator().and_then(if_range_value);
                if resume_from > 0 && resume_diagnostic_enabled() {
                    // Validator kind only; the raw ETag/date value is never printed.
                    eprintln!(
                            "INSAR_USGS_M2M_RESUME_DIAGNOSTIC {{\"event\":\"range_probe\",\"offset\":{request_offset},\"if_range\":\"{}\"}}",
                            if if_range.is_some() { "present" } else { "none" }
                        );
                }
                let response = self.send_with_controls(
                    &initial_url,
                    request_offset,
                    if_range,
                    cancelled,
                    |builder, current_url| {
                        apply_resolved_asset_access_lazy(
                            asset,
                            &initial_url,
                            current_url,
                            runtime_bearer,
                            builder,
                            || self.uncredentialed_client(),
                        )
                    },
                    |_, candidate| {
                        resolved_redirect_allowed(
                            auth_refresh_policy,
                            asset.host_policy().map_or_else(
                                || {
                                    crate::redirect_policy::default_redirect_target_allowed(
                                        &initial_url,
                                        candidate,
                                    )
                                },
                                |policy| policy.allows_redirect(&initial_url, candidate),
                            ),
                        )
                    },
                )?;
                let Some(response) = response else {
                    return Ok(ResolvedTransferResult::Finished(interrupted(
                        &request.destination,
                        attempt,
                    )));
                };
                (response, single_overlap, permit)
            };

            let status = response.status();
            if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
                return Ok(classify_rejection(&response));
            }
            if status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error() {
                let retry_after =
                    Self::bhoonidhi_aware_retry_after(&request.url, status, response.headers());
                if matches!(
                    status,
                    StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE
                ) {
                    self.effective_host_concurrency()
                        .record_pressure(&request.url, 1, retry_after);
                }
                return Err(AttemptError::transient_for_status(status, retry_after));
            }
            // A refused resume (416, or a full 200 that ignored Range) cannot
            // authorize deleting the prefix. With a service checksum and no
            // independently verified checkpoint, the prefix is kept under a
            // conflict name and a new transfer starts from zero, which the checksum
            // verifies. CDSE builds Sentinel-2 zips on the fly and stops honouring
            // Range about a minute after the original transfer.
            let refused_resume_restarts =
                resume_from > 0 && checksum.is_some() && session.recovered_checkpoint.is_none();
            if status == StatusCode::RANGE_NOT_SATISFIABLE {
                let diagnostic = IntegrityDiagnostic::for_response(
                    IntegritySubtype::RangeNotSatisfiable,
                    status,
                    resume_from,
                    None,
                    IntegritySizeRelation::Unknown,
                );
                return Err(if refused_resume_restarts {
                    AttemptError::resume_refused(diagnostic)
                } else {
                    AttemptError::integrity(false, diagnostic)
                });
            }
            if status.is_client_error() || status.is_redirection() {
                return Err(AttemptError::http_status(status));
            }
            if refused_resume_restarts && status == StatusCode::OK {
                return Err(AttemptError::resume_refused(
                    IntegrityDiagnostic::for_response(
                        IntegritySubtype::ResponsePreparation,
                        status,
                        resume_from,
                        None,
                        IntegritySizeRelation::Unknown,
                    ),
                ));
            }

            if !is_stall_retry {
                if let Some(saved) = &session.recovered_checkpoint {
                    let range = response
                        .headers()
                        .get(CONTENT_RANGE)
                        .and_then(|value| value.to_str().ok());
                    if status != StatusCode::PARTIAL_CONTENT
                        || !saved.matches_response_range(range, response.content_length())
                    {
                        // A malformed response is not authority to discard an independently
                        // verified local prefix. Reject before generic restart/cleanup logic.
                        return Err(AttemptError::integrity(
                            false,
                            IntegrityDiagnostic::for_response(
                                IntegritySubtype::ResponsePreparation,
                                status,
                                resume_from,
                                None,
                                IntegritySizeRelation::Unknown,
                            ),
                        ));
                    }
                }
            }
            let (preparation, remote_total) =
                prepare_response_file(resume_from, single_overlap, &response)?;
            if matches!((expected_size, remote_total), (Some(left), Some(right)) if left != right) {
                return Err(AttemptError::integrity(
                    false,
                    IntegrityDiagnostic::for_response(
                        IntegritySubtype::ExpectedRemoteTotalMismatch,
                        status,
                        resume_from,
                        Some(remote_total),
                        IntegritySizeRelation::Mismatch,
                    ),
                ));
            }
            let response_validator = response_validator(&response, remote_total);
            let validator_diagnostic = IntegrityDiagnostic::for_response(
                IntegritySubtype::ValidatorMismatch,
                status,
                resume_from,
                Some(remote_total),
                IntegritySizeRelation::between(expected_size, remote_total),
            );
            ensure_response_validator_compatible(
                asset.remote_validator(),
                &response_validator,
                validator_diagnostic,
            )?;
            if !is_stall_retry {
                if let Some(saved) = &session.recovered_checkpoint {
                    if status != StatusCode::PARTIAL_CONTENT {
                        return Err(AttemptError::integrity(false, validator_diagnostic));
                    }
                    // The probe asset is only verification input, built from this real
                    // response. It is never dispatched and carries no credential.
                    let mut observed =
                        ResolvedAsset::new(request.url.as_str(), ResolvedMethod::Get)
                            .map_err(|_| AttemptError::fatal())?
                            .with_expected_size(expected_size.or(remote_total))
                            .with_remote_validator(response_validator.clone());
                    if asset.remote_response_size_is_authoritative() {
                        // Carry the real asset's size authority onto the probe asset:
                        // the request may hold a frozen advisory size (USGS D806)
                        // that legitimately differs from the real object.
                        observed = observed.with_remote_response_size_authority();
                    }
                    let mut verification =
                        ResolvedTransferSession::new(1).map_err(|_| AttemptError::fatal())?;
                    verification
                        .resume_verified_part(
                            request,
                            &observed,
                            &saved.validator(),
                            saved.bytes,
                            &saved.prefix_sha256,
                            cancelled,
                        )
                        .map_err(AttemptError::file)?;
                }
            }
            let checkpoint = session
                .recovery_identity
                .clone()
                .map(|binding| (binding, response_validator.clone()));
            session.record_response_validator(response_validator, validator_diagnostic)?;
            let expected = expected_size.or(remote_total);
            self.recheck_ssd_staging_headroom(
                &request.destination,
                final_destination,
                remote_total,
                expected_size,
            )?;
            let mut part_opened = false;
            let stream_result = self.stream_response_to_part(
                request,
                final_destination,
                &part_identity_digest,
                attempt,
                preparation,
                single_overlap,
                expected,
                remote_total,
                IntegrityResumeState::from_offset(resume_from),
                response,
                checksum,
                validation,
                false,
                cancelled,
                paused,
                progress,
                checkpoint
                    .as_ref()
                    .map(|(binding, validator)| (binding.as_str(), validator)),
                &mut || part_opened = true,
                &mut session.speed_collapse,
                Some(&mut single_stream_permit),
                resolved_profile,
            );
            if part_opened {
                session.mark_part_opened();
            }
            match stream_result {
                Ok(result) => {
                    if result.outcome == DownloadOutcome::Completed {
                        self.effective_host_concurrency()
                            .record_clean_completion(&request.url);
                    }
                    return Ok(ResolvedTransferResult::Finished(result));
                }
                Err(err) if err.stall_resume_offset.is_some() => {
                    self.effective_host_concurrency().stall(&request.url);
                    let offset = err.stall_resume_offset.unwrap_or(0);
                    let advanced_bytes = offset.saturating_sub(last_stall_bytes);
                    if offset > last_stall_bytes || !is_stall_retry {
                        zero_progress_stalls = 0;
                        last_stall_bytes = offset;
                        if is_stall_retry && advanced_bytes >= 256 * 1024 {
                            stall_reconnects = 1;
                        } else {
                            stall_reconnects += 1;
                        }
                    } else {
                        zero_progress_stalls += 1;
                    }
                    if stall_reconnects > self.engine_config.max_stall_reconnects
                        || zero_progress_stalls > 2
                    {
                        return Err(AttemptError::stall_exhausted(
                            stall_reconnects,
                            zero_progress_stalls,
                        ));
                    }
                    if zero_progress_stalls > 0 {
                        self.record_host_transport_error(&request.url, true);
                    }
                    self.stall_reconnect_count.fetch_add(1, Ordering::Relaxed);
                    progress(TransferUpdate::StallReconnect { attempt });
                    is_stall_retry = true;
                    let exponent = stall_reconnects.saturating_sub(1).min(4);
                    let jitter_ms =
                        (offset ^ u64::from(attempt) ^ u64::from(stall_reconnects)) % 100;
                    let delay = Duration::from_millis(25_u64 * (1_u64 << exponent) + jitter_ms);
                    if wait_backoff(delay, cancelled) {
                        return Ok(ResolvedTransferResult::Finished(interrupted(
                            &request.destination,
                            attempt,
                        )));
                    }
                    continue;
                }
                Err(err) => return Err(err),
            }
        }
    }

    pub(crate) fn default_burst_auth_endpoints(&self) -> BurstAuthEndpoints {
        BurstAuthEndpoints {
            token_url: self.resolved_earthdata_session_endpoints.token_url.clone(),
            authorize_url: self
                .resolved_earthdata_session_endpoints
                .authorize_url
                .clone(),
            cookie_scope_url: self
                .resolved_earthdata_session_endpoints
                .cookie_scope_url
                .clone(),
        }
    }

    pub(crate) fn has_burst_session_cookie(&self, endpoints: &BurstAuthEndpoints) -> bool {
        self.cookie_jar
            .cookies(&endpoints.cookie_scope_url)
            .and_then(|value| value.to_str().ok().map(str::to_owned))
            .is_some_and(|value| {
                value.split(';').any(|cookie| {
                    cookie
                        .trim()
                        .split_once('=')
                        .is_some_and(|(name, content)| {
                            name == "asf-urs" && !content.trim().is_empty()
                        })
                })
            })
    }

    /// Sends a lightweight non-following `Range: bytes=0-0` probe against an
    /// ASF Burst endpoint so cold assets enter asynchronous `202 Accepted` S3
    /// extraction ahead of time without fetching S3 body bytes or touching disk.
    pub fn prewarm_burst_extraction_once(
        &self,
        asset: &ResolvedAsset,
        auth: Option<&TransferAuth>,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<BurstPrewarmOutcome, String> {
        let endpoints = self.default_burst_auth_endpoints();
        self.prewarm_burst_extraction_once_with_endpoints(asset, auth, &endpoints, cancelled)
    }

    pub(crate) fn prewarm_burst_extraction_once_with_endpoints(
        &self,
        asset: &ResolvedAsset,
        auth: Option<&TransferAuth>,
        burst_endpoints: &BurstAuthEndpoints,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<BurstPrewarmOutcome, String> {
        if cancelled() {
            return Ok(BurstPrewarmOutcome::Cancelled);
        }
        let target_url = asset.effective_url();
        if let Some(policy) = asset.host_policy() {
            if !policy.allows_authenticated_request_url(target_url) {
                return Ok(BurstPrewarmOutcome::Skipped(0));
            }
        } else if (matches!(
            auth,
            Some(TransferAuth::Bearer(_) | TransferAuth::Basic { .. })
        ) || asset.auth_kind() != crate::asset_resolver::ResolvedAuthKind::None)
            && !crate::redirect_policy::is_loopback_url(target_url)
            && !crate::asset_resolver::ResolvedHostPolicy::EarthdataAsfV1
                .allows_authenticated_request_url(target_url)
        {
            return Ok(BurstPrewarmOutcome::Skipped(0));
        }
        if let Some(basic_auth @ TransferAuth::Basic { .. }) = auth {
            if !self.has_burst_session_cookie(burst_endpoints) {
                match self.establish_burst_session_cancellable(
                    basic_auth,
                    burst_endpoints,
                    cancelled,
                ) {
                    Ok(()) => {}
                    Err(_) if cancelled() => return Ok(BurstPrewarmOutcome::Cancelled),
                    Err(_) => return Ok(BurstPrewarmOutcome::AuthRequired),
                }
            }
        }
        let client = self.range_client();
        let builder = match auth {
            Some(TransferAuth::Bearer(secret)) => asset
                .apply_request_access_with_bearer(client.get(target_url.clone()), secret.expose()),
            Some(TransferAuth::Basic { .. }) | Some(TransferAuth::None) => {
                asset.apply_non_authorization_access(client.get(target_url.clone()))
            }
            None if asset.auth_kind() == crate::asset_resolver::ResolvedAuthKind::Basic => {
                if !self.has_burst_session_cookie(burst_endpoints) {
                    return Ok(BurstPrewarmOutcome::AuthRequired);
                }
                asset.apply_non_authorization_access(client.get(target_url.clone()))
            }
            None => asset.apply_request_access(client.get(target_url.clone())),
        }
        .header(RANGE, "bytes=0-0")
        .header(ACCEPT_ENCODING, "identity");
        let response = builder.send().map_err(|err| err.to_string())?;
        let status = response.status();
        let retry_after = response
            .headers()
            .get(RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(crate::transient_retry::parse_retry_after_header);
        if status == StatusCode::ACCEPTED {
            return Ok(BurstPrewarmOutcome::ExtractionTriggered { retry_after });
        }
        if status.is_redirection() {
            let location = response
                .headers()
                .get(LOCATION)
                .and_then(|value| value.to_str().ok());
            return Ok(classify_burst_prewarm_redirect(
                target_url, status, location,
            ));
        }
        if status == StatusCode::PARTIAL_CONTENT || status == StatusCode::OK {
            return Ok(BurstPrewarmOutcome::AlreadyWarm);
        }
        if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
            return Ok(BurstPrewarmOutcome::AuthRequired);
        }
        if status == StatusCode::TOO_MANY_REQUESTS || status == StatusCode::SERVICE_UNAVAILABLE {
            let cooldown = retry_after
                .unwrap_or(Duration::from_secs(30))
                .max(Duration::from_secs(15));
            return Ok(BurstPrewarmOutcome::RateLimited { cooldown });
        }
        Ok(BurstPrewarmOutcome::Skipped(status.as_u16()))
    }

    pub fn establish_burst_session(
        &self,
        auth: &TransferAuth,
        endpoints: &BurstAuthEndpoints,
    ) -> Result<(), BurstSessionError> {
        self.establish_burst_session_cancellable(auth, endpoints, &|| false)
    }

    pub fn establish_burst_session_cancellable(
        &self,
        auth: &TransferAuth,
        endpoints: &BurstAuthEndpoints,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<(), BurstSessionError> {
        let TransferAuth::Basic { username, password } = auth else {
            return Err(BurstSessionError::CookieRequired);
        };
        if cancelled() {
            return Err(BurstSessionError::Remote);
        }
        let token_response = self
            .active_streaming_client()
            .post(endpoints.token_url.clone())
            .basic_auth(username.expose(), Some(password.expose()))
            .send()
            .map_err(|_| BurstSessionError::Remote)?;
        if matches!(
            token_response.status(),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
        ) {
            return Err(BurstSessionError::CredentialRejected);
        }
        if !token_response.status().is_success() {
            return Err(BurstSessionError::Remote);
        }
        drop(token_response);

        let initial = endpoints.authorize_url.clone();
        let mut current = initial.clone();
        let mut redirect_budget = RedirectBudget::default();
        loop {
            if cancelled() {
                return Err(BurstSessionError::Remote);
            }
            let mut builder = self.active_streaming_client().get(current.clone());
            if current == initial || auth_allowed_redirect(&initial, &current) {
                builder = builder.basic_auth(username.expose(), Some(password.expose()));
            }
            let response = builder.send().map_err(|_| BurstSessionError::Remote)?;
            if matches!(
                response.status(),
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
            ) {
                return Err(BurstSessionError::CredentialRejected);
            }
            if response.status().is_redirection() {
                let location = response
                    .headers()
                    .get(LOCATION)
                    .and_then(|value| value.to_str().ok())
                    .ok_or(BurstSessionError::Remote)?;
                if !redirect_budget.try_claim() {
                    return Err(BurstSessionError::Remote);
                }
                let next = current
                    .join(location)
                    .map_err(|_| BurstSessionError::Remote)?;
                if !auth_allowed_redirect(&initial, &next) {
                    return Err(BurstSessionError::Remote);
                }
                current = next;
                continue;
            }
            if !response.status().is_success() {
                return Err(BurstSessionError::Remote);
            }
            break;
        }

        let has_cookie = self
            .cookie_jar
            .cookies(&endpoints.cookie_scope_url)
            .and_then(|value| value.to_str().ok().map(str::to_owned))
            .is_some_and(|value| {
                value.split(';').any(|cookie| {
                    cookie
                        .trim()
                        .split_once('=')
                        .is_some_and(|(name, content)| name == "asf-urs" && !content.is_empty())
                })
            });
        if !has_cookie {
            return Err(BurstSessionError::CookieRequired);
        }
        Ok(())
    }

    pub fn download(
        &self,
        request: &TransferRequest,
        cancelled: &(dyn Fn() -> bool + Sync),
        paused: &(dyn Fn() -> bool + Sync),
        progress: &mut dyn FnMut(TransferUpdate),
    ) -> TransferResult {
        self.download_authenticated(request, &TransferAuth::None, cancelled, paused, progress)
    }

    pub fn download_authenticated(
        &self,
        request: &TransferRequest,
        auth: &TransferAuth,
        cancelled: &(dyn Fn() -> bool + Sync),
        paused: &(dyn Fn() -> bool + Sync),
        progress: &mut dyn FnMut(TransferUpdate),
    ) -> TransferResult {
        let url_digest = canonical_part_url_sha256(request.url.as_str());
        let preparation = match if request.strict_part_context {
            inspect_destination_verified(
                &request.destination,
                request.expected_size,
                request.checksum.as_ref(),
                &url_digest,
            )
        } else {
            inspect_destination(&request.destination, request.expected_size)
        } {
            Ok(preparation) => preparation,
            Err(error) => return file_failure(error, 0),
        };
        match preparation {
            FilePreparation::SkipComplete { bytes } => {
                return success(DownloadOutcome::Skipped, bytes, 0);
            }
            FilePreparation::FinalizePart { bytes } => {
                return match finalize_verified_part(
                    &request.destination,
                    request.expected_size,
                    request.checksum.as_ref(),
                    request.strict_part_context,
                    cancelled,
                ) {
                    Ok(_) => success(DownloadOutcome::Completed, bytes, 0),
                    Err(error) if error.cancelled => interrupted(&request.destination, 0),
                    Err(error) => TransferResult {
                        outcome: DownloadOutcome::Failed,
                        bytes_written: part_size(&request.destination),
                        attempt_count: 0,
                        failure: Some(error.failure),
                    },
                };
            }
            FilePreparation::Resume { .. } | FilePreparation::Restart => {}
        }
        if cancelled() {
            return interrupted(&request.destination, 0);
        }

        let effective_request_owned: Option<TransferRequest> = if let Some(staging_dir) =
            self.resolve_ssd_staging_dir(&request.destination, request.expected_size)
        {
            let staged_dest = staging_target_path(&staging_dir, &request.destination);
            let required_bytes = request
                .expected_size
                .unwrap_or(0)
                .saturating_sub(part_allocated_size(&staged_dest))
                .saturating_add(EXFAT_STAGING_HEADROOM_FLOOR_BYTES);
            if let Err(error) = check_ssd_staging_space(
                &*self.staging_free_space_probe,
                &staging_dir,
                required_bytes,
            ) {
                return file_failure(error, 0);
            }
            let mut cloned = request.clone();
            cloned.destination = staged_dest;
            Some(cloned)
        } else {
            None
        };
        let effective_request = effective_request_owned.as_ref().unwrap_or(request);

        let mut last_failure = transient_failure();
        let mut speed_collapse = crate::stream_health::SpeedCollapseWatchdog::new(
            self.engine_config.speed_collapse_config,
        );
        let base_max_attempts = self.options.max_attempts;
        let progress_continuation_cap = base_max_attempts.saturating_mul(3);
        let mut allowed_attempts = base_max_attempts;
        let mut attempt = 0_u32;
        while attempt < allowed_attempts {
            attempt += 1;
            if cancelled() {
                return interrupted(&effective_request.destination, attempt - 1);
            }
            if attempt > 1 {
                progress(TransferUpdate::PreparingRetry { attempt });
                if cancelled() {
                    return interrupted(&effective_request.destination, attempt - 1);
                }
            }
            let bytes_before = part_size(&effective_request.destination);
            let next_retry_after = match self.attempt(
                effective_request,
                &request.destination,
                auth,
                attempt,
                cancelled,
                paused,
                progress,
                &mut speed_collapse,
            ) {
                Ok(result) => return result,
                Err(error) => {
                    if error.cancelled {
                        return interrupted(&effective_request.destination, attempt);
                    }
                    if error.failure.reason_zh.contains("network_cause=") {
                        self.record_host_transport_error(&effective_request.url, true);
                    }
                    last_failure = error.failure;
                    if !apply_part_action(&effective_request.destination, error.part) {
                        return part_set_aside_failure(&effective_request.destination, attempt);
                    }
                    let made_progress = part_size(&effective_request.destination) > bytes_before;
                    if error.retryable
                        && error.part == PartAction::Keep
                        && made_progress
                        && base_max_attempts > 1
                        && attempt == allowed_attempts
                        && attempt < progress_continuation_cap
                    {
                        allowed_attempts = allowed_attempts.saturating_add(1);
                    }
                    if !error.retryable || attempt == allowed_attempts {
                        return TransferResult {
                            outcome: DownloadOutcome::Failed,
                            bytes_written: part_size(&effective_request.destination),
                            attempt_count: attempt,
                            failure: Some(last_failure),
                        };
                    }
                    error.retry_after_hint
                }
            };
            let base_delay = self.options.backoff.saturating_mul(attempt);
            let delay = next_retry_after.map_or(base_delay, |hint| base_delay.max(hint));
            if wait_backoff_pausable(delay, cancelled, paused) != CooldownWaitOutcome::Completed {
                return interrupted(&effective_request.destination, attempt);
            }
        }
        TransferResult {
            outcome: DownloadOutcome::Failed,
            bytes_written: part_size(&effective_request.destination),
            attempt_count: attempt,
            failure: Some(last_failure),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn attempt(
        &self,
        request: &TransferRequest,
        final_destination: &Path,
        auth: &TransferAuth,
        attempt: u32,
        cancelled: &(dyn Fn() -> bool + Sync),
        paused: &(dyn Fn() -> bool + Sync),
        progress: &mut dyn FnMut(TransferUpdate),
        speed_collapse: &mut crate::stream_health::SpeedCollapseWatchdog,
    ) -> Result<TransferResult, AttemptError> {
        let initial_url = request.url.clone();
        let mut stall_reconnects: u32 = 0;
        let mut last_stall_bytes: u64 = 0;
        let mut zero_progress_stalls: u32 = 0;
        let mut is_stall_retry = false;

        loop {
            let part_identity_digest = canonical_part_url_sha256(request.url.as_str());
            let preparation = if request.strict_part_context {
                inspect_destination_verified(
                    &request.destination,
                    request.expected_size,
                    request.checksum.as_ref(),
                    &part_identity_digest,
                )
            } else {
                inspect_destination(&request.destination, request.expected_size)
            }
            .map_err(AttemptError::file)?;
            let mut resume_from = match preparation {
                FilePreparation::SkipComplete { bytes } => {
                    return Ok(success(DownloadOutcome::Skipped, bytes, attempt - 1));
                }
                FilePreparation::FinalizePart { bytes } => {
                    let sha = verify_and_hash_part(
                        &part_path(&request.destination),
                        request.checksum.as_ref(),
                        request.expected_size,
                        IntegrityResponseStatusClass::Other,
                        IntegrityResumeState::Resume,
                        request.expected_size,
                        cancelled,
                    )?;
                    let landed_sha = sha.clone();
                    if request.destination != final_destination {
                        self.finalize_and_promote(
                            &request.destination,
                            final_destination,
                            request.expected_size,
                            CompletedArtifactValidationInvocation::none(),
                            sha,
                            cancelled,
                        )?;
                    } else {
                        finalize_part_with_sha256_cancellable(
                            final_destination,
                            request.expected_size,
                            &sha,
                            Some(cancelled),
                        )
                        .map_err(AttemptError::file)?;
                    }
                    if request.strict_part_context {
                        write_sha256_sidecar(final_destination, &landed_sha);
                    }
                    return Ok(success(DownloadOutcome::Completed, bytes, attempt - 1));
                }
                FilePreparation::Resume { offset } => offset,
                FilePreparation::Restart => 0,
            };

            let allow_resume_existing_meta = matches!(preparation, FilePreparation::Resume { .. });
            let mut prefetched_response: Option<(Response, Option<DomainConnectionPermit>)> = None;
            let legacy_auth_tag = match auth {
                TransferAuth::None => "anon".to_owned(),
                TransferAuth::Bearer(t) => format!("bearer:{}", part_url_sha256(t.expose())),
                TransferAuth::Basic { username, password } => {
                    format!(
                        "basic:{}",
                        part_url_sha256(&format!("{}:{}", username.expose(), password.expose()))
                    )
                }
            };
            // Strict (checksum-verified) transfers now use segmented HTTP Range
            // concurrency safely: sidecars persist verification context and the
            // completed `.part` is verified via `verify_and_hash_part` before
            // atomic promotion and `.sha256` sidecar publication.
            let probe_unknown =
                request.expected_size.is_none() && request.probe_unknown_size_for_segmented;
            let initial_profile = self.effective_domain_profile(&initial_url);
            if request
                .host_allowlist
                .as_ref()
                .is_some_and(|allow| allow(&initial_url))
            {
                self.dns_resolver.allow_tun_fake_ip_url(&initial_url);
            }
            let hop_redirect_allowed = |init: &Url, cand: &Url| -> bool {
                if !crate::redirect_policy::redirect_target_hygiene_allowed(init, cand) {
                    return false;
                }
                if crate::redirect_policy::is_loopback_url(init)
                    && crate::redirect_policy::is_loopback_url(cand)
                {
                    return true;
                }
                if let Some(ref redirect_allow) = request.redirect_host_allowlist {
                    let allowed = redirect_allow(cand);
                    if allowed {
                        self.dns_resolver.allow_tun_fake_ip_url(cand);
                    }
                    return allowed;
                }
                if let Some(ref custom) = request.host_allowlist {
                    let allowed = custom(cand);
                    if allowed {
                        self.dns_resolver.allow_tun_fake_ip_url(cand);
                    }
                    return allowed;
                }
                crate::redirect_policy::default_redirect_target_allowed(init, cand)
            };
            let should_send_auth = |current_url: &Url| -> bool {
                if matches!(auth, TransferAuth::None) {
                    return false;
                }
                if crate::redirect_policy::is_loopback_url(&initial_url) {
                    return same_origin(&initial_url, current_url);
                }
                if is_third_party_object_storage_host(current_url) {
                    return false;
                }
                if !can_send_auth_on_url(current_url, initial_profile) {
                    return false;
                }
                *current_url == initial_url
                    || !should_strip_credentials_on_redirect(
                        &initial_url,
                        current_url,
                        auth_allowed_redirect,
                    )
            };
            if !is_stall_retry
                && self.should_attempt_segmented_with_authority(
                    &request.destination,
                    &request.url,
                    &part_identity_digest,
                    request.expected_size,
                    None,
                    probe_unknown,
                    resume_from,
                    allow_resume_existing_meta,
                )
            {
                match self.try_segmented_download_with_authority(
                    request,
                    final_destination,
                    &part_identity_digest,
                    request.expected_size,
                    None,
                    probe_unknown,
                    request.checksum.as_ref(),
                    CompletedArtifactValidationInvocation::none(),
                    attempt,
                    allow_resume_existing_meta,
                    None,
                    None,
                    None,
                    &legacy_auth_tag,
                    cancelled,
                    paused,
                    progress,
                    &|builder, current_url| {
                        if matches!(auth, TransferAuth::None)
                            && same_origin(&initial_url, current_url)
                        {
                            return Ok(builder);
                        }
                        if should_send_auth(current_url) {
                            Ok(match auth {
                                TransferAuth::None => builder,
                                TransferAuth::Bearer(token) => builder.bearer_auth(token.expose()),
                                TransferAuth::Basic { username, password } => {
                                    builder.basic_auth(username.expose(), Some(password.expose()))
                                }
                            })
                        } else {
                            Ok(self.uncredentialed_client()?.get(current_url.clone()))
                        }
                    },
                    &hop_redirect_allowed,
                    &auth_allowed_redirect,
                )? {
                    SegmentedAttemptOutcome::Completed(result) => return Ok(result),
                    SegmentedAttemptOutcome::AuthRejected(resp) => {
                        return Err(AttemptError::credential_for_status(
                            resp.status(),
                            initial_profile,
                        ));
                    }
                    SegmentedAttemptOutcome::FallbackWithFullResponse(resp, permit) => {
                        resume_from = 0;
                        prefetched_response = Some((resp, permit));
                    }
                    SegmentedAttemptOutcome::NotApplicable
                    | SegmentedAttemptOutcome::FallbackSingleStream => {}
                }
            }

            if prefetched_response.is_none()
                && resume_from > 0
                && PartMetaCheckpoint::load(&request.destination)
                    .is_some_and(|meta| meta.segmented.is_some())
            {
                cleanup_segment_temp_files(&request.destination);
                PartMetaCheckpoint::clear(&request.destination);
                resume_from = 0;
            }

            // A strict (checksum-verified) resume sends If-Range with the
            // recorded entity validator so a changed remote returns a full 200
            // response instead of splicing new bytes onto a stale prefix. A
            // missing or weak ETag can never protect that append: discard the
            // recorded prefix and restart from byte zero.
            let resume_if_range = if resume_from > 0 && request.strict_part_context {
                let strong = PartMetaCheckpoint::load(&request.destination)
                    .and_then(|meta| meta.etag)
                    .filter(|etag| crate::resolved_part_checkpoint::strong_etag(etag));
                if strong.is_none() {
                    remove_part(&request.destination);
                    continue;
                }
                strong
            } else {
                None
            };

            let legacy_profile = self.effective_domain_profile(&request.url);
            let (response, single_overlap, mut single_stream_permit) = if let Some((resp, permit)) =
                prefetched_response
            {
                (resp, 0_u64, permit)
            } else {
                let permit = if legacy_profile != DomainProfile::Generic {
                    match self
                        .effective_host_concurrency()
                        .acquire_profile_permit_pausable(legacy_profile, cancelled, paused)
                    {
                        PermitWaitOutcome::Acquired(p) => Some(p),
                        PermitWaitOutcome::Paused | PermitWaitOutcome::Cancelled => {
                            return Ok(interrupted(&request.destination, attempt));
                        }
                    }
                } else {
                    None
                };
                let single_overlap = if resume_from > 0 {
                    resume_from.min(self.engine_config.single_stream_resume_overlap_bytes)
                } else {
                    0
                };
                let request_offset = resume_from.saturating_sub(single_overlap);
                let response = self.send_with_controls(
                    &initial_url,
                    request_offset,
                    resume_if_range.as_deref(),
                    cancelled,
                    |builder, current_url| {
                        if matches!(auth, TransferAuth::None)
                            && same_origin(&initial_url, current_url)
                        {
                            return Ok(builder);
                        }
                        if should_send_auth(current_url) {
                            Ok(match auth {
                                TransferAuth::None => builder,
                                TransferAuth::Bearer(token) => builder.bearer_auth(token.expose()),
                                TransferAuth::Basic { username, password } => {
                                    builder.basic_auth(username.expose(), Some(password.expose()))
                                }
                            })
                        } else {
                            Ok(self.uncredentialed_client()?.get(current_url.clone()))
                        }
                    },
                    hop_redirect_allowed,
                )?;
                let Some(response) = response else {
                    return Ok(interrupted(&request.destination, attempt));
                };
                if resume_from > 0
                    && request.strict_part_context
                    && response.status() == StatusCode::OK
                {
                    // The remote object changed (or ignored our Range): the
                    // recorded prefix is stale. Discard `.part` and restart the
                    // verified transfer from byte zero.
                    remove_part(&request.destination);
                    continue;
                }
                if resume_from > 0
                    && request.strict_part_context
                    && response.status() == StatusCode::PARTIAL_CONTENT
                {
                    // A 206 may only be appended when its strong ETag still
                    // matches the If-Range validator we sent; a missing or
                    // changed validator means the prefix cannot be trusted.
                    let response_strong = response
                        .headers()
                        .get(reqwest::header::ETAG)
                        .and_then(|value| value.to_str().ok())
                        .filter(|etag| crate::resolved_part_checkpoint::strong_etag(etag));
                    if response_strong.is_none() || response_strong != resume_if_range.as_deref() {
                        remove_part(&request.destination);
                        continue;
                    }
                }
                (response, single_overlap, permit)
            };

            match self.consume_response(
                request,
                final_destination,
                attempt,
                resume_from,
                single_overlap,
                response,
                cancelled,
                paused,
                progress,
                speed_collapse,
                Some(&mut single_stream_permit),
                legacy_profile,
            ) {
                Ok(result) => return Ok(result),
                Err(err) if err.stall_resume_offset.is_some() => {
                    self.effective_host_concurrency().stall(&request.url);
                    let offset = err.stall_resume_offset.unwrap_or(0);
                    let advanced_bytes = offset.saturating_sub(last_stall_bytes);
                    if offset > last_stall_bytes || !is_stall_retry {
                        zero_progress_stalls = 0;
                        last_stall_bytes = offset;
                        if is_stall_retry && advanced_bytes >= 256 * 1024 {
                            stall_reconnects = 1;
                        } else {
                            stall_reconnects += 1;
                        }
                    } else {
                        zero_progress_stalls += 1;
                    }
                    if stall_reconnects > self.engine_config.max_stall_reconnects
                        || zero_progress_stalls > 2
                    {
                        return Err(AttemptError::stall_exhausted(
                            stall_reconnects,
                            zero_progress_stalls,
                        ));
                    }
                    if zero_progress_stalls > 0 {
                        self.record_host_transport_error(&request.url, true);
                    }
                    self.stall_reconnect_count.fetch_add(1, Ordering::Relaxed);
                    progress(TransferUpdate::StallReconnect { attempt });
                    is_stall_retry = true;
                    let exponent = stall_reconnects.saturating_sub(1).min(4);
                    let jitter_ms =
                        (offset ^ u64::from(attempt) ^ u64::from(stall_reconnects)) % 100;
                    let delay = Duration::from_millis(25_u64 * (1_u64 << exponent) + jitter_ms);
                    if wait_backoff(delay, cancelled) {
                        return Ok(interrupted(&request.destination, attempt));
                    }
                    continue;
                }
                Err(err) => return Err(err),
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn verify_stream_overlap(
        &self,
        reader: &mut crate::stream_health::WatchdogStreamReader,
        expected_overlap: &[u8],
        response_status: StatusCode,
        resume_from: u64,
        remote_total: Option<u64>,
        watchdog: &mut StallWatchdog,
        limiter: &Arc<BandwidthLimiter>,
        stream_guard: &mut Option<ActiveStreamGuard>,
        worker_abort: Option<&AtomicBool>,
        cancelled: &(dyn Fn() -> bool + Sync),
        paused: &(dyn Fn() -> bool + Sync),
        on_pause: &mut dyn FnMut() -> Result<(), AttemptError>,
    ) -> Result<bool, AttemptError> {
        if expected_overlap.is_empty() {
            return Ok(true);
        }
        let mut remote_buf = vec![0_u8; expected_overlap.len()];
        let mut filled = 0_usize;
        while filled < expected_overlap.len() {
            if cancelled() || worker_abort.is_some_and(|a| a.load(Ordering::Acquire)) {
                return Ok(false);
            }
            if paused() {
                *stream_guard = None;
                on_pause()?;
                while paused() {
                    if cancelled() || worker_abort.is_some_and(|a| a.load(Ordering::Acquire)) {
                        return Ok(false);
                    }
                    thread::sleep(Duration::from_millis(50));
                }
                watchdog.reset();
                *stream_guard = Some(limiter.begin_stream());
            }
            let need = expected_overlap.len() - filled;
            let acquire_started = (limiter.limit_bps() > 0).then(Instant::now);
            let grant = match limiter.acquire(need, cancelled, paused, worker_abort) {
                AcquireOutcome::Granted(n) => n,
                AcquireOutcome::Paused => continue,
                AcquireOutcome::Cancelled => return Ok(false),
            };
            if let Some(started) = acquire_started {
                watchdog.extend_for_pacing(started.elapsed());
            }
            match reader.read(&mut remote_buf[filled..filled + grant]) {
                Ok(0) => {
                    limiter.refund(grant);
                    return Err(AttemptError::integrity(
                        false,
                        IntegrityDiagnostic::for_response(
                            IntegritySubtype::BodyFinalSizeMismatch,
                            response_status,
                            resume_from,
                            Some(remote_total),
                            IntegritySizeRelation::Unknown,
                        ),
                    ));
                }
                Ok(n) => {
                    limiter.refund(grant.saturating_sub(n));
                    filled += n;
                    watchdog.record(n as u64, Instant::now());
                    if watchdog.is_stalled(
                        Instant::now(),
                        limiter.effective_stall_min_bps(self.engine_config.stall_min_bps),
                    ) {
                        return Err(AttemptError::stalled(resume_from));
                    }
                }
                Err(ref err) if watchdog.enabled && crate::stream_health::is_io_timeout(err) => {
                    limiter.refund(grant);
                    if !crate::stream_health::is_watchdog_poll_timeout(err)
                        || watchdog.is_stalled(
                            Instant::now(),
                            limiter.effective_stall_min_bps(self.engine_config.stall_min_bps),
                        )
                    {
                        return Err(AttemptError::stalled(resume_from));
                    }
                    continue;
                }
                Err(err) => {
                    limiter.refund(grant);
                    return Err(AttemptError::stream_read(&err));
                }
            }
        }
        if remote_buf.as_slice() != expected_overlap {
            return Err(AttemptError::integrity(
                false,
                IntegrityDiagnostic::for_response(
                    IntegritySubtype::ValidatorMismatch,
                    response_status,
                    resume_from,
                    Some(remote_total),
                    IntegritySizeRelation::Unknown,
                ),
            ));
        }
        self.resume_overlap_verified_count
            .fetch_add(1, Ordering::Relaxed);
        Ok(true)
    }

    /// Secondary SSD staging headroom check once a response reveals the real total size
    /// (protects unknown-size `size == None` transfers under both explicit and auto staging).
    fn recheck_ssd_staging_headroom(
        &self,
        effective_destination: &Path,
        final_destination: &Path,
        discovered_total: Option<u64>,
        prior_expected: Option<u64>,
    ) -> Result<(), AttemptError> {
        if effective_destination == final_destination {
            return Ok(());
        }
        let Some(total) = discovered_total else {
            return Ok(());
        };
        if prior_expected.is_some_and(|known| total <= known) {
            return Ok(());
        }
        let Some(staging_dir) = effective_destination.parent() else {
            return Ok(());
        };
        let explicit_enabled = self
            .engine_config
            .ssd_staging_override
            .as_ref()
            .map_or_else(
                || active_transfer_engine_prefs().ssd_staging_enabled,
                |cfg| cfg.enabled,
            );
        let required = if explicit_enabled {
            total
                .saturating_sub(part_allocated_size(effective_destination))
                .saturating_add(EXFAT_STAGING_HEADROOM_FLOOR_BYTES)
        } else {
            required_ssd_staging_bytes(total)
        };
        check_ssd_staging_space(&*self.staging_free_space_probe, staging_dir, required)
            .map_err(AttemptError::file)?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn stream_response_to_part(
        &self,
        request: &TransferRequest,
        final_destination: &Path,
        part_identity_digest: &str,
        attempt: u32,
        preparation: FilePreparation,
        overlap_bytes: u64,
        expected: Option<u64>,
        remote_total: Option<u64>,
        resume_state: IntegrityResumeState,
        response: Response,
        checksum: Option<&ExpectedChecksum>,
        validation: CompletedArtifactValidationInvocation<'_>,
        overflow_clears_part: bool,
        cancelled: &(dyn Fn() -> bool + Sync),
        paused: &(dyn Fn() -> bool + Sync),
        progress: &mut dyn FnMut(TransferUpdate),
        checkpoint: Option<(&str, &RemoteValidator)>,
        on_open: &mut dyn FnMut(),
        speed_collapse: &mut crate::stream_health::SpeedCollapseWatchdog,
        mut single_stream_permit: Option<&mut Option<DomainConnectionPermit>>,
        domain_profile: DomainProfile,
    ) -> Result<TransferResult, AttemptError> {
        let response_status = IntegrityResponseStatusClass::from_status(response.status());
        let integrity_diagnostic = |subtype, size_relation| IntegrityDiagnostic {
            subtype,
            response_status,
            resume: resume_state,
            remote_total: IntegrityRemoteTotalPresence::from_known(remote_total),
            size_relation,
        };
        let response_etag = response
            .headers()
            .get(ETAG)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let response_last_modified = response
            .headers()
            .get(LAST_MODIFIED)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let url_digest = part_identity_digest.to_owned();

        let mut written = match preparation {
            FilePreparation::Resume { offset } => offset,
            FilePreparation::Restart => 0,
            _ => return Err(AttemptError::fatal()),
        };
        let file = open_part_for_transfer(&request.destination, preparation)
            .map_err(AttemptError::file)?;
        on_open();

        let can_skip_prefix_hash = !request.strict_part_context
            && if written > 0 && checkpoint.is_none() {
                match (
                    file.metadata(),
                    PartMetaCheckpoint::load(&request.destination),
                ) {
                    (Ok(metadata), Some(meta)) => meta.matches_single_stream_resume(
                        &metadata,
                        written,
                        &url_digest,
                        response_etag.as_deref(),
                    ),
                    _ => false,
                }
            } else {
                false
            };

        let mut hashed_from_zero = !can_skip_prefix_hash;
        if can_skip_prefix_hash {
            self.resume_prefix_hash_skipped_count
                .fetch_add(1, Ordering::Relaxed);
        }

        let mut checksum_accumulator = if hashed_from_zero {
            checksum.map(|expected| ChecksumAccumulator::new(expected.algorithm()))
        } else {
            None
        };
        let mut promotion_sha256 = Sha256Accumulator::default();
        let mut writer = BufWriter::with_capacity(PART_BUF_WRITER_CAPACITY, file);
        let mut buffer = vec![0_u8; self.options.chunk_size];
        if written > 0 && hashed_from_zero {
            let mut prefix = writer
                .get_ref()
                .try_clone()
                .map_err(AttemptError::file_io)?;
            prefix
                .seek(SeekFrom::Start(0))
                .map_err(AttemptError::file_io)?;
            let mut remaining = written;
            while remaining > 0 {
                if cancelled() {
                    writer.flush().map_err(AttemptError::file_io)?;
                    return Ok(interrupted(&request.destination, attempt));
                }
                while paused() {
                    if cancelled() {
                        writer.flush().map_err(AttemptError::file_io)?;
                        return Ok(interrupted(&request.destination, attempt));
                    }
                    thread::sleep(Duration::from_millis(50));
                }
                let limit = usize::try_from(remaining.min(buffer.len() as u64)).map_err(|_| {
                    AttemptError::integrity(
                        false,
                        integrity_diagnostic(
                            IntegritySubtype::ResponsePreparation,
                            IntegritySizeRelation::Unknown,
                        ),
                    )
                })?;
                let count = prefix
                    .read(&mut buffer[..limit])
                    .map_err(AttemptError::file_io)?;
                if count == 0 {
                    return Err(AttemptError::integrity(
                        false,
                        integrity_diagnostic(
                            IntegritySubtype::ResponsePreparation,
                            IntegritySizeRelation::Unknown,
                        ),
                    ));
                }
                if let Some(checksum) = checksum_accumulator.as_mut() {
                    checksum.update(&buffer[..count]);
                }
                promotion_sha256.update(&buffer[..count]);
                remaining -= count as u64;
            }
            hashed_from_zero = true;
        }
        let mut body_active = true;
        let mut checkpoint_bytes = written;
        let mut checkpoint_time = Instant::now();
        let mut last_flush_at = Instant::now();
        let checkpoint_interval_bytes = 32 * 1024 * 1024;
        #[cfg(test)]
        let checkpoint_interval_bytes = self
            .checkpoint_interval_bytes
            .unwrap_or(checkpoint_interval_bytes);
        let http_status_raw = response.status();
        let limiter = self.effective_bandwidth_limiter();
        let expected_overlap = if overlap_bytes > 0 && written >= overlap_bytes {
            let overlap_len = usize::try_from(overlap_bytes).map_err(|_| {
                AttemptError::integrity(
                    false,
                    integrity_diagnostic(
                        IntegritySubtype::ResponsePreparation,
                        IntegritySizeRelation::Unknown,
                    ),
                )
            })?;
            let mut buf = vec![0_u8; overlap_len];
            read_exact_at(writer.get_ref(), &mut buf, written - overlap_bytes)
                .map_err(AttemptError::file_io)?;
            buf
        } else {
            Vec::new()
        };
        let mut watchdog = StallWatchdog::new(
            self.effective_stall_enabled(),
            self.engine_config.stall_min_bps,
            self.engine_config.stall_window,
            self.engine_config.no_byte_stall_timeout,
        );
        let mut reader = crate::stream_health::WatchdogStreamReader::new(
            response,
            watchdog.enabled,
            buffer.len(),
            watchdog.poll_window(),
        );
        progress(TransferUpdate::BodyStarted {
            attempt,
            bytes_completed: written,
        });
        let body_result = catch_unwind(AssertUnwindSafe(
            || -> Result<Option<TransferResult>, AttemptError> {
                let mut stream_guard = Some(limiter.begin_stream());
                let mut collapse_elapsed = Duration::ZERO;
                let mut idle_report_elapsed = Duration::ZERO;
                if !expected_overlap.is_empty() {
                    let mut on_pause = || -> Result<(), AttemptError> {
                        writer.flush().map_err(AttemptError::file_io)?;
                        writer
                            .get_ref()
                            .sync_data()
                            .map_err(AttemptError::file_io)?;
                        let _ = save_part_meta_checkpoint_with_verification(
                            &request.destination,
                            writer.get_ref(),
                            &url_digest,
                            response_etag.clone(),
                            response_last_modified.clone(),
                            None,
                            &part_verification(
                                expected,
                                checksum,
                                hashed_from_zero,
                                &promotion_sha256,
                            ),
                        );
                        if body_active {
                            progress(TransferUpdate::BodyStopped { attempt });
                            body_active = false;
                        }
                        Ok(())
                    };
                    let verified = self.verify_stream_overlap(
                        &mut reader,
                        &expected_overlap,
                        http_status_raw,
                        written,
                        remote_total,
                        &mut watchdog,
                        limiter,
                        &mut stream_guard,
                        None,
                        cancelled,
                        paused,
                        &mut on_pause,
                    )?;
                    if !body_active {
                        progress(TransferUpdate::BodyStarted {
                            attempt,
                            bytes_completed: written,
                        });
                        body_active = true;
                    }
                    if !verified {
                        writer.flush().map_err(AttemptError::file_io)?;
                        writer
                            .get_ref()
                            .sync_data()
                            .map_err(AttemptError::file_io)?;
                        let _ = save_part_meta_checkpoint_with_verification(
                            &request.destination,
                            writer.get_ref(),
                            &url_digest,
                            response_etag.clone(),
                            response_last_modified.clone(),
                            None,
                            &part_verification(
                                expected,
                                checksum,
                                hashed_from_zero,
                                &promotion_sha256,
                            ),
                        );
                        return Ok(Some(interrupted(&request.destination, attempt)));
                    }
                }
                loop {
                    if cancelled() {
                        writer.flush().map_err(AttemptError::file_io)?;
                        writer
                            .get_ref()
                            .sync_data()
                            .map_err(AttemptError::file_io)?;
                        let _ = save_part_meta_checkpoint_with_verification(
                            &request.destination,
                            writer.get_ref(),
                            &url_digest,
                            response_etag.clone(),
                            response_last_modified.clone(),
                            None,
                            &part_verification(
                                expected,
                                checksum,
                                hashed_from_zero,
                                &promotion_sha256,
                            ),
                        );
                        return Ok(Some(interrupted(&request.destination, attempt)));
                    }
                    if paused() {
                        drop(stream_guard.take());
                        writer.flush().map_err(AttemptError::file_io)?;
                        writer
                            .get_ref()
                            .sync_data()
                            .map_err(AttemptError::file_io)?;
                        let _ = save_part_meta_checkpoint_with_verification(
                            &request.destination,
                            writer.get_ref(),
                            &url_digest,
                            response_etag.clone(),
                            response_last_modified.clone(),
                            None,
                            &part_verification(
                                expected,
                                checksum,
                                hashed_from_zero,
                                &promotion_sha256,
                            ),
                        );
                        if let Some((binding, validator)) = checkpoint {
                            if written > checkpoint_bytes {
                                let saved = PartCheckpoint::save(
                                    &request.destination,
                                    binding,
                                    validator,
                                    written,
                                    promotion_sha256.snapshot_hex(),
                                );
                                if saved.is_err() {
                                    checkpoint_diagnostic(
                                        "checkpoint_save_failed",
                                        "\"reason\":\"periodic_save_failed\"",
                                    );
                                }
                                checkpoint_bytes = written;
                                checkpoint_time = Instant::now();
                            }
                        }
                        if body_active {
                            progress(TransferUpdate::BodyStopped { attempt });
                            body_active = false;
                        }
                        // Release the domain permit while paused so peer tasks on capped
                        // domains (e.g. Bhoonidhi <= 2, CDSE <= 4) never starve or deadlock.
                        if let Some(slot) = single_stream_permit.as_deref_mut() {
                            let _ = slot.take();
                        }
                        while paused() {
                            if cancelled() {
                                writer.flush().map_err(AttemptError::file_io)?;
                                return Ok(Some(interrupted(&request.destination, attempt)));
                            }
                            thread::sleep(Duration::from_millis(50));
                        }
                        if let Some(slot) = single_stream_permit.as_deref_mut() {
                            if domain_profile != DomainProfile::Generic {
                                match self
                                    .effective_host_concurrency()
                                    .acquire_profile_permit_pausable(
                                        domain_profile,
                                        cancelled,
                                        paused,
                                    ) {
                                    PermitWaitOutcome::Acquired(p) => *slot = Some(p),
                                    PermitWaitOutcome::Paused | PermitWaitOutcome::Cancelled => {
                                        writer.flush().map_err(AttemptError::file_io)?;
                                        return Ok(Some(interrupted(
                                            &request.destination,
                                            attempt,
                                        )));
                                    }
                                }
                            }
                        }
                        watchdog.reset();
                        stream_guard = Some(limiter.begin_stream());
                        progress(TransferUpdate::BodyStarted {
                            attempt,
                            bytes_completed: written,
                        });
                        body_active = true;
                    }
                    let acquire_started = (limiter.limit_bps() > 0).then(Instant::now);
                    let grant = match limiter.acquire(buffer.len(), cancelled, paused, None) {
                        AcquireOutcome::Granted(n) => n,
                        AcquireOutcome::Paused => continue,
                        AcquireOutcome::Cancelled => {
                            writer.flush().map_err(AttemptError::file_io)?;
                            writer
                                .get_ref()
                                .sync_data()
                                .map_err(AttemptError::file_io)?;
                            let _ = save_part_meta_checkpoint_with_verification(
                                &request.destination,
                                writer.get_ref(),
                                &url_digest,
                                response_etag.clone(),
                                response_last_modified.clone(),
                                None,
                                &part_verification(
                                    expected,
                                    checksum,
                                    hashed_from_zero,
                                    &promotion_sha256,
                                ),
                            );
                            return Ok(Some(interrupted(&request.destination, attempt)));
                        }
                    };
                    if let Some(started) = acquire_started {
                        watchdog.extend_for_pacing(started.elapsed());
                    }
                    let read_started = Instant::now();
                    let count = match reader.read(&mut buffer[..grant]) {
                        Ok(n) => {
                            limiter.refund(grant.saturating_sub(n));
                            n
                        }
                        Err(ref err)
                            if watchdog.enabled && crate::stream_health::is_io_timeout(err) =>
                        {
                            let idle_elapsed = read_started.elapsed();
                            collapse_elapsed = collapse_elapsed.saturating_add(idle_elapsed);
                            idle_report_elapsed = idle_report_elapsed.saturating_add(idle_elapsed);
                            if idle_report_elapsed
                                >= crate::stream_health::STALL_SPEED_RESET_INTERVAL
                            {
                                progress(TransferUpdate::ThroughputStalled {
                                    attempt,
                                    bytes_completed: written,
                                });
                                idle_report_elapsed = Duration::ZERO;
                            }
                            limiter.refund(grant);
                            let _ = writer.flush();
                            last_flush_at = Instant::now();
                            if cancelled() {
                                writer.flush().map_err(AttemptError::file_io)?;
                                writer
                                    .get_ref()
                                    .sync_data()
                                    .map_err(AttemptError::file_io)?;
                                return Ok(Some(interrupted(&request.destination, attempt)));
                            }
                            if !crate::stream_health::is_watchdog_poll_timeout(err)
                                || watchdog.is_stalled(
                                    Instant::now(),
                                    limiter
                                        .effective_stall_min_bps(self.engine_config.stall_min_bps),
                                )
                            {
                                progress(TransferUpdate::ThroughputStalled {
                                    attempt,
                                    bytes_completed: written,
                                });
                                writer.flush().map_err(AttemptError::file_io)?;
                                writer
                                    .get_ref()
                                    .sync_data()
                                    .map_err(AttemptError::file_io)?;
                                let _ = save_part_meta_checkpoint_with_verification(
                                    &request.destination,
                                    writer.get_ref(),
                                    &url_digest,
                                    response_etag.clone(),
                                    response_last_modified.clone(),
                                    None,
                                    &part_verification(
                                        expected,
                                        checksum,
                                        hashed_from_zero,
                                        &promotion_sha256,
                                    ),
                                );
                                if let Some((binding, validator)) = checkpoint {
                                    if hashed_from_zero {
                                        let _ = PartCheckpoint::save(
                                            &request.destination,
                                            binding,
                                            validator,
                                            written,
                                            promotion_sha256.snapshot_hex(),
                                        );
                                    }
                                }
                                return Err(AttemptError::stalled(written));
                            }
                            continue;
                        }
                        Err(err) => {
                            limiter.refund(grant);
                            if written > 0 {
                                let _ = writer.flush();
                                let _ = writer.get_ref().sync_data();
                                let _ = save_part_meta_checkpoint_with_verification(
                                    &request.destination,
                                    writer.get_ref(),
                                    &url_digest,
                                    response_etag.clone(),
                                    response_last_modified.clone(),
                                    None,
                                    &part_verification(
                                        expected,
                                        checksum,
                                        hashed_from_zero,
                                        &promotion_sha256,
                                    ),
                                );
                            }
                            return Err(AttemptError::stream_read(&err));
                        }
                    };
                    if count == 0 {
                        break;
                    }
                    if let Some(limit) = request.max_bytes {
                        let next_written = written.saturating_add(count as u64);
                        if next_written > limit {
                            return Err(AttemptError::payload_too_large(next_written, limit));
                        }
                    }
                    writer
                        .write_all(&buffer[..count])
                        .map_err(AttemptError::file_io)?;
                    if last_flush_at.elapsed() >= Duration::from_millis(200) {
                        self.effective_host_concurrency().progress(&request.url);
                        let _ = writer.flush();
                        last_flush_at = Instant::now();
                    }
                    if hashed_from_zero {
                        if let Some(checksum) = checksum_accumulator.as_mut() {
                            checksum.update(&buffer[..count]);
                        }
                        promotion_sha256.update(&buffer[..count]);
                    }
                    written = written.checked_add(count as u64).ok_or_else(|| {
                        AttemptError::integrity(
                            overflow_clears_part,
                            integrity_diagnostic(
                                IntegritySubtype::BodyFinalSizeMismatch,
                                IntegritySizeRelation::Mismatch,
                            ),
                        )
                    })?;
                    watchdog.record(count as u64, Instant::now());
                    let collapse_read_elapsed =
                        collapse_elapsed.saturating_add(read_started.elapsed());
                    collapse_elapsed = Duration::ZERO;
                    idle_report_elapsed = Duration::ZERO;
                    if speed_collapse.observe(
                        count as u64,
                        collapse_read_elapsed,
                        expected.unwrap_or(written).saturating_sub(written),
                        speed_collapse.elapsed(),
                    ) {
                        self.record_host_transport_error(&request.url, true);
                        writer.flush().map_err(AttemptError::file_io)?;
                        writer
                            .get_ref()
                            .sync_data()
                            .map_err(AttemptError::file_io)?;
                        let _ = save_part_meta_checkpoint_with_verification(
                            &request.destination,
                            writer.get_ref(),
                            &url_digest,
                            response_etag.clone(),
                            response_last_modified.clone(),
                            None,
                            &part_verification(
                                expected,
                                checksum,
                                hashed_from_zero,
                                &promotion_sha256,
                            ),
                        );
                        if let Some((binding, validator)) = checkpoint {
                            if hashed_from_zero {
                                let _ = PartCheckpoint::save(
                                    &request.destination,
                                    binding,
                                    validator,
                                    written,
                                    promotion_sha256.snapshot_hex(),
                                );
                            }
                        }
                        return Err(AttemptError::stalled(written));
                    }
                    if watchdog.is_stalled(
                        Instant::now(),
                        limiter.effective_stall_min_bps(self.engine_config.stall_min_bps),
                    ) {
                        writer.flush().map_err(AttemptError::file_io)?;
                        writer
                            .get_ref()
                            .sync_data()
                            .map_err(AttemptError::file_io)?;
                        let _ = save_part_meta_checkpoint_with_verification(
                            &request.destination,
                            writer.get_ref(),
                            &url_digest,
                            response_etag.clone(),
                            response_last_modified.clone(),
                            None,
                            &part_verification(
                                expected,
                                checksum,
                                hashed_from_zero,
                                &promotion_sha256,
                            ),
                        );
                        if let Some((binding, validator)) = checkpoint {
                            if hashed_from_zero {
                                let _ = PartCheckpoint::save(
                                    &request.destination,
                                    binding,
                                    validator,
                                    written,
                                    promotion_sha256.snapshot_hex(),
                                );
                            }
                        }
                        return Err(AttemptError::stalled(written));
                    }
                    if written.saturating_sub(checkpoint_bytes) >= checkpoint_interval_bytes
                        || checkpoint_time.elapsed() >= Duration::from_secs(30)
                    {
                        writer.flush().map_err(AttemptError::file_io)?;
                        writer
                            .get_ref()
                            .sync_data()
                            .map_err(AttemptError::file_io)?;
                        let _ = save_part_meta_checkpoint_with_verification(
                            &request.destination,
                            writer.get_ref(),
                            &url_digest,
                            response_etag.clone(),
                            response_last_modified.clone(),
                            None,
                            &part_verification(
                                expected,
                                checksum,
                                hashed_from_zero,
                                &promotion_sha256,
                            ),
                        );
                        if let Some((binding, validator)) = checkpoint {
                            let saved = PartCheckpoint::save(
                                &request.destination,
                                binding,
                                validator,
                                written,
                                promotion_sha256.snapshot_hex(),
                            );
                            if saved.is_err() {
                                checkpoint_diagnostic(
                                    "checkpoint_save_failed",
                                    "\"reason\":\"periodic_save_failed\"",
                                );
                            }
                        }
                        checkpoint_bytes = written;
                        checkpoint_time = Instant::now();
                    }
                    progress(TransferUpdate::Progress(TransferProgress {
                        bytes_completed: written,
                        total_bytes: expected,
                        attempt,
                    }));
                }
                drop(stream_guard);
                Ok(None)
            },
        ));
        if body_active {
            progress(TransferUpdate::BodyStopped { attempt });
        }
        let body_result = match body_result {
            Ok(result) => result,
            Err(payload) => resume_unwind(payload),
        };
        if let Some(result) = body_result? {
            if result.outcome == DownloadOutcome::Interrupted {
                writer.flush().map_err(AttemptError::file_io)?;
                writer
                    .get_ref()
                    .sync_data()
                    .map_err(AttemptError::file_io)?;
                let _ = save_part_meta_checkpoint_with_verification(
                    &request.destination,
                    writer.get_ref(),
                    &url_digest,
                    response_etag,
                    response_last_modified,
                    None,
                    &part_verification(expected, checksum, hashed_from_zero, &promotion_sha256),
                );
                if let Some((binding, validator)) = checkpoint {
                    if hashed_from_zero {
                        PartCheckpoint::save(
                            &request.destination,
                            binding,
                            validator,
                            written,
                            promotion_sha256.finalize_hex(),
                        )
                        .map_err(AttemptError::file)?;
                    }
                }
            }
            return Ok(result);
        }
        writer.flush().map_err(AttemptError::file_io)?;
        writer
            .get_ref()
            .sync_data()
            .map_err(AttemptError::file_io)?;
        if expected.is_some_and(|value| written > 0 && written < value) {
            let _ = save_part_meta_checkpoint_with_verification(
                &request.destination,
                writer.get_ref(),
                &url_digest,
                response_etag,
                response_last_modified,
                None,
                &part_verification(expected, checksum, hashed_from_zero, &promotion_sha256),
            );
        }
        drop(writer);
        if expected.is_some_and(|value| value != written) {
            return Err(AttemptError::integrity(
                false,
                integrity_diagnostic(
                    IntegritySubtype::BodyFinalSizeMismatch,
                    IntegritySizeRelation::Mismatch,
                ),
            ));
        }
        // Release the HTTP body reader and domain permit before entering local
        // verification so peer transfers on capped domains never wait behind
        // disk hashing and `EnterVerifying` callbacks never block holding a
        // domain permit.
        drop(reader);
        if let Some(slot) = single_stream_permit {
            let _ = slot.take();
        }
        progress(TransferUpdate::EnterVerifying { attempt });
        let promotion_sha256 = if hashed_from_zero {
            if checksum
                .zip(checksum_accumulator)
                .is_some_and(|(expected, actual)| actual.finalize_hex() != expected.value())
            {
                return Err(AttemptError::integrity(
                    true,
                    integrity_diagnostic(
                        IntegritySubtype::ChecksumMismatch,
                        IntegritySizeRelation::between(expected, Some(written)),
                    ),
                ));
            }
            promotion_sha256.finalize_hex()
        } else {
            verify_and_hash_part(
                &part_path(&request.destination),
                checksum,
                expected,
                response_status,
                resume_state,
                remote_total,
                cancelled,
            )?
        };
        let landed_sha = promotion_sha256.clone();
        self.finalize_and_promote(
            &request.destination,
            final_destination,
            expected,
            validation,
            promotion_sha256,
            cancelled,
        )?;
        if request.strict_part_context {
            write_sha256_sidecar(final_destination, &landed_sha);
        }
        Ok(success(DownloadOutcome::Completed, written, attempt))
    }

    fn finalize_and_promote(
        &self,
        effective_destination: &Path,
        final_destination: &Path,
        expected: Option<u64>,
        validation: CompletedArtifactValidationInvocation<'_>,
        promotion_sha256: String,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<(), AttemptError> {
        validate_completed_artifact(validation, &part_path(effective_destination))
            .map_err(AttemptError::artifact_validation)?;
        if effective_destination != final_destination {
            promote_staged_part_to_destination(
                effective_destination,
                final_destination,
                expected,
                Some(&promotion_sha256),
                cancelled,
            )
            .map_err(AttemptError::file)?;
            self.ssd_staging_promotions_count
                .fetch_add(1, Ordering::Relaxed);
        } else {
            finalize_part_with_sha256_cancellable(
                final_destination,
                expected,
                &promotion_sha256,
                Some(cancelled),
            )
            .map_err(AttemptError::file)?;
        }
        if let Ok(mut landed) = self.landed_sha256.lock() {
            // Bounded: entries nobody takes (callers without a ledger) cannot pile up.
            if landed.len() >= 1024 {
                landed.clear();
            }
            landed.insert(final_destination.to_path_buf(), promotion_sha256);
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn consume_response(
        &self,
        request: &TransferRequest,
        final_destination: &Path,
        attempt: u32,
        resume_from: u64,
        overlap_bytes: u64,
        response: Response,
        cancelled: &(dyn Fn() -> bool + Sync),
        paused: &(dyn Fn() -> bool + Sync),
        progress: &mut dyn FnMut(TransferUpdate),
        speed_collapse: &mut crate::stream_health::SpeedCollapseWatchdog,
        single_stream_permit: Option<&mut Option<DomainConnectionPermit>>,
        domain_profile: DomainProfile,
    ) -> Result<TransferResult, AttemptError> {
        let status = response.status();
        self.record_response_metadata(final_destination, &response);
        if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
            return Err(AttemptError::credential_for_status(status, domain_profile));
        }
        if status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error() {
            crate::asset_resolver::bhoonidhi::record_bhoonidhi_rate_limit_headers(
                &request.url,
                status.as_u16(),
                response.headers(),
            );
            let retry_after =
                Self::bhoonidhi_aware_retry_after(&request.url, status, response.headers());
            if matches!(
                status,
                StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE
            ) {
                self.effective_host_concurrency()
                    .record_pressure(&request.url, 1, retry_after);
            }
            return Err(AttemptError::transient_for_status(status, retry_after));
        }
        if status == StatusCode::RANGE_NOT_SATISFIABLE {
            return Err(AttemptError::integrity(
                false,
                IntegrityDiagnostic::for_response(
                    IntegritySubtype::RangeNotSatisfiable,
                    status,
                    resume_from,
                    None,
                    IntegritySizeRelation::Unknown,
                ),
            ));
        }
        if status.is_client_error() || status.is_redirection() {
            return Err(AttemptError::http_status(status));
        }

        let (preparation, remote_total) =
            prepare_response_file(resume_from, overlap_bytes, &response)?;
        if matches!((request.expected_size, remote_total), (Some(left), Some(right)) if left != right)
        {
            return Err(AttemptError::integrity_fatal(
                false,
                IntegrityDiagnostic::for_response(
                    IntegritySubtype::ExpectedRemoteTotalMismatch,
                    status,
                    resume_from,
                    Some(remote_total),
                    IntegritySizeRelation::Mismatch,
                ),
            ));
        }
        let expected = request.expected_size.or(remote_total);
        if let (Some(limit), Some(actual)) = (request.max_bytes, expected) {
            if actual > limit {
                return Err(AttemptError::payload_too_large(actual, limit));
            }
        }
        self.recheck_ssd_staging_headroom(
            &request.destination,
            final_destination,
            remote_total,
            request.expected_size,
        )?;
        // Fail closed: a strict verified transfer without a Provider checksum
        // must be able to prove the landed bytes with the HTTP Content-Length.
        // A chunked / unknown-length response is refused instead of being
        // written unverified.
        if request.strict_part_context && request.checksum.is_none() && expected.is_none() {
            return Err(AttemptError::integrity_fatal(
                false,
                IntegrityDiagnostic::for_response(
                    IntegritySubtype::UnverifiableResponse,
                    status,
                    resume_from,
                    None,
                    IntegritySizeRelation::Unknown,
                ),
            ));
        }
        let part_identity_digest = canonical_part_url_sha256(request.url.as_str());
        let result = self.stream_response_to_part(
            request,
            final_destination,
            &part_identity_digest,
            attempt,
            preparation,
            overlap_bytes,
            expected,
            remote_total,
            IntegrityResumeState::from_offset(resume_from),
            response,
            request.checksum.as_ref(),
            CompletedArtifactValidationInvocation::none(),
            true,
            cancelled,
            paused,
            progress,
            None,
            &mut || {},
            &mut *speed_collapse,
            single_stream_permit,
            domain_profile,
        )?;
        if result.outcome == DownloadOutcome::Completed {
            self.effective_host_concurrency()
                .record_clean_completion(&request.url);
        }
        Ok(result)
    }

    #[allow(clippy::too_many_arguments)]
    fn should_attempt_segmented_with_authority(
        &self,
        destination: &Path,
        url: &Url,
        part_identity_digest: &str,
        expected_size: Option<u64>,
        size_hint: Option<u64>,
        remote_size_authoritative: bool,
        resume_from: u64,
        allow_resume_existing_meta: bool,
    ) -> bool {
        let profile = self.effective_domain_profile(url);
        let profile_max = profile.config().max_segments;
        let aimd_cap = if profile != DomainProfile::Generic {
            self.effective_host_concurrency()
                .profile_effective_cap(profile)
        } else {
            profile_max
        };
        let learned_cap = self.effective_host_concurrency().effective_cap(url);
        let effective_segments = learned_cap
            .map_or_else(
                || self.effective_per_file_segments(),
                |cap| self.effective_per_file_segments().min(cap),
            )
            .min(profile_max)
            .min(aimd_cap);
        if allow_resume_existing_meta {
            if let Some(meta) = PartMetaCheckpoint::load(destination) {
                if part_meta_matches_url_digest(&meta, part_identity_digest, url) {
                    if let Some(seg) = meta.segmented.as_ref() {
                        return seg.is_valid_partition()
                            && match expected_size {
                                Some(len) => seg.total_length == len,
                                None => {
                                    remote_size_authoritative
                                        && seg.total_length
                                            >= self.engine_config.segment_threshold_bytes
                                }
                            };
                    }
                    // Upgrade legacy single-stream `.part` checkpoint seamlessly into
                    // segmented workers covering `[offset, total)` ONLY when disk length
                    // AND mtime strictly match the recorded sidecar (fail closed otherwise).
                    let supports_sparse = self
                        .effective_volume_capabilities(destination)
                        .supports_sparse;
                    let has_strong_etag = meta
                        .etag
                        .as_deref()
                        .is_some_and(crate::resolved_part_checkpoint::strong_etag);
                    let disk_matches_sidecar =
                        fs::metadata(part_path(destination)).ok().is_some_and(|m| {
                            m.is_file()
                                && m.len() == meta.file_len
                                && m.len() == resume_from
                                && file_mtime_tuple(&m) == Some((meta.mtime_secs, meta.mtime_nanos))
                        });
                    if supports_sparse
                        && has_strong_etag
                        && disk_matches_sidecar
                        && effective_segments > 1
                    {
                        if let Some(total) = expected_size.or(meta.expected_size) {
                            if resume_from > 0
                                && resume_from < total
                                && total >= self.engine_config.segment_threshold_bytes
                            {
                                return true;
                            }
                        }
                    }
                }
            }
            return false;
        }
        let Some(len) = expected_size.or(if remote_size_authoritative {
            size_hint
        } else {
            None
        }) else {
            return remote_size_authoritative && resume_from == 0 && effective_segments > 1;
        };
        if resume_from > 0 {
            return false;
        }
        effective_segments > 1 && len >= self.engine_config.segment_threshold_bytes
    }

    #[allow(clippy::too_many_arguments)]
    fn try_segmented_download_with_authority(
        &self,
        request: &TransferRequest,
        final_destination: &Path,
        part_identity_digest: &str,
        expected_size: Option<u64>,
        size_hint: Option<u64>,
        remote_size_authoritative: bool,
        checksum: Option<&ExpectedChecksum>,
        validation: CompletedArtifactValidationInvocation<'_>,
        attempt: u32,
        allow_resume_existing_meta: bool,
        auth_refresh_policy: Option<AuthRefreshPolicyId>,
        expected_remote_validator: Option<&RemoteValidator>,
        mut session: Option<&mut ResolvedTransferSession>,
        auth_context_tag: &str,
        cancelled: &(dyn Fn() -> bool + Sync),
        paused: &(dyn Fn() -> bool + Sync),
        progress: &mut dyn FnMut(TransferUpdate),
        apply_access: &(dyn Fn(RequestBuilder, &Url) -> Result<RequestBuilder, AttemptError>
              + Sync),
        redirect_allowed: &(dyn Fn(&Url, &Url) -> bool + Sync),
        can_carry_credentials: &(dyn Fn(&Url, &Url) -> bool + Sync),
    ) -> Result<SegmentedAttemptOutcome, AttemptError> {
        let resumed_total_from_meta =
            if allow_resume_existing_meta && expected_size.is_none() && remote_size_authoritative {
                PartMetaCheckpoint::load(&request.destination)
                    .filter(|meta| {
                        part_meta_matches_url_digest(meta, part_identity_digest, &request.url)
                    })
                    .and_then(|meta| meta.segmented)
                    .filter(|seg| {
                        seg.is_valid_partition()
                            && seg.total_length >= self.engine_config.segment_threshold_bytes
                    })
                    .map(|seg| seg.total_length)
            } else {
                None
            };
        let mut total_length =
            match expected_size
                .or(resumed_total_from_meta)
                .or(if remote_size_authoritative {
                    size_hint
                } else {
                    None
                }) {
                Some(len) => len,
                None if remote_size_authoritative && !allow_resume_existing_meta => 0,
                None => return Ok(SegmentedAttemptOutcome::NotApplicable),
            };
        if total_length > 0 {
            if let Some(limit) = request.max_bytes {
                if total_length > limit {
                    return Err(AttemptError::payload_too_large(total_length, limit));
                }
            }
        }
        let prior_validator: Option<RemoteValidator> = session
            .as_deref()
            .and_then(|s| s.prior_response_validator())
            .cloned();
        let (provider_hint, base_max_policy) =
            Self::resolve_segment_policy(auth_refresh_policy, &request.url);
        let effective_profile = self.effective_domain_profile(&request.url);
        let profile_max_segments = effective_profile.config().max_segments;
        let aimd_cap = if effective_profile != DomainProfile::Generic {
            self.effective_host_concurrency()
                .profile_effective_cap(effective_profile)
        } else {
            profile_max_segments
        };
        let maximum_segment_policy = {
            let profile_cap =
                MaximumSegmentPolicy::AtMost(SegmentLevel::from_count(profile_max_segments));
            match (base_max_policy, profile_cap) {
                (MaximumSegmentPolicy::AtMost(a), MaximumSegmentPolicy::AtMost(b)) => {
                    MaximumSegmentPolicy::AtMost(if a.count() <= b.count() { a } else { b })
                }
                (MaximumSegmentPolicy::AtMost(a), _) => MaximumSegmentPolicy::AtMost(a),
                (_, b) => b,
            }
        };
        let base_segments = self.effective_per_file_segments_for_provider(provider_hint);
        let learned_cap = self
            .effective_host_concurrency()
            .effective_cap(&request.url);
        let effective_segments = learned_cap
            .map_or(base_segments, |cap| base_segments.min(cap))
            .min(profile_max_segments)
            .min(aimd_cap)
            .max(1);
        let requested_level =
            maximum_segment_policy.clamp_level(SegmentLevel::from_count(effective_segments));
        let url_digest = part_identity_digest.to_owned();
        let supports_sparse = self
            .effective_volume_capabilities(&request.destination)
            .supports_sparse;
        let loaded_meta = if allow_resume_existing_meta {
            PartMetaCheckpoint::load(&request.destination).filter(|meta| {
                part_meta_matches_url_digest(meta, part_identity_digest, &request.url)
            })
        } else {
            None
        };
        let existing_meta = loaded_meta
            .as_ref()
            .filter(|meta| {
                meta.segmented
                    .as_ref()
                    .is_some_and(|seg| seg.total_length == total_length && seg.is_valid_partition())
            })
            .cloned();
        let legacy_single_stream_meta = if existing_meta.is_none() && supports_sparse {
            loaded_meta.filter(|meta| {
                meta.segmented.is_none()
                    && meta.file_len > 0
                    && meta.file_len < total_length
                    && meta
                        .etag
                        .as_deref()
                        .is_some_and(crate::resolved_part_checkpoint::strong_etag)
                    && fs::metadata(part_path(&request.destination))
                        .ok()
                        .is_some_and(|m| {
                            m.is_file()
                                && m.len() == meta.file_len
                                && file_mtime_tuple(&m) == Some((meta.mtime_secs, meta.mtime_nanos))
                        })
            })
        } else {
            None
        };
        let legacy_upgrade_tail_start = legacy_single_stream_meta.as_ref().map(|m| m.file_len);
        let probing_unknown_size =
            total_length == 0 && remote_size_authoritative && !allow_resume_existing_meta;
        if existing_meta.is_none()
            && legacy_single_stream_meta.is_none()
            && !probing_unknown_size
            && (requested_level == SegmentLevel::One
                || total_length < self.engine_config.segment_threshold_bytes)
        {
            return Ok(SegmentedAttemptOutcome::NotApplicable);
        }
        let mut part_verification_ctx =
            PartVerificationContext::for_transfer(Some(total_length), checksum, None);
        let scope = self.presigned_cache_scope(effective_profile, &request.url, auth_context_tag);
        let presigned_key = PresignedCacheKey::new(&request.url, &scope);
        let refused_resume_restarts = checksum.is_some();
        let mut frozen_checksum = checksum.and_then(|c| {
            let algorithm = match c.algorithm() {
                ChecksumAlgorithm::Md5 => FrozenChecksumAlgorithm::Md5,
                ChecksumAlgorithm::Sha1 => FrozenChecksumAlgorithm::Sha1,
                ChecksumAlgorithm::Sha256 => FrozenChecksumAlgorithm::Sha256,
                ChecksumAlgorithm::Sha512 => return None,
            };
            Some(FrozenChecksumEvidence {
                algorithm,
                digest: c.value().to_owned(),
                expected_size: Some(total_length),
            })
        });
        let minimum_segment_bytes = (self.engine_config.segment_threshold_bytes / 8).max(1);

        let mut initial_direct_range_url: Option<Url> = None;
        let mut initial_probe_permit: Option<DomainConnectionPermit> = None;
        let is_resume_from_existing_meta =
            existing_meta.is_some() || legacy_single_stream_meta.is_some();
        let (
            plan,
            initial_segments,
            mut probe_response_for_zero,
            response_etag,
            response_last_modified,
        ) = if let Some(meta) = existing_meta {
            let meta_validator = RemoteValidator {
                etag: meta
                    .etag
                    .as_deref()
                    .and_then(strong_etag)
                    .map(str::to_string),
                last_modified: meta
                    .last_modified
                    .as_deref()
                    .and_then(parse_canonical_http_date),
                content_length: Some(total_length),
            };
            let meta_validator_diagnostic = IntegrityDiagnostic::for_response(
                IntegritySubtype::ValidatorMismatch,
                StatusCode::PARTIAL_CONTENT,
                meta.total_segmented_written(),
                Some(Some(total_length)),
                IntegritySizeRelation::Equal,
            );
            if let Some(expected_validator) = expected_remote_validator {
                ensure_response_validator_compatible(
                    expected_validator,
                    &meta_validator,
                    meta_validator_diagnostic,
                )?;
            }
            if let Some(prior) = prior_validator.as_ref() {
                ensure_response_validator_compatible(
                    prior,
                    &meta_validator,
                    meta_validator_diagnostic,
                )?;
            }
            if meta.is_segmented_complete() {
                if let Some(s) = session.as_deref_mut() {
                    s.record_response_validator(meta_validator, meta_validator_diagnostic)?;
                }
                let p_path = part_path(&request.destination);
                let part_len = fs::metadata(&p_path).map(|m| m.len()).unwrap_or(0);
                if part_len == 0 {
                    if let Some(seg) = meta.segmented.as_ref() {
                        if all_non_sparse_segments_present(&request.destination, seg) {
                            merge_segment_temp_files_sequential(
                                &request.destination,
                                &seg.segments,
                                total_length,
                                cancelled,
                            )
                            .map_err(AttemptError::file)?;
                        } else {
                            // Neither merged `.part` nor complete segment temp files remain:
                            // discard stale checkpoint cleanly instead of reporting DL002.
                            PartMetaCheckpoint::clear(&request.destination);
                            cleanup_segment_temp_files(&request.destination);
                            return Ok(SegmentedAttemptOutcome::FallbackSingleStream);
                        }
                    }
                }
                let sha = verify_and_hash_part(
                    &p_path,
                    checksum,
                    Some(total_length),
                    IntegrityResponseStatusClass::Partial206,
                    IntegrityResumeState::Resume,
                    Some(total_length),
                    cancelled,
                )?;
                let landed_sha = sha.clone();
                if let Err(err) = self.finalize_and_promote(
                    &request.destination,
                    final_destination,
                    Some(total_length),
                    validation,
                    sha,
                    cancelled,
                ) {
                    if request.strict_part_context && checksum.is_none() {
                        if let Ok(meta_file) = fs::File::open(&p_path) {
                            let mut ctx = part_verification_ctx.clone();
                            ctx.part_sha256 = Some(landed_sha.clone());
                            let _ = save_part_meta_checkpoint_with_verification(
                                &request.destination,
                                &meta_file,
                                &url_digest,
                                meta.etag.clone(),
                                meta.last_modified.clone(),
                                meta.segmented.clone(),
                                &ctx,
                            );
                        }
                    }
                    return Err(err);
                }
                if request.strict_part_context {
                    write_sha256_sidecar(final_destination, &landed_sha);
                }
                self.segmented_transfers_count
                    .fetch_add(1, Ordering::Relaxed);
                self.effective_host_concurrency()
                    .record_clean_completion(&request.url);
                return Ok(SegmentedAttemptOutcome::Completed(success(
                    DownloadOutcome::Completed,
                    total_length,
                    attempt,
                )));
            }
            let etag = parse_entity_tag(meta.etag.as_deref());
            let last_modified = meta.last_modified.as_deref().map(LastModified::new);
            let prior_identity = match (&etag, &last_modified) {
                (EntityTag::Strong(value), _) => StableObjectIdentity::StableStrongEtag {
                    value: value.clone(),
                    length: total_length,
                },
                (_, Some(lm)) => StableObjectIdentity::ConditionalLastModified {
                    value: lm.clone(),
                    length: total_length,
                },
                _ => return Ok(SegmentedAttemptOutcome::FallbackSingleStream),
            };
            let (planning_level, resume_policy) = if requested_level == SegmentLevel::One {
                (
                    SegmentLevel::Two,
                    MaximumSegmentPolicy::AtMost(SegmentLevel::Two),
                )
            } else {
                (requested_level, maximum_segment_policy)
            };
            let decision = plan_segments(&SegmentPlanningInput {
                remote_length: RemoteLength::Known(total_length),
                range_capability: RangeCapability::Proven,
                etag: etag.clone(),
                last_modified: last_modified.clone(),
                frozen_checksum: frozen_checksum.clone(),
                context: SegmentPlanContext::ProcessRestart { prior_identity },
                requested_level: planning_level,
                minimum_segment_bytes: 1,
                maximum_segment_policy: resume_policy,
            });
            let SegmentPlanningDecision::Segmented(plan) = decision else {
                return Ok(SegmentedAttemptOutcome::FallbackSingleStream);
            };
            // Under `strict_part_context` without a Provider checksum, segmented
            // pause/resume requires a strong ETag (otherwise `inspect_destination_verified`
            // cannot prove resumed segment bytes and would discard the `.part` file).
            if request.strict_part_context
                && checksum.is_none()
                && !matches!(
                    plan.identity(),
                    StableObjectIdentity::StableStrongEtag { .. }
                )
            {
                return Ok(SegmentedAttemptOutcome::FallbackSingleStream);
            }
            let segs = meta.segmented.map(|s| s.segments).unwrap_or_else(|| {
                plan.ranges()
                    .iter()
                    .map(|r| SegmentProgressEntry {
                        start: r.start,
                        end: r.end,
                        written: 0,
                    })
                    .collect()
            });
            let normalized_meta_etag = meta
                .etag
                .as_deref()
                .and_then(strong_etag)
                .map(str::to_owned);
            (plan, segs, None, normalized_meta_etag, meta.last_modified)
        } else if let Some(legacy_meta) = legacy_single_stream_meta {
            let prefix_len = legacy_meta.file_len;
            let etag = parse_entity_tag(legacy_meta.etag.as_deref());
            let last_modified = legacy_meta.last_modified.as_deref().map(LastModified::new);
            let prior_identity = match (&etag, &last_modified) {
                (EntityTag::Strong(value), _) => StableObjectIdentity::StableStrongEtag {
                    value: value.clone(),
                    length: total_length,
                },
                (_, Some(lm)) => StableObjectIdentity::ConditionalLastModified {
                    value: lm.clone(),
                    length: total_length,
                },
                _ => return Ok(SegmentedAttemptOutcome::FallbackSingleStream),
            };
            let decision = plan_segments(&SegmentPlanningInput {
                remote_length: RemoteLength::Known(total_length),
                range_capability: RangeCapability::Proven,
                etag,
                last_modified,
                frozen_checksum: frozen_checksum.clone(),
                context: SegmentPlanContext::ProcessRestart { prior_identity },
                requested_level,
                minimum_segment_bytes: 1,
                maximum_segment_policy,
            });
            let SegmentPlanningDecision::Segmented(plan) = decision else {
                return Ok(SegmentedAttemptOutcome::FallbackSingleStream);
            };
            // Under `strict_part_context` without a Provider checksum, segmented
            // pause/resume requires a strong ETag (otherwise `inspect_destination_verified`
            // cannot prove resumed segment bytes and would discard the `.part` file).
            if request.strict_part_context
                && checksum.is_none()
                && !matches!(
                    plan.identity(),
                    StableObjectIdentity::StableStrongEtag { .. }
                )
            {
                return Ok(SegmentedAttemptOutcome::FallbackSingleStream);
            }
            let remaining = total_length - prefix_len;
            let tail_ranges = partition_half_open_ranges(
                remaining,
                SegmentLevel::from_count(requested_level.count().min(remaining).min(8) as u8),
            )
            .map_err(|_| AttemptError::fatal())?;
            let mut segs = Vec::with_capacity(1 + tail_ranges.len());
            segs.push(SegmentProgressEntry {
                start: 0,
                end: prefix_len,
                written: prefix_len,
            });
            for r in tail_ranges {
                segs.push(SegmentProgressEntry {
                    start: prefix_len + r.start,
                    end: prefix_len + r.end,
                    written: 0,
                });
            }
            let normalized_legacy_etag = legacy_meta
                .etag
                .as_deref()
                .and_then(strong_etag)
                .map(str::to_owned);
            (
                plan,
                segs,
                None,
                normalized_legacy_etag,
                legacy_meta.last_modified,
            )
        } else {
            let probe_single_byte_for_authoritative_total =
                remote_size_authoritative && expected_size.is_none();
            let range_header = if probe_single_byte_for_authoritative_total {
                "bytes=0-0".to_owned()
            } else {
                let provisional = partition_half_open_ranges(total_length, requested_level)
                    .map_err(|_| AttemptError::fatal())?;
                let first_range = provisional[0];
                format!("bytes={}-{}", first_range.start, first_range.end - 1)
            };
            let if_range = prior_validator.as_ref().and_then(if_range_value);
            let probe_permit = if effective_profile != DomainProfile::Generic {
                match self
                    .effective_host_concurrency()
                    .acquire_profile_permit_pausable(effective_profile, cancelled, paused)
                {
                    PermitWaitOutcome::Acquired(permit) => Some(permit),
                    PermitWaitOutcome::Paused | PermitWaitOutcome::Cancelled => {
                        return Ok(SegmentedAttemptOutcome::Completed(interrupted(
                            &request.destination,
                            attempt,
                        )));
                    }
                }
            } else {
                None
            };
            let cached_probe = self
                .presigned_cache
                .get_fresh(&presigned_key, SystemTime::now());
            let mut used_cached_probe_url: Option<Url> = None;
            let mut cached_probe_response: Option<Response> = None;
            if let Some(cached) = cached_probe {
                let strip = should_strip_credentials_on_redirect(
                    &request.url,
                    &cached.direct_url,
                    can_carry_credentials,
                );
                let client = if strip {
                    self.uncredentialed_client()?
                } else {
                    self.active_streaming_client()
                };
                if let Some(resp) = self.send_with_range_header_ex(
                    &client,
                    &cached.direct_url,
                    Some(&range_header),
                    if_range,
                    false,
                    cancelled,
                    paused,
                    |b, u| {
                        if strip {
                            Ok(b)
                        } else {
                            apply_access(b, u)
                        }
                    },
                    |a, b| redirect_allowed(a, b),
                    can_carry_credentials,
                )? {
                    if matches!(
                        resp.status(),
                        StatusCode::UNAUTHORIZED
                            | StatusCode::FORBIDDEN
                            | StatusCode::NOT_FOUND
                            | StatusCode::GONE
                    ) {
                        self.presigned_cache
                            .invalidate_if_generation(&presigned_key, cached.generation);
                    } else {
                        used_cached_probe_url = Some(cached.direct_url);
                        cached_probe_response = Some(resp);
                    }
                } else {
                    return Ok(SegmentedAttemptOutcome::Completed(interrupted(
                        &request.destination,
                        attempt,
                    )));
                }
            }
            let Some(probe_resp) = (match cached_probe_response {
                Some(resp) => Some(resp),
                None => self.send_with_range_header_ex(
                    &self.active_streaming_client(),
                    &request.url,
                    Some(&range_header),
                    if_range,
                    false,
                    cancelled,
                    paused,
                    |b, u| apply_access(b, u),
                    |a, b| redirect_allowed(a, b),
                    can_carry_credentials,
                )?,
            }) else {
                return Ok(SegmentedAttemptOutcome::Completed(interrupted(
                    &request.destination,
                    attempt,
                )));
            };
            initial_probe_permit = probe_permit;
            self.record_response_metadata(final_destination, &probe_resp);
            let status = probe_resp.status();
            if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
                return Ok(SegmentedAttemptOutcome::AuthRejected(probe_resp));
            }
            if status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error() {
                crate::asset_resolver::bhoonidhi::record_bhoonidhi_rate_limit_headers(
                    &request.url,
                    status.as_u16(),
                    probe_resp.headers(),
                );
                let retry_after =
                    Self::bhoonidhi_aware_retry_after(&request.url, status, probe_resp.headers());
                if matches!(
                    status,
                    StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE
                ) {
                    self.effective_host_concurrency().record_pressure(
                        &request.url,
                        requested_level.count() as u8,
                        retry_after,
                    );
                }
                return Err(AttemptError::transient_for_status(status, retry_after));
            }
            if status == StatusCode::OK {
                return Ok(SegmentedAttemptOutcome::FallbackWithFullResponse(
                    probe_resp,
                    initial_probe_permit.take(),
                ));
            }
            if status == StatusCode::RANGE_NOT_SATISFIABLE {
                // Dynamic archive generators (such as CDSE `$zip`) reject speculative
                // multi-segment `Range: bytes=0-...` probes with 416 even at byte 0.
                // Only fall back to single-stream GET on a clean restart when no prior
                // partial resume or response validator is active.
                let has_prior_partial = allow_resume_existing_meta || prior_validator.is_some();
                if !has_prior_partial {
                    return Ok(SegmentedAttemptOutcome::FallbackSingleStream);
                }
                let diagnostic = IntegrityDiagnostic::for_response(
                    IntegritySubtype::RangeNotSatisfiable,
                    status,
                    0,
                    Some(Some(total_length)),
                    IntegritySizeRelation::Unknown,
                );
                return Err(if refused_resume_restarts {
                    AttemptError::resume_refused(diagnostic)
                } else {
                    AttemptError::integrity(false, diagnostic)
                });
            }
            if status.is_client_error() || status.is_redirection() {
                return Err(AttemptError::http_status(status));
            }
            if status != StatusCode::PARTIAL_CONTENT {
                return Ok(SegmentedAttemptOutcome::FallbackSingleStream);
            }

            let etag_raw = probe_resp
                .headers()
                .get(ETAG)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned);
            let lm_raw = probe_resp
                .headers()
                .get(LAST_MODIFIED)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned);
            let accept_ranges_raw = probe_resp
                .headers()
                .get(ACCEPT_RANGES)
                .and_then(|v| v.to_str().ok());
            let parsed_content_range = probe_resp
                .headers()
                .get(CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .and_then(parse_content_range);
            if probe_single_byte_for_authoritative_total {
                let Some(authoritative_total) = parsed_content_range.and_then(|cr| cr.total) else {
                    return Ok(SegmentedAttemptOutcome::FallbackSingleStream);
                };
                if let Some(limit) = request.max_bytes {
                    if authoritative_total > limit {
                        return Err(AttemptError::payload_too_large(authoritative_total, limit));
                    }
                }
                if authoritative_total < self.engine_config.segment_threshold_bytes {
                    return Ok(SegmentedAttemptOutcome::FallbackSingleStream);
                }
                // Secondary headroom check when running in SSD staging for a previously unknown size.
                if request.destination != final_destination {
                    if let Some(staging_dir) = request.destination.parent() {
                        let required = required_ssd_staging_bytes(authoritative_total);
                        if check_ssd_staging_space(
                            &*self.staging_free_space_probe,
                            staging_dir,
                            required,
                        )
                        .is_err()
                        {
                            return Err(AttemptError::file(DownloadFileError::Filesystem(
                                std::io::Error::other(format!(
                                    "insufficient SSD staging free space for discovered size {authoritative_total}"
                                )),
                            )));
                        }
                    }
                }
                total_length = authoritative_total;
                part_verification_ctx = PartVerificationContext::for_transfer(
                    Some(authoritative_total),
                    checksum,
                    None,
                );
                if let Some(fc) = frozen_checksum.as_mut() {
                    fc.expected_size = Some(authoritative_total);
                }
                if probe_resp.url() != &request.url
                    && redirect_allowed(&request.url, probe_resp.url())
                {
                    initial_direct_range_url = Some(probe_resp.url().clone());
                }
            } else {
                let remote_total = parsed_content_range
                    .and_then(|cr| cr.total)
                    .or(Some(total_length));
                if remote_total != Some(total_length) {
                    return Err(AttemptError::integrity_fatal(
                        false,
                        IntegrityDiagnostic::for_response(
                            IntegritySubtype::ExpectedRemoteTotalMismatch,
                            status,
                            0,
                            Some(remote_total),
                            IntegritySizeRelation::Mismatch,
                        ),
                    ));
                }
            }

            let etag = parse_entity_tag(etag_raw.as_deref());
            let last_modified = lm_raw.as_deref().map(LastModified::new);
            let _ = accept_ranges_supports_bytes(accept_ranges_raw);
            let decision = plan_segments(&SegmentPlanningInput {
                remote_length: RemoteLength::Known(total_length),
                range_capability: RangeCapability::Proven,
                etag: etag.clone(),
                last_modified: last_modified.clone(),
                frozen_checksum,
                context: SegmentPlanContext::Fresh,
                requested_level,
                minimum_segment_bytes,
                maximum_segment_policy,
            });
            let SegmentPlanningDecision::Segmented(plan) = decision else {
                return Ok(SegmentedAttemptOutcome::FallbackSingleStream);
            };
            // Under `strict_part_context` without a Provider checksum, segmented
            // pause/resume requires a strong ETag (otherwise `inspect_destination_verified`
            // cannot prove resumed segment bytes and would discard the `.part` file).
            if request.strict_part_context
                && checksum.is_none()
                && !matches!(
                    plan.identity(),
                    StableObjectIdentity::StableStrongEtag { .. }
                )
            {
                return Ok(SegmentedAttemptOutcome::FallbackSingleStream);
            }

            let evidence = SegmentResponseEvidence {
                status: SegmentResponseStatus::PartialContent,
                content_range: parsed_content_range,
                content_length: probe_resp.content_length(),
                etag,
                last_modified,
            };
            let probe_decision = if probe_single_byte_for_authoritative_total {
                validate_probe_response(&plan, &SegmentRange { start: 0, end: 1 }, &evidence)
            } else {
                validate_segment_response(&plan, &plan.ranges()[0], &evidence)
            };
            match probe_decision {
                SegmentResponseDecision::AcceptSegment => {}
                SegmentResponseDecision::RetrySameSegment => {
                    return Err(AttemptError::segment_range_retry());
                }
                SegmentResponseDecision::RestartNativeSingleStream(_) => {
                    return Ok(SegmentedAttemptOutcome::FallbackSingleStream);
                }
                SegmentResponseDecision::FailRemoteIdentityConflict(_) => {
                    return Err(AttemptError::integrity(
                        false,
                        IntegrityDiagnostic::for_response(
                            IntegritySubtype::ValidatorMismatch,
                            status,
                            0,
                            Some(Some(total_length)),
                            IntegritySizeRelation::Equal,
                        ),
                    ));
                }
                SegmentResponseDecision::FailMalformedEvidence(_) => {
                    return Err(AttemptError::integrity(
                        false,
                        IntegrityDiagnostic::for_response(
                            IntegritySubtype::ResponsePreparation,
                            status,
                            0,
                            Some(Some(total_length)),
                            IntegritySizeRelation::Equal,
                        ),
                    ));
                }
                SegmentResponseDecision::FailTerminalResponse(_) => {
                    return Err(AttemptError::fatal());
                }
            }
            let probe_validator = response_validator(&probe_resp, Some(total_length));
            let validator_diagnostic = IntegrityDiagnostic::for_response(
                IntegritySubtype::ValidatorMismatch,
                status,
                0,
                Some(Some(total_length)),
                IntegritySizeRelation::Equal,
            );
            if let Some(expected_validator) = expected_remote_validator {
                ensure_response_validator_compatible(
                    expected_validator,
                    &probe_validator,
                    validator_diagnostic,
                )?;
            }
            if let Some(s) = session.as_deref_mut() {
                s.record_response_validator(probe_validator, validator_diagnostic)?;
            }
            let segs: Vec<SegmentProgressEntry> = plan
                .ranges()
                .iter()
                .map(|r| SegmentProgressEntry {
                    start: r.start,
                    end: r.end,
                    written: 0,
                })
                .collect();
            let reusable_zero_resp = if probe_single_byte_for_authoritative_total {
                if let Some(cached_url) = used_cached_probe_url.take() {
                    initial_direct_range_url = Some(cached_url);
                } else if probe_resp.url() != &request.url
                    && redirect_allowed(&request.url, probe_resp.url())
                {
                    let cached = self.presigned_cache.put(
                        presigned_key.clone(),
                        probe_resp.url().clone(),
                        probe_resp.headers(),
                        etag_raw.clone(),
                        Some(total_length),
                        SystemTime::now(),
                    );
                    initial_direct_range_url = Some(cached.direct_url);
                }
                drop(probe_resp);
                drop(initial_probe_permit.take());
                None
            } else {
                if let Some(cached_url) = used_cached_probe_url.take() {
                    initial_direct_range_url = Some(cached_url);
                } else if probe_resp.url() != &request.url
                    && redirect_allowed(&request.url, probe_resp.url())
                {
                    let cached = self.presigned_cache.put(
                        presigned_key.clone(),
                        probe_resp.url().clone(),
                        probe_resp.headers(),
                        etag_raw.clone(),
                        Some(total_length),
                        SystemTime::now(),
                    );
                    initial_direct_range_url = Some(cached.direct_url);
                }
                Some(probe_resp)
            };
            let normalized_strong_etag =
                etag_raw.as_deref().and_then(strong_etag).map(str::to_owned);
            (
                plan,
                segs,
                reusable_zero_resp,
                normalized_strong_etag,
                lm_raw,
            )
        };

        let is_resume = is_resume_from_existing_meta;
        let (part_file, did_preallocate) = open_part_preallocated_for_segmented_with_caps(
            &request.destination,
            total_length,
            !is_resume,
            supports_sparse,
        )
        .map_err(AttemptError::file)?;
        if !did_preallocate {
            self.set_len_skipped_non_sparse_count
                .fetch_add(1, Ordering::Relaxed);
            self.set_disk_staging_mode(DiskStagingMode::SequentialExfatSafe);
        } else if request.destination == final_destination {
            self.set_disk_staging_mode(DiskStagingMode::DirectSparse);
        }

        let mut adjusted_initial_segments = initial_segments;
        if !did_preallocate {
            if !is_resume {
                cleanup_segment_temp_files(&request.destination);
            } else {
                // Clamp each segment's recorded `written` to the actual on-disk temp file length
                // so pause/resume/cancel on non-sparse volumes is always crash-safe.
                for seg in &mut adjusted_initial_segments {
                    let seg_path = segment_temp_part_path(&request.destination, seg.start);
                    let disk_len = fs::metadata(&seg_path).map(|m| m.len()).unwrap_or(0);
                    let max_len = seg.end.saturating_sub(seg.start);
                    seg.written = seg.written.min(disk_len).min(max_len);
                }
            }
        }

        let initial_bytes_completed: u64 = adjusted_initial_segments
            .iter()
            .map(|s| s.written.min(s.end.saturating_sub(s.start)))
            .sum();
        let Some(pool) = DynamicSegmentPool::new(
            total_length,
            adjusted_initial_segments,
            self.engine_config.min_split_chunk_bytes,
            probe_response_for_zero.is_some(),
        ) else {
            return Ok(SegmentedAttemptOutcome::FallbackSingleStream);
        };
        let pool = Arc::new(pool);

        if let Some(s) = session.as_deref_mut() {
            s.mark_part_opened();
        }

        let meta_save_lock = Arc::new(Mutex::new(()));
        {
            let _save_guard = meta_save_lock.lock();
            let _ = save_part_meta_checkpoint_with_verification(
                &request.destination,
                &part_file,
                &url_digest,
                response_etag.clone(),
                response_last_modified.clone(),
                Some(pool.snapshot_meta()),
                &part_verification_ctx,
            );
        }

        let write_backend = if did_preallocate {
            SegmentWriteBackend::SparseShared(Arc::new(part_file))
        } else {
            drop(part_file);
            SegmentWriteBackend::SequentialTemp(Arc::new(SequentialSegmentWriter::new(
                request.destination.clone(),
            )))
        };

        let worker_count_usize = usize::try_from(requested_level.count())
            .unwrap_or(1)
            .clamp(1, 8);
        let worker_count = worker_count_usize as u64;
        let limiter = self.effective_bandwidth_limiter();
        let speed_tracker = Arc::new(RelativeSpeedTracker::new(
            worker_count_usize,
            self.engine_config.relative_speed_config.clone(),
            limiter.limit_generation(),
        ));
        let total_completed = Arc::new(AtomicU64::new(initial_bytes_completed));
        let segment_stall_reconnects = Arc::new(AtomicU64::new(0));
        let worker_abort = Arc::new(AtomicBool::new(false));
        let worker_error: Arc<Mutex<Option<SegmentedWorkerOutcome>>> = Arc::new(Mutex::new(None));
        let done_workers = Arc::new(AtomicU64::new(0));

        let if_range_val = response_etag
            .as_deref()
            .and_then(strong_etag)
            .or(response_last_modified.as_deref())
            .map(str::to_owned);
        let worker_prior_validator: Option<RemoteValidator> = session
            .as_deref()
            .and_then(|s| s.prior_response_validator())
            .cloned();
        let observed_live_validator: Arc<Mutex<Option<(RemoteValidator, IntegrityDiagnostic)>>> =
            Arc::new(Mutex::new(None));

        progress(TransferUpdate::BodyStarted {
            attempt,
            bytes_completed: initial_bytes_completed,
        });
        if remote_size_authoritative {
            progress(TransferUpdate::Progress(TransferProgress {
                bytes_completed: initial_bytes_completed,
                total_bytes: Some(total_length),
                attempt,
            }));
        }

        let shared_direct_range_url = Arc::new(std::sync::RwLock::new(initial_direct_range_url));
        let verification_ctx_ref = &part_verification_ctx;
        let presigned_key_ref = &presigned_key;

        thread::scope(|scope| {
            let mut probe_zero = probe_response_for_zero.take();
            let mut probe_zero_permit = initial_probe_permit.take();
            for worker_id in 0..worker_count_usize {
                let (initial_resp, initial_permit) = if worker_id == 0 {
                    (probe_zero.take(), probe_zero_permit.take())
                } else {
                    (None, None)
                };
                let pool = Arc::clone(&pool);
                let meta_save_lock = Arc::clone(&meta_save_lock);
                let speed_tracker = Arc::clone(&speed_tracker);
                let total_completed = total_completed.clone();
                let segment_stall_reconnects = segment_stall_reconnects.clone();
                let write_backend = write_backend.clone();
                let worker_abort = worker_abort.clone();
                let worker_error = worker_error.clone();
                let done_workers = done_workers.clone();
                let observed_live_validator = Arc::clone(&observed_live_validator);
                let shared_direct_url = Arc::clone(&shared_direct_range_url);
                let plan_ref = &plan;
                let dest_ref = &request.destination;
                let url_ref = &request.url;
                let etag_ref = response_etag.as_deref();
                let lm_ref = response_last_modified.as_deref();
                let url_digest_ref = &url_digest;
                let if_range_ref = if_range_val.as_deref();
                let prior_validator_ref = worker_prior_validator.as_ref();

                scope.spawn(move || {
                    let outcome = self.run_segment_worker(
                        worker_id,
                        worker_count_usize,
                        is_resume,
                        legacy_upgrade_tail_start,
                        refused_resume_restarts,
                        initial_resp,
                        initial_permit,
                        plan_ref,
                        dest_ref,
                        final_destination,
                        url_ref,
                        effective_profile,
                        presigned_key_ref,
                        &shared_direct_url,
                        etag_ref,
                        lm_ref,
                        expected_remote_validator,
                        prior_validator_ref,
                        &observed_live_validator,
                        url_digest_ref,
                        if_range_ref,
                        verification_ctx_ref,
                        &write_backend,
                        &pool,
                        &meta_save_lock,
                        &speed_tracker,
                        &total_completed,
                        &segment_stall_reconnects,
                        &worker_abort,
                        cancelled,
                        paused,
                        apply_access,
                        redirect_allowed,
                        can_carry_credentials,
                    );
                    if let Err(err) = outcome {
                        worker_abort.store(true, Ordering::Release);
                        if let Ok(mut slot) = worker_error.lock() {
                            // Authoritative origin auth rejections always supersede stale
                            // third-party CDN/S3 403s returned by waiting wave followers.
                            let replace = matches!(
                                (slot.as_ref(), &err),
                                (None, _)
                                    | (
                                        Some(SegmentedWorkerOutcome::WaveFollowerAuthRejected(_)),
                                        SegmentedWorkerOutcome::OriginAuthRejected(_),
                                    )
                            );
                            if replace {
                                *slot = Some(err);
                            }
                        }
                    }
                    done_workers.fetch_add(1, Ordering::Release);
                });
            }

            let mut last_reported = initial_bytes_completed;
            let mut last_reported_stalls: u64 = 0;
            let mut last_progress_at = Instant::now();
            let mut last_idle_report_at = Instant::now();
            while done_workers.load(Ordering::Acquire) < worker_count {
                let current = total_completed.load(Ordering::Relaxed);
                if current > last_reported {
                    self.effective_host_concurrency().progress(&request.url);
                    last_reported = current;
                    last_progress_at = Instant::now();
                    last_idle_report_at = last_progress_at;
                    progress(TransferUpdate::Progress(TransferProgress {
                        bytes_completed: current,
                        total_bytes: Some(total_length),
                        attempt,
                    }));
                } else if last_progress_at.elapsed()
                    >= crate::stream_health::STALL_SPEED_RESET_INTERVAL
                    && last_idle_report_at.elapsed()
                        >= crate::stream_health::STALL_SPEED_RESET_INTERVAL
                {
                    progress(TransferUpdate::ThroughputStalled {
                        attempt,
                        bytes_completed: current,
                    });
                    last_idle_report_at = Instant::now();
                }
                let stalls = segment_stall_reconnects.load(Ordering::Relaxed);
                while last_reported_stalls < stalls {
                    last_reported_stalls += 1;
                    progress(TransferUpdate::StallReconnect { attempt });
                }
                thread::sleep(Duration::from_millis(20));
            }
            let final_cur = total_completed.load(Ordering::Relaxed);
            if final_cur > last_reported {
                progress(TransferUpdate::Progress(TransferProgress {
                    bytes_completed: final_cur,
                    total_bytes: Some(total_length),
                    attempt,
                }));
            }
            let final_stalls = segment_stall_reconnects.load(Ordering::Relaxed);
            while last_reported_stalls < final_stalls {
                last_reported_stalls += 1;
                progress(TransferUpdate::StallReconnect { attempt });
            }
        });

        progress(TransferUpdate::BodyStopped { attempt });

        self.dynamic_segment_splits_count
            .fetch_add(pool.split_count(), Ordering::Relaxed);

        if !cancelled() {
            write_backend.sync_all().map_err(AttemptError::file_io)?;
        }
        {
            let _save_guard = meta_save_lock.lock();
            if let Some(meta_file) = write_backend.meta_file(&request.destination) {
                let _ = save_part_meta_checkpoint_with_verification(
                    &request.destination,
                    &meta_file,
                    &url_digest,
                    response_etag.clone(),
                    response_last_modified.clone(),
                    Some(pool.snapshot_meta()),
                    &part_verification_ctx,
                );
            }
        }
        // Release all `.part` / `.part.seg*` file handles immediately after checkpointing so
        // cancel/pause paths on Windows never leave handles open while merging or winding down.
        drop(write_backend);

        if let Some((live_val, live_diag)) = observed_live_validator
            .lock()
            .ok()
            .and_then(|mut guard| guard.take())
        {
            if let Some(s) = session {
                s.record_response_validator(live_val, live_diag)?;
            }
        }

        if let Ok(mut slot) = worker_error.lock() {
            if let Some(err) = slot.take() {
                return match err {
                    SegmentedWorkerOutcome::Attempt(err) => Err(err),
                    SegmentedWorkerOutcome::FallbackSingleStream => {
                        Ok(SegmentedAttemptOutcome::FallbackSingleStream)
                    }
                    SegmentedWorkerOutcome::OriginAuthRejected(resp)
                    | SegmentedWorkerOutcome::WaveFollowerAuthRejected(resp) => {
                        Ok(SegmentedAttemptOutcome::AuthRejected(*resp))
                    }
                };
            }
        }

        if cancelled() || paused() {
            return Ok(SegmentedAttemptOutcome::Completed(interrupted(
                &request.destination,
                attempt,
            )));
        }

        let snapshot = pool.snapshot_meta();
        if !pool.is_all_complete() {
            return Err(AttemptError::integrity(
                false,
                IntegrityDiagnostic::for_response(
                    IntegritySubtype::BodyFinalSizeMismatch,
                    StatusCode::PARTIAL_CONTENT,
                    total_completed.load(Ordering::Relaxed),
                    Some(Some(total_length)),
                    IntegritySizeRelation::Mismatch,
                ),
            ));
        }

        progress(TransferUpdate::EnterVerifying { attempt });

        if !did_preallocate {
            merge_segment_temp_files_sequential(
                &request.destination,
                &snapshot.segments,
                total_length,
                cancelled,
            )
            .map_err(AttemptError::file)?;
        }

        let promotion_sha256 = verify_and_hash_part(
            &part_path(&request.destination),
            checksum,
            Some(total_length),
            IntegrityResponseStatusClass::Partial206,
            if is_resume {
                IntegrityResumeState::Resume
            } else {
                IntegrityResumeState::Fresh
            },
            Some(total_length),
            cancelled,
        )?;
        let landed_sha = promotion_sha256.clone();
        // Persist verified `part_sha256` before promotion so a cancel/crash between
        // hashing and atomic rename never forces a checksum-less strict task to re-download.
        if request.strict_part_context && checksum.is_none() {
            if let Ok(meta_file) = fs::File::open(part_path(&request.destination)) {
                let mut ctx = part_verification_ctx.clone();
                ctx.part_sha256 = Some(landed_sha.clone());
                let _ = save_part_meta_checkpoint_with_verification(
                    &request.destination,
                    &meta_file,
                    &url_digest,
                    response_etag.clone(),
                    response_last_modified.clone(),
                    Some(snapshot.clone()),
                    &ctx,
                );
            }
        }
        self.finalize_and_promote(
            &request.destination,
            final_destination,
            Some(total_length),
            validation,
            promotion_sha256,
            cancelled,
        )?;
        if request.strict_part_context {
            write_sha256_sidecar(final_destination, &landed_sha);
        }
        self.segmented_transfers_count
            .fetch_add(1, Ordering::Relaxed);
        self.effective_host_concurrency()
            .record_clean_completion(&request.url);
        Ok(SegmentedAttemptOutcome::Completed(success(
            DownloadOutcome::Completed,
            total_length,
            attempt,
        )))
    }

    #[allow(clippy::too_many_arguments)]
    fn run_segment_worker(
        &self,
        worker_id: usize,
        worker_count: usize,
        is_resume: bool,
        legacy_upgrade_tail_start: Option<u64>,
        refused_resume_restarts: bool,
        mut pending_response: Option<Response>,
        mut pending_permit: Option<DomainConnectionPermit>,
        plan: &SegmentPlan,
        destination: &Path,
        final_destination: &Path,
        initial_url: &Url,
        effective_profile: DomainProfile,
        presigned_key: &PresignedCacheKey,
        direct_range_url: &std::sync::RwLock<Option<Url>>,
        expected_etag: Option<&str>,
        expected_lm: Option<&str>,
        expected_remote_validator: Option<&RemoteValidator>,
        prior_validator: Option<&RemoteValidator>,
        observed_live_validator: &Arc<Mutex<Option<(RemoteValidator, IntegrityDiagnostic)>>>,
        url_digest: &str,
        if_range: Option<&str>,
        verification_ctx: &PartVerificationContext,
        write_backend: &SegmentWriteBackend,
        pool: &Arc<DynamicSegmentPool>,
        meta_save_lock: &Arc<Mutex<()>>,
        speed_tracker: &Arc<RelativeSpeedTracker>,
        total_completed: &Arc<AtomicU64>,
        segment_stall_reconnects: &Arc<AtomicU64>,
        worker_abort: &Arc<AtomicBool>,
        cancelled: &(dyn Fn() -> bool + Sync),
        paused: &(dyn Fn() -> bool + Sync),
        apply_access: &(dyn Fn(RequestBuilder, &Url) -> Result<RequestBuilder, AttemptError>
              + Sync),
        redirect_allowed: &(dyn Fn(&Url, &Url) -> bool + Sync),
        can_carry_credentials: &(dyn Fn(&Url, &Url) -> bool + Sync),
    ) -> Result<(), SegmentedWorkerOutcome> {
        let mut stall_reconnects: u32 = 0;
        let mut zero_progress_stalls: u32 = 0;
        let mut buf = vec![0_u8; self.options.chunk_size.max(64 * 1024)];
        let mut last_meta_save = Instant::now();
        let limiter = self.effective_bandwidth_limiter();
        let save_snapshot_once = || {
            let _save_guard = meta_save_lock.lock();
            if let Some(meta_file) = write_backend.meta_file(destination) {
                let _ = save_part_meta_checkpoint_with_verification(
                    destination,
                    &meta_file,
                    url_digest,
                    expected_etag.map(str::to_owned),
                    expected_lm.map(str::to_owned),
                    Some(pool.snapshot_meta()),
                    verification_ctx,
                );
            }
        };

        'worker: loop {
            if cancelled() || worker_abort.load(Ordering::Acquire) {
                return Ok(());
            }
            if paused() {
                let _ = write_backend.sync_all();
                save_snapshot_once();
                while paused() {
                    if cancelled() || worker_abort.load(Ordering::Acquire) {
                        return Ok(());
                    }
                    thread::sleep(Duration::from_millis(50));
                }
            }

            let Some(acquired) = pool.acquire_or_split(worker_id) else {
                break 'worker;
            };
            let seg_id = acquired.seg_id;
            let seg_start = acquired.start;
            let mut partial_eof_retries: u32 = 0;
            let allow_segment_transient_retries = self.options.max_attempts > 1;
            let mut segment_transient_retries: u32 = 0;
            let mut segment_zero_progress_retries: u32 = 0;
            let mut force_connection_close = false;

            let mut speed_collapse =
                crate::stream_health::SpeedCollapseWatchdog::new(Default::default());
            let mut collapse_elapsed = Duration::ZERO;
            'segment: loop {
                if cancelled() || worker_abort.load(Ordering::Acquire) {
                    pool.release_segment(seg_id, worker_id, false);
                    return Ok(());
                }
                let Some((offset, req_end, written_now, seg_shed_count)) =
                    pool.prepare_segment_request(seg_id)
                else {
                    pool.release_segment(seg_id, worker_id, false);
                    break 'segment;
                };

                let open_probe_resp = if worker_id == 0 && seg_id == 0 && written_now == 0 {
                    pending_response.take()
                } else {
                    pending_response = None;
                    pending_permit = None;
                    None
                };
                let handed_off_permit = if open_probe_resp.is_some() {
                    pending_permit.take()
                } else {
                    pending_permit = None;
                    None
                };
                let legacy_tail_overlap = legacy_upgrade_tail_start
                    .filter(|&tail| offset == tail && tail > 0)
                    .map(|tail| tail.min(DEFAULT_RESUME_OVERLAP_BYTES))
                    .unwrap_or(0);
                let overlap = if open_probe_resp.is_some() {
                    0
                } else {
                    written_now
                        .min(self.engine_config.segmented_resume_overlap_bytes)
                        .max(legacy_tail_overlap)
                };
                let req_start = offset - overlap;

                let _domain_permit: Option<DomainConnectionPermit> = if handed_off_permit.is_some()
                {
                    handed_off_permit
                } else if effective_profile != DomainProfile::Generic {
                    match self
                        .effective_host_concurrency()
                        .acquire_profile_permit_pausable(
                            effective_profile,
                            &|| cancelled() || worker_abort.load(Ordering::Acquire),
                            paused,
                        ) {
                        PermitWaitOutcome::Acquired(p) => Some(p),
                        PermitWaitOutcome::Paused => {
                            pool.release_segment(seg_id, worker_id, false);
                            break 'segment;
                        }
                        PermitWaitOutcome::Cancelled => {
                            pool.release_segment(seg_id, worker_id, false);
                            return Ok(());
                        }
                    }
                } else {
                    None
                };

                let response = if let Some(resp) = open_probe_resp {
                    resp
                } else {
                    let range_header = format!("bytes={req_start}-{}", req_end - 1);
                    let cached_entry = self
                        .presigned_cache
                        .get_fresh(presigned_key, SystemTime::now());
                    // Single source of truth: NEVER fall back to an unversioned bare URL
                    // once `presigned_cache` expires into its 90s early-expiry margin.
                    let cached_direct_url =
                        cached_entry.as_ref().map(|entry| entry.direct_url.clone());
                    let cached_generation = cached_entry.as_ref().map(|entry| entry.generation);
                    let use_close_header = force_connection_close;
                    force_connection_close = false;
                    let target_url = cached_direct_url.as_ref().unwrap_or(initial_url);
                    let strip_creds_for_direct = cached_direct_url.is_some()
                        && should_strip_credentials_on_redirect(
                            initial_url,
                            target_url,
                            can_carry_credentials,
                        );
                    let first_attempt = if strip_creds_for_direct {
                        match self.uncredentialed_client() {
                            Ok(uncred) => self.send_with_range_header_ex(
                                &uncred,
                                target_url,
                                Some(&range_header),
                                if_range,
                                use_close_header,
                                cancelled,
                                paused,
                                |b, _| Ok(b),
                                |a, b| redirect_allowed(a, b),
                                can_carry_credentials,
                            ),
                            Err(err) => Err(err),
                        }
                    } else {
                        self.send_with_range_header_ex(
                            &self.active_streaming_client(),
                            target_url,
                            Some(&range_header),
                            if_range,
                            use_close_header,
                            cancelled,
                            paused,
                            |b, u| apply_access(b, u),
                            |a, b| redirect_allowed(a, b),
                            can_carry_credentials,
                        )
                    };
                    let final_attempt = match first_attempt {
                        Ok(Some(r))
                            if cached_direct_url.is_some()
                                && matches!(
                                    r.status(),
                                    StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
                                ) =>
                        {
                            if let Some(stale_url) = cached_direct_url.as_ref() {
                                let mut guard =
                                    direct_range_url.write().unwrap_or_else(|e| e.into_inner());
                                if guard.as_ref() == Some(stale_url) {
                                    *guard = None;
                                }
                            }
                            let rejected_direct_resp = r;
                            // Single-flight 401/403 re-sign barrier with wave failure propagation:
                            // if the Leader hits an upstream 401/403, waiting Followers abort
                            // cleanly instead of storming the origin serially.
                            if let Some(failed_gen) = cached_generation {
                                let resign_res =
                                    self.presigned_cache.resign_on_auth_rejection_wave(
                                        presigned_key,
                                        failed_gen,
                                        &|| cancelled() || worker_abort.load(Ordering::Acquire),
                                        paused,
                                        || {
                                            let reauth_resp = self.send_with_range_header_ex(
                                                &self.active_streaming_client(),
                                                initial_url,
                                                Some(&range_header),
                                                if_range,
                                                true,
                                                cancelled,
                                                paused,
                                                |b, u| apply_access(b, u),
                                                |a, b| redirect_allowed(a, b),
                                                can_carry_credentials,
                                            )?;
                                            let Some(resp) = reauth_resp else {
                                                return Ok(ResignResolveResult::NotCached(None));
                                            };
                                            if matches!(
                                                resp.status(),
                                                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
                                            ) {
                                                return Ok(ResignResolveResult::AuthRejected(resp));
                                            }
                                            if resp.status() == StatusCode::PARTIAL_CONTENT
                                                && resp.url() != initial_url
                                                && redirect_allowed(initial_url, resp.url())
                                            {
                                                let url = resp.url().clone();
                                                let hdrs = resp.headers().clone();
                                                let etag = hdrs
                                                    .get(ETAG)
                                                    .and_then(|v| v.to_str().ok())
                                                    .map(str::to_owned);
                                                return Ok(ResignResolveResult::Refreshed {
                                                    direct_url: url,
                                                    headers: Box::new(hdrs),
                                                    etag,
                                                    total_length: Some(plan.total_length()),
                                                    payload: resp,
                                                });
                                            }
                                            Ok(ResignResolveResult::NotCached(Some(resp)))
                                        },
                                    );
                                match resign_res {
                                    Ok(ResignWaveOutcome::LeaderPayload(resp)) => {
                                        if resp.status() == StatusCode::PARTIAL_CONTENT
                                            && resp.url() != initial_url
                                            && redirect_allowed(initial_url, resp.url())
                                        {
                                            *direct_range_url
                                                .write()
                                                .unwrap_or_else(|e| e.into_inner()) =
                                                Some(resp.url().clone());
                                        }
                                        Ok(Some(resp))
                                    }
                                    Ok(ResignWaveOutcome::Refreshed(refreshed)) => {
                                        *direct_range_url
                                            .write()
                                            .unwrap_or_else(|e| e.into_inner()) =
                                            Some(refreshed.direct_url.clone());
                                        if should_strip_credentials_on_redirect(
                                            initial_url,
                                            &refreshed.direct_url,
                                            can_carry_credentials,
                                        ) {
                                            match self.uncredentialed_client() {
                                                Ok(uncred) => self.send_with_range_header_ex(
                                                    &uncred,
                                                    &refreshed.direct_url,
                                                    Some(&range_header),
                                                    if_range,
                                                    false,
                                                    cancelled,
                                                    paused,
                                                    |b, _| Ok(b),
                                                    |a, b| redirect_allowed(a, b),
                                                    can_carry_credentials,
                                                ),
                                                Err(err) => Err(err),
                                            }
                                        } else {
                                            self.send_with_range_header_ex(
                                                &self.active_streaming_client(),
                                                &refreshed.direct_url,
                                                Some(&range_header),
                                                if_range,
                                                false,
                                                cancelled,
                                                paused,
                                                |b, u| apply_access(b, u),
                                                |a, b| redirect_allowed(a, b),
                                                can_carry_credentials,
                                            )
                                        }
                                    }
                                    Ok(ResignWaveOutcome::WaveAuthRejected) => {
                                        pool.release_segment(seg_id, worker_id, false);
                                        return Err(
                                            SegmentedWorkerOutcome::WaveFollowerAuthRejected(
                                                Box::new(rejected_direct_resp),
                                            ),
                                        );
                                    }
                                    Ok(ResignWaveOutcome::Cancelled) => Ok(None),
                                    Err(err) => Err(err),
                                }
                            } else {
                                drop(rejected_direct_resp);
                                self.send_with_range_header_ex(
                                    &self.active_streaming_client(),
                                    initial_url,
                                    Some(&range_header),
                                    if_range,
                                    true,
                                    cancelled,
                                    paused,
                                    |b, u| apply_access(b, u),
                                    |a, b| redirect_allowed(a, b),
                                    can_carry_credentials,
                                )
                            }
                        }
                        other => other,
                    };
                    let resp = match final_attempt {
                        Ok(Some(resp)) => resp,
                        Ok(None) => {
                            if !cancelled() && !worker_abort.load(Ordering::Acquire) && paused() {
                                drop(_domain_permit);
                                pool.release_segment(seg_id, worker_id, false);
                                break 'segment;
                            }
                            pool.release_segment(seg_id, worker_id, false);
                            return Ok(());
                        }
                        Err(attempt_err) => {
                            save_snapshot_once();
                            let _ = write_backend.sync_all();
                            if allow_segment_transient_retries
                                && attempt_err.retryable
                                && attempt_err.part == PartAction::Keep
                                && segment_zero_progress_retries < 2
                                && segment_transient_retries < 6
                            {
                                segment_transient_retries += 1;
                                segment_zero_progress_retries += 1;
                                if attempt_err.failure.reason_zh.contains("network_cause=") {
                                    force_connection_close = true;
                                    self.record_host_transport_error(target_url, true);
                                }
                                let base_delay = self
                                    .options
                                    .backoff
                                    .min(Duration::from_millis(500))
                                    .saturating_mul(segment_transient_retries);
                                let delay = attempt_err
                                    .retry_after_hint
                                    .map_or(base_delay, |hint| base_delay.max(hint));
                                if wait_backoff(delay, &|| {
                                    cancelled() || worker_abort.load(Ordering::Acquire)
                                }) {
                                    pool.release_segment(seg_id, worker_id, false);
                                    return Ok(());
                                }
                                continue 'segment;
                            }
                            pool.release_segment(seg_id, worker_id, false);
                            return Err(SegmentedWorkerOutcome::Attempt(attempt_err));
                        }
                    };
                    if resp.status() == StatusCode::PARTIAL_CONTENT
                        && resp.url() != initial_url
                        && cached_direct_url.as_ref() != Some(resp.url())
                        && redirect_allowed(initial_url, resp.url())
                        && fresh_range_url(resp.url())
                    {
                        let etag_owned = resp
                            .headers()
                            .get(ETAG)
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_owned);
                        let cached = self.presigned_cache.put(
                            presigned_key.clone(),
                            resp.url().clone(),
                            resp.headers(),
                            etag_owned,
                            Some(plan.total_length()),
                            SystemTime::now(),
                        );
                        *direct_range_url.write().unwrap_or_else(|e| e.into_inner()) =
                            Some(cached.direct_url);
                    }
                    let status = resp.status();
                    if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
                        pool.release_segment(seg_id, worker_id, false);
                        return Err(SegmentedWorkerOutcome::OriginAuthRejected(Box::new(resp)));
                    }
                    if status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error() {
                        let retry_after =
                            Self::bhoonidhi_aware_retry_after(initial_url, status, resp.headers());
                        let aimd_hint = retry_after.or_else(|| {
                            parse_retry_after_or_reset_headers(
                                resp.headers(),
                                status,
                                SystemTime::now(),
                            )
                        });
                        if matches!(
                            status,
                            StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE
                        ) {
                            self.effective_host_concurrency().record_pressure(
                                initial_url,
                                worker_count as u8,
                                aimd_hint,
                            );
                        }
                        pool.release_segment(seg_id, worker_id, false);
                        return Err(SegmentedWorkerOutcome::Attempt(
                            AttemptError::transient_for_status(status, aimd_hint),
                        ));
                    }
                    if status == StatusCode::OK {
                        pool.release_segment(seg_id, worker_id, false);
                        if is_resume || written_now > 0 {
                            let diagnostic = IntegrityDiagnostic::for_response(
                                IntegritySubtype::ValidatorMismatch,
                                status,
                                offset,
                                Some(Some(plan.total_length())),
                                IntegritySizeRelation::Unknown,
                            );
                            return Err(SegmentedWorkerOutcome::Attempt(
                                if refused_resume_restarts {
                                    AttemptError::resume_refused(diagnostic)
                                } else {
                                    AttemptError::integrity(false, diagnostic)
                                },
                            ));
                        }
                        return Err(SegmentedWorkerOutcome::FallbackSingleStream);
                    }
                    if status == StatusCode::RANGE_NOT_SATISFIABLE {
                        pool.release_segment(seg_id, worker_id, false);
                        let diagnostic = IntegrityDiagnostic::for_response(
                            IntegritySubtype::RangeNotSatisfiable,
                            status,
                            offset,
                            Some(Some(plan.total_length())),
                            IntegritySizeRelation::Unknown,
                        );
                        return Err(SegmentedWorkerOutcome::Attempt(
                            if refused_resume_restarts && (is_resume || written_now > 0) {
                                AttemptError::resume_refused(diagnostic)
                            } else {
                                AttemptError::integrity(false, diagnostic)
                            },
                        ));
                    }
                    if status != StatusCode::PARTIAL_CONTENT {
                        pool.release_segment(seg_id, worker_id, false);
                        return Err(SegmentedWorkerOutcome::Attempt(AttemptError::http_status(
                            status,
                        )));
                    }
                    self.record_response_metadata_if_absent(final_destination, &resp);
                    let parsed_cr = resp
                        .headers()
                        .get(CONTENT_RANGE)
                        .and_then(|v| v.to_str().ok())
                        .and_then(parse_content_range);
                    let Some(cr) = parsed_cr else {
                        pool.release_segment(seg_id, worker_id, false);
                        return Err(SegmentedWorkerOutcome::Attempt(AttemptError::integrity(
                            false,
                            IntegrityDiagnostic::for_response(
                                IntegritySubtype::ResponsePreparation,
                                status,
                                offset,
                                Some(Some(plan.total_length())),
                                IntegritySizeRelation::Unknown,
                            ),
                        )));
                    };
                    if cr.start != req_start
                        || cr.end_inclusive != req_end - 1
                        || cr.total != Some(plan.total_length())
                    {
                        pool.release_segment(seg_id, worker_id, false);
                        return Err(SegmentedWorkerOutcome::Attempt(AttemptError::integrity(
                            false,
                            IntegrityDiagnostic::for_response(
                                IntegritySubtype::ValidatorMismatch,
                                status,
                                offset,
                                Some(cr.total),
                                IntegritySizeRelation::Mismatch,
                            ),
                        )));
                    }
                    let cur_etag = resp
                        .headers()
                        .get(ETAG)
                        .and_then(|v| v.to_str().ok())
                        .and_then(strong_etag);
                    let expected_strong_etag = expected_etag.and_then(strong_etag);
                    if expected_strong_etag.is_some() && cur_etag != expected_strong_etag {
                        pool.release_segment(seg_id, worker_id, false);
                        return Err(SegmentedWorkerOutcome::Attempt(AttemptError::integrity(
                            false,
                            IntegrityDiagnostic::for_response(
                                IntegritySubtype::ValidatorMismatch,
                                status,
                                offset,
                                Some(cr.total),
                                IntegritySizeRelation::Equal,
                            ),
                        )));
                    }
                    let cur_lm = resp
                        .headers()
                        .get(LAST_MODIFIED)
                        .and_then(|v| v.to_str().ok())
                        .map(str::trim);
                    let expected_lm_trimmed = expected_lm.map(str::trim);
                    let requires_lm_check = matches!(
                        plan.identity(),
                        StableObjectIdentity::ConditionalLastModified { .. }
                    ) || expected_strong_etag.is_none();
                    if requires_lm_check
                        && expected_lm_trimmed.is_some()
                        && cur_lm != expected_lm_trimmed
                    {
                        pool.release_segment(seg_id, worker_id, false);
                        return Err(SegmentedWorkerOutcome::Attempt(AttemptError::integrity(
                            false,
                            IntegrityDiagnostic::for_response(
                                IntegritySubtype::ValidatorMismatch,
                                status,
                                offset,
                                Some(cr.total),
                                IntegritySizeRelation::Equal,
                            ),
                        )));
                    }
                    let worker_validator = response_validator(&resp, Some(plan.total_length()));
                    let worker_diag = IntegrityDiagnostic::for_response(
                        IntegritySubtype::ValidatorMismatch,
                        status,
                        offset,
                        Some(cr.total),
                        IntegritySizeRelation::Equal,
                    );
                    if let Some(expected_val) = expected_remote_validator {
                        if let Err(err) = ensure_response_validator_compatible(
                            expected_val,
                            &worker_validator,
                            worker_diag,
                        ) {
                            pool.release_segment(seg_id, worker_id, false);
                            return Err(SegmentedWorkerOutcome::Attempt(err));
                        }
                    }
                    if let Some(prior_val) = prior_validator {
                        if let Err(err) = ensure_response_validator_compatible(
                            prior_val,
                            &worker_validator,
                            worker_diag,
                        ) {
                            pool.release_segment(seg_id, worker_id, false);
                            return Err(SegmentedWorkerOutcome::Attempt(err));
                        }
                    }
                    if let Ok(mut live_guard) = observed_live_validator.lock() {
                        if let Some((prev_live, _)) = live_guard.as_mut() {
                            if let Err(err) = ensure_response_validator_compatible(
                                prev_live,
                                &worker_validator,
                                worker_diag,
                            ) {
                                pool.release_segment(seg_id, worker_id, false);
                                return Err(SegmentedWorkerOutcome::Attempt(err));
                            }
                            if prev_live.etag.is_none() {
                                prev_live.etag = worker_validator.etag;
                            }
                            if prev_live.last_modified.is_none() {
                                prev_live.last_modified = worker_validator.last_modified;
                            }
                            if prev_live.content_length.is_none() {
                                prev_live.content_length = worker_validator.content_length;
                            }
                        } else {
                            *live_guard = Some((worker_validator, worker_diag));
                        }
                    }
                    resp
                };

                let response_status = response.status();
                let expected_overlap = if overlap > 0 {
                    let overlap_len = usize::try_from(overlap).map_err(|_| {
                        pool.release_segment(seg_id, worker_id, false);
                        SegmentedWorkerOutcome::Attempt(AttemptError::integrity(
                            false,
                            IntegrityDiagnostic::for_response(
                                IntegritySubtype::ResponsePreparation,
                                response_status,
                                offset,
                                Some(Some(plan.total_length())),
                                IntegritySizeRelation::Unknown,
                            ),
                        ))
                    })?;
                    let mut expected_buf = vec![0_u8; overlap_len];
                    write_backend
                        .read_exact_at(seg_id, seg_start, req_start, &mut expected_buf)
                        .map_err(|err| {
                            pool.release_segment(seg_id, worker_id, false);
                            SegmentedWorkerOutcome::Attempt(AttemptError::file_io(err))
                        })?;
                    expected_buf
                } else {
                    Vec::new()
                };

                let mut conn_started = Instant::now();
                let mut watchdog = StallWatchdog::new(
                    self.effective_stall_enabled(),
                    self.engine_config.stall_min_bps,
                    self.engine_config.stall_window,
                    self.engine_config.no_byte_stall_timeout,
                );
                let mut reader = crate::stream_health::WatchdogStreamReader::new(
                    response,
                    watchdog.enabled,
                    buf.len(),
                    watchdog.poll_window(),
                );
                let is_direct_reader = reader.is_direct();
                let mut stream_guard = Some(limiter.begin_stream());

                if !expected_overlap.is_empty() {
                    let mut on_pause = || -> Result<(), AttemptError> {
                        save_snapshot_once();
                        let _ = write_backend.sync_all();
                        Ok(())
                    };
                    match self.verify_stream_overlap(
                        &mut reader,
                        &expected_overlap,
                        response_status,
                        offset,
                        Some(plan.total_length()),
                        &mut watchdog,
                        limiter,
                        &mut stream_guard,
                        Some(worker_abort),
                        cancelled,
                        paused,
                        &mut on_pause,
                    ) {
                        Ok(true) => {}
                        Ok(false) => {
                            drop(stream_guard);
                            pool.release_segment(seg_id, worker_id, false);
                            return Ok(());
                        }
                        Err(err) if err.stall_resume_offset.is_some() => {
                            self.effective_host_concurrency().stall(initial_url);
                            drop(stream_guard);
                            drop(reader);
                            save_snapshot_once();
                            let _ = write_backend.sync_all();
                            zero_progress_stalls += 1;
                            if stall_reconnects > self.engine_config.max_stall_reconnects
                                || zero_progress_stalls > 2
                            {
                                pool.release_segment(seg_id, worker_id, false);
                                return Err(SegmentedWorkerOutcome::Attempt(
                                    AttemptError::stall_exhausted(
                                        stall_reconnects,
                                        zero_progress_stalls,
                                    ),
                                ));
                            }
                            force_connection_close = true;
                            self.record_host_transport_error(initial_url, true);
                            self.stall_reconnect_count.fetch_add(1, Ordering::Relaxed);
                            segment_stall_reconnects.fetch_add(1, Ordering::Relaxed);
                            let reconnects = segment_stall_reconnects.load(Ordering::Relaxed);
                            let exponent = reconnects.saturating_sub(1).min(4);
                            let delay = Duration::from_millis(25_u64 * (1_u64 << exponent));
                            if wait_backoff(delay, &|| {
                                cancelled() || worker_abort.load(Ordering::Acquire)
                            }) {
                                pool.release_segment(seg_id, worker_id, false);
                                return Ok(());
                            }
                            continue 'segment;
                        }
                        Err(err) => {
                            drop(stream_guard);
                            pool.release_segment(seg_id, worker_id, false);
                            return Err(SegmentedWorkerOutcome::Attempt(err));
                        }
                    }
                    conn_started = Instant::now();
                }

                let mut stalled_this_stream = false;
                let mut paused_this_stream = false;
                let mut shed_this_stream = false;
                let mut stream_read_error: Option<AttemptError> = None;
                let mut disk_write_elapsed = Duration::ZERO;
                let mut bytes_this_conn: u64 = 0;
                let mut bytes_written_this_stream: u64 = 0;

                loop {
                    if cancelled() || worker_abort.load(Ordering::Acquire) {
                        drop(stream_guard);
                        pool.release_segment(seg_id, worker_id, false);
                        return Ok(());
                    }
                    if paused() {
                        paused_this_stream = true;
                        break;
                    }

                    let live_remaining = pool.live_remaining(seg_id);
                    if live_remaining == 0 {
                        break;
                    }
                    let max_read =
                        usize::try_from(live_remaining.min(buf.len() as u64)).unwrap_or(buf.len());
                    let acquire_started = (limiter.limit_bps() > 0).then(Instant::now);
                    let grant =
                        match limiter.acquire(max_read, cancelled, paused, Some(worker_abort)) {
                            AcquireOutcome::Granted(n) => n,
                            AcquireOutcome::Paused => continue,
                            AcquireOutcome::Cancelled => {
                                drop(stream_guard);
                                pool.release_segment(seg_id, worker_id, false);
                                return Ok(());
                            }
                        };
                    if let Some(started) = acquire_started {
                        watchdog.extend_for_pacing(started.elapsed());
                    }
                    let read_started = Instant::now();
                    let count = match reader.read(&mut buf[..grant]) {
                        Ok(0) => {
                            limiter.refund(grant);
                            break;
                        }
                        Ok(n) => {
                            limiter.refund(grant.saturating_sub(n));
                            n
                        }
                        Err(ref err)
                            if watchdog.enabled && crate::stream_health::is_io_timeout(err) =>
                        {
                            let idle_elapsed = read_started.elapsed();
                            collapse_elapsed = collapse_elapsed.saturating_add(idle_elapsed);
                            limiter.refund(grant);
                            if !crate::stream_health::is_watchdog_poll_timeout(err)
                                || watchdog.is_stalled(
                                    Instant::now(),
                                    limiter
                                        .effective_stall_min_bps(self.engine_config.stall_min_bps),
                                )
                            {
                                stalled_this_stream = true;
                                break;
                            }
                            continue;
                        }
                        Err(err) => {
                            limiter.refund(grant);
                            stream_read_error = Some(AttemptError::stream_read(&err));
                            break;
                        }
                    };
                    let claim = pool.claim_write(seg_id, count as u64);
                    if claim.allowed > 0 {
                        let allowed_usize = claim.allowed as usize;
                        let write_start = Instant::now();
                        if let Err(err) = write_backend.write_at(
                            seg_id,
                            seg_start,
                            claim.write_offset,
                            &buf[..allowed_usize],
                        ) {
                            pool.rollback_claimed(seg_id, claim.allowed);
                            drop(stream_guard);
                            speed_tracker.clear_worker(worker_id);
                            pool.release_segment(seg_id, worker_id, false);
                            return Err(SegmentedWorkerOutcome::Attempt(AttemptError::file_io(
                                err,
                            )));
                        }
                        if is_direct_reader {
                            disk_write_elapsed += write_start.elapsed();
                        }
                        pool.commit_written(seg_id, claim.allowed);
                        total_completed.fetch_add(claim.allowed, Ordering::Relaxed);
                        bytes_this_conn = bytes_this_conn.saturating_add(claim.allowed);
                        bytes_written_this_stream =
                            bytes_written_this_stream.saturating_add(claim.allowed);

                        if last_meta_save.elapsed() >= Duration::from_secs(5) {
                            save_snapshot_once();
                            last_meta_save = Instant::now();
                        }
                    }

                    let collapse_read_elapsed =
                        collapse_elapsed.saturating_add(read_started.elapsed());
                    collapse_elapsed = Duration::ZERO;
                    if speed_collapse.observe(
                        claim.allowed,
                        collapse_read_elapsed,
                        pool.live_remaining(seg_id),
                        speed_collapse.elapsed(),
                    ) {
                        force_connection_close = true;
                        self.record_host_transport_error(initial_url, true);
                        stalled_this_stream = true;
                        break;
                    }
                    watchdog.record(claim.allowed, Instant::now());
                    if claim.hit_shrunk_end {
                        break;
                    }
                    if watchdog.is_stalled(
                        Instant::now(),
                        limiter.effective_stall_min_bps(self.engine_config.stall_min_bps),
                    ) {
                        stalled_this_stream = true;
                        break;
                    }

                    if self.engine_config.slow_shed_enabled && worker_count > 1 {
                        let active_elapsed =
                            conn_started.elapsed().saturating_sub(if is_direct_reader {
                                disk_write_elapsed
                            } else {
                                Duration::ZERO
                            });
                        if speed_tracker.report_and_check_shed(
                            worker_id,
                            bytes_this_conn,
                            active_elapsed,
                            pool.live_remaining(seg_id),
                            seg_shed_count,
                            limiter.limit_bps(),
                            limiter.limit_generation(),
                            worker_count,
                        ) {
                            shed_this_stream = true;
                            break;
                        }
                    }
                }

                let final_active_elapsed =
                    conn_started.elapsed().saturating_sub(if is_direct_reader {
                        disk_write_elapsed
                    } else {
                        Duration::ZERO
                    });
                drop(stream_guard);
                drop(reader);

                if paused_this_stream {
                    // Release domain permit before returning to outer pause loop so sibling
                    // tasks on capped domains (e.g. CDSE <= 4, Bhoonidhi <= 2) never starve.
                    drop(_domain_permit);
                    speed_tracker.clear_worker(worker_id);
                    save_snapshot_once();
                    let _ = write_backend.sync_all();
                    pool.release_segment(seg_id, worker_id, false);
                    break 'segment;
                }

                if shed_this_stream {
                    speed_tracker.clear_worker(worker_id);
                    pool.release_segment(seg_id, worker_id, true);
                    self.slow_connection_shed_count
                        .fetch_add(1, Ordering::Relaxed);
                    save_snapshot_once();
                    thread::sleep(Duration::from_millis(25));
                    break 'segment;
                }

                if let Some(attempt_err) = stream_read_error {
                    speed_tracker.clear_worker(worker_id);
                    save_snapshot_once();
                    let _ = write_backend.sync_all();
                    if bytes_written_this_stream > 0 {
                        segment_zero_progress_retries = 0;
                    } else {
                        segment_zero_progress_retries += 1;
                    }
                    let can_retry = allow_segment_transient_retries
                        && attempt_err.retryable
                        && attempt_err.part == PartAction::Keep
                        && segment_transient_retries < 6
                        && (bytes_written_this_stream > 0 || segment_zero_progress_retries < 2);
                    if can_retry {
                        segment_transient_retries += 1;
                        if attempt_err.failure.reason_zh.contains("network_cause=") {
                            force_connection_close = true;
                            self.record_host_transport_error(initial_url, true);
                        }
                        let base_delay = self
                            .options
                            .backoff
                            .min(Duration::from_millis(500))
                            .saturating_mul(segment_transient_retries);
                        let delay = attempt_err
                            .retry_after_hint
                            .map_or(base_delay, |hint| base_delay.max(hint));
                        if wait_backoff(delay, &|| {
                            cancelled() || worker_abort.load(Ordering::Acquire)
                        }) {
                            pool.release_segment(seg_id, worker_id, false);
                            return Ok(());
                        }
                        continue 'segment;
                    }
                    pool.release_segment(seg_id, worker_id, false);
                    return Err(SegmentedWorkerOutcome::Attempt(attempt_err));
                }

                if stalled_this_stream {
                    self.effective_host_concurrency().stall(initial_url);
                    speed_tracker.clear_worker(worker_id);
                    save_snapshot_once();
                    let _ = write_backend.sync_all();
                    if bytes_written_this_stream > 0 {
                        zero_progress_stalls = 0;
                        stall_reconnects += 1;
                    } else {
                        zero_progress_stalls += 1;
                    }
                    if stall_reconnects > self.engine_config.max_stall_reconnects
                        || zero_progress_stalls > 2
                    {
                        pool.release_segment(seg_id, worker_id, false);
                        return Err(SegmentedWorkerOutcome::Attempt(
                            AttemptError::stall_exhausted(stall_reconnects, zero_progress_stalls),
                        ));
                    }
                    force_connection_close = true;
                    self.record_host_transport_error(initial_url, true);
                    self.stall_reconnect_count.fetch_add(1, Ordering::Relaxed);
                    segment_stall_reconnects.fetch_add(1, Ordering::Relaxed);
                    let reconnects = segment_stall_reconnects.load(Ordering::Relaxed);
                    let exponent = reconnects.saturating_sub(1).min(4);
                    let delay = Duration::from_millis(25_u64 * (1_u64 << exponent));
                    if wait_backoff(delay, &|| {
                        cancelled() || worker_abort.load(Ordering::Acquire)
                    }) {
                        pool.release_segment(seg_id, worker_id, false);
                        return Ok(());
                    }
                    continue 'segment;
                }

                if pool.prepare_segment_request(seg_id).is_none() {
                    speed_tracker.record_completed_stream(
                        worker_id,
                        bytes_this_conn,
                        final_active_elapsed,
                        limiter.limit_bps(),
                        limiter.limit_generation(),
                    );
                    pool.release_segment(seg_id, worker_id, false);
                    break 'segment;
                }

                speed_tracker.clear_worker(worker_id);
                if bytes_written_this_stream == 0 || partial_eof_retries >= 8 {
                    pool.release_segment(seg_id, worker_id, false);
                    return Err(SegmentedWorkerOutcome::Attempt(AttemptError::integrity(
                        false,
                        IntegrityDiagnostic::for_response(
                            IntegritySubtype::BodyFinalSizeMismatch,
                            StatusCode::PARTIAL_CONTENT,
                            offset,
                            Some(Some(plan.total_length())),
                            IntegritySizeRelation::Mismatch,
                        ),
                    )));
                }
                partial_eof_retries += 1;
                save_snapshot_once();
            }
        }
        Ok(())
    }
}

enum SegmentedAttemptOutcome {
    NotApplicable,
    Completed(TransferResult),
    FallbackWithFullResponse(Response, Option<DomainConnectionPermit>),
    FallbackSingleStream,
    AuthRejected(Response),
}

enum SegmentedWorkerOutcome {
    Attempt(AttemptError),
    FallbackSingleStream,
    OriginAuthRejected(Box<Response>),
    WaveFollowerAuthRejected(Box<Response>),
}

struct StallWatchdog {
    enabled: bool,
    window: Duration,
    started_at: Instant,
    samples: VecDeque<(Instant, u64)>,
    window_bytes: u64,
    no_byte: crate::stream_health::NoByteStallWatchdog,
}

impl StallWatchdog {
    fn new(enabled: bool, _min_bps: u64, window: Duration, no_byte_timeout: Duration) -> Self {
        Self {
            enabled,
            window,
            started_at: Instant::now(),
            samples: VecDeque::new(),
            window_bytes: 0,
            no_byte: crate::stream_health::NoByteStallWatchdog::new(enabled, no_byte_timeout),
        }
    }

    fn poll_window(&self) -> Duration {
        if self.no_byte.is_enabled() {
            self.window
                .min(self.no_byte_timeout())
                .max(Duration::from_millis(25))
        } else {
            self.window
        }
    }

    fn no_byte_timeout(&self) -> Duration {
        self.no_byte.timeout()
    }

    fn reset(&mut self) {
        let now = Instant::now();
        self.started_at = now;
        self.samples.clear();
        self.window_bytes = 0;
        self.no_byte.reset(now);
    }

    fn extend_for_pacing(&mut self, elapsed: Duration) {
        if !self.enabled || elapsed.is_zero() {
            return;
        }
        let now = Instant::now();
        self.started_at = self.started_at.checked_add(elapsed).unwrap_or(now).min(now);
        for (ts, _) in &mut self.samples {
            *ts = ts.checked_add(elapsed).unwrap_or(now).min(now);
        }
        self.no_byte.extend_for_pacing(elapsed);
    }

    fn prune(&mut self, now: Instant) {
        let Some(cutoff) = now.checked_sub(self.window) else {
            return;
        };
        while let Some(&(ts, bytes)) = self.samples.front() {
            if ts < cutoff {
                self.samples.pop_front();
                self.window_bytes = self.window_bytes.saturating_sub(bytes);
            } else {
                break;
            }
        }
    }

    fn record(&mut self, bytes: u64, now: Instant) {
        self.no_byte.record_bytes(bytes as usize, now);
        if bytes == 0 {
            return;
        }
        self.prune(now);
        if let Some((last_ts, last_bytes)) = self.samples.back_mut() {
            if now.saturating_duration_since(*last_ts) < Duration::from_millis(25) {
                *last_bytes = last_bytes.saturating_add(bytes);
                self.window_bytes = self.window_bytes.saturating_add(bytes);
                return;
            }
        }
        self.samples.push_back((now, bytes));
        self.window_bytes = self.window_bytes.saturating_add(bytes);
    }

    fn is_stalled(&mut self, now: Instant, effective_min_bps: u64) -> bool {
        if !self.enabled {
            return false;
        }
        if self.no_byte.is_stalled(now) {
            return true;
        }
        self.prune(now);
        if now.saturating_duration_since(self.started_at) < self.window {
            return false;
        }
        let window_ms = self.window.as_millis().max(1);
        let required = (u128::from(effective_min_bps) * window_ms) / 1000;
        let required = required.max(u128::from(u64::from(effective_min_bps > 0)));
        u128::from(self.window_bytes) < required
    }
}

/// The verification context stored in `.part.meta.json` at each checkpoint so
/// a later run can prove a recovered `.part` belongs to this transfer.
fn part_verification(
    expected_size: Option<u64>,
    checksum: Option<&ExpectedChecksum>,
    hashed_from_zero: bool,
    promotion_sha256: &Sha256Accumulator,
) -> PartVerificationContext {
    PartVerificationContext::for_transfer(
        expected_size,
        checksum,
        hashed_from_zero.then(|| promotion_sha256.snapshot_hex()),
    )
}

/// Promotes a complete `.part` to its destination, verifying the Provider
/// checksum (when one is known) before the bytes can become the final file.
fn finalize_verified_part(
    destination: &Path,
    expected: Option<u64>,
    checksum: Option<&ExpectedChecksum>,
    strict_part_context: bool,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<u64, AttemptError> {
    let sha = verify_and_hash_part(
        &part_path(destination),
        checksum,
        expected,
        IntegrityResponseStatusClass::Other,
        IntegrityResumeState::Resume,
        expected,
        cancelled,
    )?;
    let bytes = finalize_part_with_sha256_cancellable(destination, expected, &sha, Some(cancelled))
        .map_err(AttemptError::file)?;
    if strict_part_context {
        write_sha256_sidecar(destination, &sha);
    }
    Ok(bytes)
}

/// Records the verified SHA-256 of a landed science file beside it as
/// `<file>.sha256` (`"<hex>  <file name>\n"`, the `sha256sum` format). Strict
/// verified transfers write it so a checksum-less Provider response still has a
/// durable integrity record on disk next to the file.
pub(crate) fn write_sha256_sidecar(destination: &Path, sha256_hex: &str) {
    let Some(file_name) = destination.file_name().and_then(|name| name.to_str()) else {
        return;
    };
    let mut sidecar_os = destination.as_os_str().to_os_string();
    sidecar_os.push(".sha256");
    let sidecar = PathBuf::from(sidecar_os);
    let mut temp_os = sidecar.as_os_str().to_os_string();
    temp_os.push(".tmp");
    let temp = PathBuf::from(temp_os);
    let payload = format!("{sha256_hex}  {file_name}\n");
    if std::fs::write(&temp, payload).is_ok() {
        let _ = std::fs::rename(&temp, &sidecar);
    }
}

fn verify_and_hash_part(
    part: &Path,
    checksum: Option<&ExpectedChecksum>,
    expected_size: Option<u64>,
    response_status: IntegrityResponseStatusClass,
    resume_state: IntegrityResumeState,
    remote_total: Option<u64>,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<String, AttemptError> {
    let mut file = open_checked_download_read(part).map_err(AttemptError::file)?;
    let actual_size = file.metadata().map_err(AttemptError::file_io)?.len();
    if expected_size.is_some_and(|expected| expected != actual_size) {
        return Err(AttemptError::integrity(
            false,
            IntegrityDiagnostic {
                subtype: IntegritySubtype::BodyFinalSizeMismatch,
                response_status,
                resume: resume_state,
                remote_total: IntegrityRemoteTotalPresence::from_known(remote_total),
                size_relation: IntegritySizeRelation::Mismatch,
            },
        ));
    }
    let mut sha256_acc = Sha256Accumulator::default();
    let mut extra_acc = checksum
        .filter(|expected| expected.algorithm() != ChecksumAlgorithm::Sha256)
        .map(|expected| ChecksumAccumulator::new(expected.algorithm()));
    let mut buf = vec![0_u8; 1024 * 1024];
    loop {
        if cancelled() {
            return Err(AttemptError::cancelled());
        }
        let n = match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(AttemptError::file_io(err)),
        };
        sha256_acc.update(&buf[..n]);
        if let Some(acc) = extra_acc.as_mut() {
            acc.update(&buf[..n]);
        }
    }
    let sha256_hex = sha256_acc.finalize_hex();
    if let Some(expected) = checksum {
        let actual_hex = match extra_acc {
            Some(acc) => acc.finalize_hex(),
            None => sha256_hex.clone(),
        };
        if actual_hex != expected.value() {
            return Err(AttemptError::integrity(
                true,
                IntegrityDiagnostic {
                    subtype: IntegritySubtype::ChecksumMismatch,
                    response_status,
                    resume: resume_state,
                    remote_total: IntegrityRemoteTotalPresence::from_known(remote_total),
                    size_relation: IntegritySizeRelation::between(expected_size, Some(actual_size)),
                },
            ));
        }
    }
    let _ = verify_file_checksum;
    Ok(sha256_hex)
}

fn auth_allowed_redirect(initial: &Url, next: &Url) -> bool {
    if same_origin(initial, next) {
        return true;
    }
    initial.scheme() == "https"
        && next.scheme() == "https"
        && initial.host_str().is_some_and(trusted_earthdata_host)
        && next.host_str().is_some_and(trusted_earthdata_host)
}

fn redirect_scheme_allowed(initial: &Url, next: &Url) -> bool {
    matches!(next.scheme(), "https" | "http")
        && (initial.scheme() != "https" || next.scheme() == "https")
}

fn trusted_earthdata_host(host: &str) -> bool {
    crate::redirect_policy::is_earthdata_auth_host_str(host)
}

fn can_send_auth_on_url(url: &Url, profile: DomainProfile) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    if is_third_party_object_storage_host(url) {
        return false;
    }
    match profile {
        DomainProfile::AsfEarthdata => trusted_earthdata_host(host),
        DomainProfile::CdseCopernicus => {
            crate::redirect_policy::dns_domain_matches(host, "dataspace.copernicus.eu")
                || crate::redirect_policy::dns_domain_matches(host, "copernicus.eu")
        }
        DomainProfile::IsroBhoonidhi => crate::redirect_policy::is_bhoonidhi_host(url),
        _ => false,
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ResponseHeaderSnapshot {
    pub(crate) final_url: String,
    pub(crate) content_disposition: Option<String>,
    pub(crate) content_type: Option<String>,
}

#[cfg(test)]
mod earthdata_auth_host_tests {
    use super::*;

    #[test]
    fn federated_daac_preserves_earthdata_auth_and_third_party_s3_strips_it() {
        let laads = Url::parse("https://ladsweb.modaps.eosdis.nasa.gov/archive/a.h5").unwrap();
        let nsidc = Url::parse("https://n5eil01u.ecs.nsidc.org/DP4/a.h5").unwrap();
        let ornl = Url::parse("https://daac.ornl.gov/orders/a.nc").unwrap();
        let urs = Url::parse("https://urs.earthdata.nasa.gov/oauth/authorize").unwrap();
        let s3 = Url::parse("https://bucket.s3.amazonaws.com/a.h5?X-Amz-Signature=1").unwrap();
        let cf = Url::parse("https://d123.cloudfront.net/a.h5").unwrap();
        let evil = Url::parse("https://evil.example/a.h5").unwrap();

        assert!(can_send_auth_on_url(&laads, DomainProfile::AsfEarthdata));
        assert!(can_send_auth_on_url(&nsidc, DomainProfile::AsfEarthdata));
        assert!(can_send_auth_on_url(&ornl, DomainProfile::AsfEarthdata));
        assert!(auth_allowed_redirect(&laads, &urs));
        assert!(auth_allowed_redirect(&nsidc, &urs));
        assert!(auth_allowed_redirect(&ornl, &urs));
        assert!(!can_send_auth_on_url(&s3, DomainProfile::AsfEarthdata));
        assert!(!can_send_auth_on_url(&cf, DomainProfile::AsfEarthdata));
        assert!(!can_send_auth_on_url(&evil, DomainProfile::AsfEarthdata));
        assert!(!auth_allowed_redirect(&laads, &s3));
        assert!(!auth_allowed_redirect(&nsidc, &cf));
    }

    #[test]
    fn cloudfront_redirect_allowed_with_separate_redirect_allowlist_and_auth_stripped() {
        let origin = Url::parse("https://datapool.asf.alaska.edu/granule.tif").unwrap();
        let cf = Url::parse("https://d1bctmng8vmwga.cloudfront.net/granule.tif?sig=1").unwrap();
        let evil = Url::parse("https://evil.example.com/granule.tif").unwrap();

        let hop0_allow: HostAllowlistFn = Arc::new(|u| {
            u.host_str().is_some_and(|h| {
                h == "datapool.asf.alaska.edu" || h.ends_with(".earthdatacloud.nasa.gov")
            })
        });
        let redirect_allow: HostAllowlistFn = Arc::new(|u| {
            u.host_str().is_some_and(|h| {
                h == "datapool.asf.alaska.edu"
                    || h.ends_with(".earthdatacloud.nasa.gov")
                    || h.ends_with(".cloudfront.net")
            })
        });

        assert!(hop0_allow(&origin));
        assert!(!hop0_allow(&cf));
        assert!(!can_send_auth_on_url(&cf, DomainProfile::AsfEarthdata));
        assert!(crate::redirect_policy::default_redirect_target_allowed(
            &origin, &cf
        ));
        assert!(redirect_allow(&cf));
        assert!(!redirect_allow(&evil));
        assert!(should_strip_credentials_on_redirect(
            &origin,
            &cf,
            auth_allowed_redirect
        ));
    }
}

#[derive(Clone, Copy)]
struct ArtifactValidationInvocation<'a> {
    plan: &'a ArtifactValidationPlan,
    asset: &'a ResolvedAsset,
}

#[derive(Clone, Copy)]
struct CompletedArtifactValidationInvocation<'a> {
    registered: Option<ArtifactValidationInvocation<'a>>,
    burst: Option<BurstArtifactValidationKind>,
}

impl CompletedArtifactValidationInvocation<'_> {
    const fn none() -> Self {
        Self {
            registered: None,
            burst: None,
        }
    }
}

#[derive(Clone, Copy)]
enum BurstArtifactValidationKind {
    Tiff,
    Xml,
    UnsupportedRole,
}

impl BurstArtifactValidationKind {
    fn from_policy(policy: AuthRefreshPolicyId, asset: &ResolvedAsset) -> Option<Self> {
        if policy != AuthRefreshPolicyId::EarthdataBurstSessionV1 {
            return None;
        }
        Some(match asset.asset_role() {
            Some(AssetRole::Primary) => Self::Tiff,
            Some(AssetRole::Metadata) => Self::Xml,
            _ => Self::UnsupportedRole,
        })
    }
}

fn resolved_size_is_remote_authoritative(
    policy: AuthRefreshPolicyId,
    asset: &ResolvedAsset,
    validation: Option<BurstArtifactValidationKind>,
) -> bool {
    asset.remote_response_size_is_authoritative()
        || burst_catalog_size_is_advisory(policy, asset, validation)
}

fn burst_catalog_size_is_advisory(
    policy: AuthRefreshPolicyId,
    asset: &ResolvedAsset,
    validation: Option<BurstArtifactValidationKind>,
) -> bool {
    if policy != AuthRefreshPolicyId::EarthdataBurstSessionV1
        || !matches!(
            validation,
            Some(BurstArtifactValidationKind::Tiff | BurstArtifactValidationKind::Xml)
        )
    {
        return false;
    }
    asset.is_earthdata_burst_catalog_size_advisory_path()
}

#[derive(Debug)]
enum CompletedArtifactValidationError {
    Registered(ArtifactValidationError),
    Burst,
}

impl CompletedArtifactValidationError {
    const fn code(&self) -> &'static str {
        match self {
            Self::Registered(error) => error.code(),
            Self::Burst => "ASF_BURST_ARTIFACT_INVALID",
        }
    }

    const fn reason_zh(&self) -> &'static str {
        match self {
            Self::Registered(error) => error.reason_zh(),
            Self::Burst => "ASF Sentinel-1 Burst 资产未通过冻结角色对应的 TIFF/XML 校验。",
        }
    }

    const fn clears_part(&self) -> bool {
        matches!(self, Self::Burst)
    }

    /// Whether a later attempt may succeed: only a local read failure of a
    /// registered validator (the candidate is kept either way).
    const fn retryable(&self) -> bool {
        match self {
            Self::Registered(error) => error.retryable(),
            Self::Burst => false,
        }
    }
}

fn validate_completed_artifact(
    invocation: CompletedArtifactValidationInvocation<'_>,
    candidate_path: &Path,
) -> Result<(), CompletedArtifactValidationError> {
    if let Some(registered) = invocation.registered {
        registered
            .plan
            .validate(candidate_path, registered.asset)
            .map_err(CompletedArtifactValidationError::Registered)?;
    }
    match invocation.burst {
        Some(BurstArtifactValidationKind::Tiff) => validate_burst_tiff(candidate_path),
        Some(BurstArtifactValidationKind::Xml) => validate_burst_xml(candidate_path),
        Some(BurstArtifactValidationKind::UnsupportedRole) => {
            Err(CompletedArtifactValidationError::Burst)
        }
        None => Ok(()),
    }
}

fn validate_burst_tiff(candidate_path: &Path) -> Result<(), CompletedArtifactValidationError> {
    let mut file =
        fs::File::open(candidate_path).map_err(|_| CompletedArtifactValidationError::Burst)?;
    let length = file
        .metadata()
        .map_err(|_| CompletedArtifactValidationError::Burst)?
        .len();
    if length < 14 {
        return Err(CompletedArtifactValidationError::Burst);
    }

    let mut header = [0_u8; 8];
    file.read_exact(&mut header)
        .map_err(|_| CompletedArtifactValidationError::Burst)?;
    let little_endian = match &header[..4] {
        b"II*\0" => true,
        b"MM\0*" => false,
        _ => return Err(CompletedArtifactValidationError::Burst),
    };
    let read_u16 = |bytes: [u8; 2]| {
        if little_endian {
            u16::from_le_bytes(bytes)
        } else {
            u16::from_be_bytes(bytes)
        }
    };
    let read_u32 = |bytes: [u8; 4]| {
        if little_endian {
            u32::from_le_bytes(bytes)
        } else {
            u32::from_be_bytes(bytes)
        }
    };
    let first_ifd = u64::from(read_u32(header[4..8].try_into().unwrap()));
    if first_ifd < 8 || first_ifd.checked_add(2).is_none_or(|end| end > length) {
        return Err(CompletedArtifactValidationError::Burst);
    }
    file.seek(SeekFrom::Start(first_ifd))
        .map_err(|_| CompletedArtifactValidationError::Burst)?;
    let mut count = [0_u8; 2];
    file.read_exact(&mut count)
        .map_err(|_| CompletedArtifactValidationError::Burst)?;
    let entry_count = u64::from(read_u16(count));
    let directory_end = first_ifd
        .checked_add(2)
        .and_then(|value| {
            entry_count
                .checked_mul(12)
                .and_then(|size| value.checked_add(size))
        })
        .and_then(|value| value.checked_add(4))
        .ok_or(CompletedArtifactValidationError::Burst)?;
    if directory_end > length {
        return Err(CompletedArtifactValidationError::Burst);
    }
    Ok(())
}

const MAX_BURST_XML_BYTES: u64 = 64 * 1024 * 1024;
const MAX_BURST_XML_DEPTH: usize = 256;
const MAX_BURST_XML_EVENTS: usize = 1_000_000;

fn validate_burst_xml(candidate_path: &Path) -> Result<(), CompletedArtifactValidationError> {
    let file =
        fs::File::open(candidate_path).map_err(|_| CompletedArtifactValidationError::Burst)?;
    if file
        .metadata()
        .map_err(|_| CompletedArtifactValidationError::Burst)?
        .len()
        > MAX_BURST_XML_BYTES
    {
        return Err(CompletedArtifactValidationError::Burst);
    }
    let mut bytes = Vec::new();
    file.take(MAX_BURST_XML_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| CompletedArtifactValidationError::Burst)?;
    if bytes.is_empty() || bytes.len() as u64 > MAX_BURST_XML_BYTES {
        return Err(CompletedArtifactValidationError::Burst);
    }
    let bytes = bytes
        .strip_prefix(&[0xef, 0xbb, 0xbf])
        .unwrap_or(bytes.as_slice());
    std::str::from_utf8(bytes).map_err(|_| CompletedArtifactValidationError::Burst)?;
    let mut reader = Reader::from_reader(bytes);
    let mut buffer = Vec::new();
    let mut depth = 0_usize;
    let mut event_count = 0_usize;
    let mut root_seen = false;
    let mut root_closed = false;
    let mut declaration_seen = false;

    loop {
        event_count = event_count
            .checked_add(1)
            .filter(|count| *count <= MAX_BURST_XML_EVENTS)
            .ok_or(CompletedArtifactValidationError::Burst)?;
        let event = reader
            .read_event_into(&mut buffer)
            .map_err(|_| CompletedArtifactValidationError::Burst)?;
        match event {
            Event::Start(event) => {
                validate_xml_attributes(&event)?;
                if depth == 0 {
                    if root_seen || root_closed || rejected_burst_xml_root(event.name().as_ref()) {
                        return Err(CompletedArtifactValidationError::Burst);
                    }
                    root_seen = true;
                }
                depth = depth
                    .checked_add(1)
                    .filter(|value| *value <= MAX_BURST_XML_DEPTH)
                    .ok_or(CompletedArtifactValidationError::Burst)?;
            }
            Event::Empty(event) => {
                validate_xml_attributes(&event)?;
                if depth == 0 {
                    if root_seen || root_closed || rejected_burst_xml_root(event.name().as_ref()) {
                        return Err(CompletedArtifactValidationError::Burst);
                    }
                    root_seen = true;
                    root_closed = true;
                }
            }
            Event::End(_) => {
                depth = depth
                    .checked_sub(1)
                    .ok_or(CompletedArtifactValidationError::Burst)?;
                if depth == 0 {
                    root_closed = true;
                }
            }
            Event::Text(text) => {
                if depth == 0 && !text.iter().all(|byte| byte.is_ascii_whitespace()) {
                    return Err(CompletedArtifactValidationError::Burst);
                }
            }
            Event::CData(_) if depth == 0 => {
                return Err(CompletedArtifactValidationError::Burst);
            }
            Event::Decl(declaration) => {
                if declaration_seen || root_seen || depth != 0 {
                    return Err(CompletedArtifactValidationError::Burst);
                }
                declaration
                    .xml_version()
                    .map_err(|_| CompletedArtifactValidationError::Burst)?;
                if declaration.encoding().is_some_and(|encoding| {
                    encoding
                        .map(|value| {
                            !value.eq_ignore_ascii_case(b"utf-8")
                                && !value.eq_ignore_ascii_case(b"utf8")
                        })
                        .unwrap_or(true)
                }) {
                    return Err(CompletedArtifactValidationError::Burst);
                }
                declaration_seen = true;
            }
            Event::GeneralRef(reference) => {
                if depth == 0 || !safe_xml_reference(reference.as_ref()) {
                    return Err(CompletedArtifactValidationError::Burst);
                }
            }
            Event::PI(_) | Event::DocType(_) => {
                return Err(CompletedArtifactValidationError::Burst);
            }
            Event::Comment(_) | Event::CData(_) => {}
            Event::Eof => {
                return if root_seen && root_closed && depth == 0 {
                    Ok(())
                } else {
                    Err(CompletedArtifactValidationError::Burst)
                };
            }
        }
        buffer.clear();
    }
}

fn validate_xml_attributes(
    event: &quick_xml::events::BytesStart<'_>,
) -> Result<(), CompletedArtifactValidationError> {
    for attribute in event.attributes() {
        attribute.map_err(|_| CompletedArtifactValidationError::Burst)?;
    }
    Ok(())
}

fn rejected_burst_xml_root(name: &[u8]) -> bool {
    let local_name = name.rsplit(|byte| *byte == b':').next().unwrap_or(name);
    [
        b"html".as_slice(),
        b"login".as_slice(),
        b"error".as_slice(),
        b"errors".as_slice(),
        b"exception".as_slice(),
        b"accessdenied".as_slice(),
    ]
    .iter()
    .any(|rejected| local_name.eq_ignore_ascii_case(rejected))
}

fn safe_xml_reference(reference: &[u8]) -> bool {
    matches!(reference, b"amp" | b"lt" | b"gt" | b"apos" | b"quot")
        || reference
            .strip_prefix(b"#")
            .is_some_and(|digits| !digits.is_empty() && digits.iter().all(u8::is_ascii_digit))
        || reference
            .strip_prefix(b"#x")
            .is_some_and(|digits| !digits.is_empty() && digits.iter().all(u8::is_ascii_hexdigit))
}

enum ProxyHopDispatch {
    DirectOrClient,
    PinnedBridge(crate::redirect_policy::IpPinnedConnectProxyGuard, Client),
    ValidatedHopClient(Client),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RedirectRejectionReason {
    InvalidLocation,
    SelfRedirect,
    RepeatOauthReturn,
    SchemeRejected,
    PolicyRejected,
}

impl RedirectRejectionReason {
    const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidLocation => "invalid_location",
            Self::SelfRedirect => "self_redirect",
            Self::RepeatOauthReturn => "repeat_oauth_return",
            Self::SchemeRejected => "scheme_rejected",
            Self::PolicyRejected => "policy_rejected",
        }
    }
}

struct AttemptError {
    failure: DownloadFailure,
    retryable: bool,
    cancelled: bool,
    part: PartAction,
    stall_resume_offset: Option<u64>,
    retry_after_hint: Option<Duration>,
}

/// What happens to the `.part` file after a failed attempt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PartAction {
    Keep,
    Remove,
    /// Renamed to `<name>.part.eostage-conflict-<UTC>`, never deleted.
    SetAside,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum IntegritySubtype {
    RangeNotSatisfiable,
    ResponsePreparation,
    ExpectedRemoteTotalMismatch,
    ValidatorMismatch,
    BodyFinalSizeMismatch,
    ChecksumMismatch,
    ResolvedIdentityMismatch,
    ResolvedChecksumInvalid,
    UnverifiableResponse,
}

impl IntegritySubtype {
    const fn as_str(self) -> &'static str {
        match self {
            Self::RangeNotSatisfiable => "range_not_satisfiable",
            Self::ResponsePreparation => "response_preparation",
            Self::ExpectedRemoteTotalMismatch => "expected_remote_total_mismatch",
            Self::ValidatorMismatch => "validator_mismatch",
            Self::BodyFinalSizeMismatch => "body_final_size_mismatch",
            Self::ChecksumMismatch => "checksum_mismatch",
            Self::ResolvedIdentityMismatch => "resolved_identity_mismatch",
            Self::ResolvedChecksumInvalid => "resolved_checksum_invalid",
            Self::UnverifiableResponse => "unverifiable_response",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum IntegrityResponseStatusClass {
    Success2xx,
    Partial206,
    Range416,
    Other,
}

impl IntegrityResponseStatusClass {
    fn from_status(status: StatusCode) -> Self {
        if status == StatusCode::PARTIAL_CONTENT {
            Self::Partial206
        } else if status == StatusCode::RANGE_NOT_SATISFIABLE {
            Self::Range416
        } else if status.is_success() {
            Self::Success2xx
        } else {
            Self::Other
        }
    }

    const fn as_str(self) -> &'static str {
        match self {
            Self::Success2xx => "2xx",
            Self::Partial206 => "206",
            Self::Range416 => "416",
            Self::Other => "other",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum IntegrityResumeState {
    Fresh,
    Resume,
}

impl IntegrityResumeState {
    const fn from_offset(offset: u64) -> Self {
        if offset == 0 {
            Self::Fresh
        } else {
            Self::Resume
        }
    }

    const fn as_str(self) -> &'static str {
        match self {
            Self::Fresh => "fresh",
            Self::Resume => "resume",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum IntegrityRemoteTotalPresence {
    Present,
    Absent,
    Unknown,
}

impl IntegrityRemoteTotalPresence {
    const fn from_known(value: Option<u64>) -> Self {
        if value.is_some() {
            Self::Present
        } else {
            Self::Absent
        }
    }

    const fn as_str(self) -> &'static str {
        match self {
            Self::Present => "present",
            Self::Absent => "absent",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum IntegritySizeRelation {
    Equal,
    Mismatch,
    Unknown,
}

impl IntegritySizeRelation {
    const fn between(expected: Option<u64>, actual: Option<u64>) -> Self {
        match (expected, actual) {
            (Some(left), Some(right)) if left == right => Self::Equal,
            (Some(_), Some(_)) => Self::Mismatch,
            _ => Self::Unknown,
        }
    }

    const fn as_str(self) -> &'static str {
        match self {
            Self::Equal => "equal",
            Self::Mismatch => "mismatch",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct IntegrityDiagnostic {
    subtype: IntegritySubtype,
    response_status: IntegrityResponseStatusClass,
    resume: IntegrityResumeState,
    remote_total: IntegrityRemoteTotalPresence,
    size_relation: IntegritySizeRelation,
}

impl IntegrityDiagnostic {
    fn for_response(
        subtype: IntegritySubtype,
        status: StatusCode,
        resume_from: u64,
        remote_total: Option<Option<u64>>,
        size_relation: IntegritySizeRelation,
    ) -> Self {
        Self {
            subtype,
            response_status: IntegrityResponseStatusClass::from_status(status),
            resume: IntegrityResumeState::from_offset(resume_from),
            remote_total: remote_total.map_or(
                IntegrityRemoteTotalPresence::Unknown,
                IntegrityRemoteTotalPresence::from_known,
            ),
            size_relation,
        }
    }
}

fn integrity_reason(base: &str, diagnostic: IntegrityDiagnostic) -> String {
    format!(
        "{} INTEGRITY_DIAGNOSTIC subtype={} response_status={} resume={} remote_total={} size_relation={}",
        base,
        diagnostic.subtype.as_str(),
        diagnostic.response_status.as_str(),
        diagnostic.resume.as_str(),
        diagnostic.remote_total.as_str(),
        diagnostic.size_relation.as_str(),
    )
}

impl AttemptError {
    fn from_parts(failure: DownloadFailure, retryable: bool, part: PartAction) -> Self {
        Self {
            failure,
            retryable,
            cancelled: false,
            part,
            stall_resume_offset: None,
            retry_after_hint: None,
        }
    }

    fn cancelled() -> Self {
        Self {
            failure: DownloadFailure {
                code: "DL001".to_string(),
                reason_zh: "下载已中断，已保留 .part 文件，可继续断点续传。".to_string(),
                retryable: true,
            },
            retryable: true,
            cancelled: true,
            part: PartAction::Keep,
            stall_resume_offset: None,
            retry_after_hint: None,
        }
    }

    fn stalled(resume_offset: u64) -> Self {
        Self {
            failure: DownloadFailure {
                code: "DL005".to_string(),
                reason_zh:
                    "下载连接低速或无响应停滞，正在从断点重连。 transport_cause=stream_stalled"
                        .to_string(),
                retryable: true,
            },
            retryable: true,
            cancelled: false,
            part: PartAction::Keep,
            stall_resume_offset: Some(resume_offset),
            retry_after_hint: None,
        }
    }

    fn credential_for_status(status: StatusCode, profile: DomainProfile) -> Self {
        let code_u16 = status.as_u16();
        let canonical = status.canonical_reason().unwrap_or("unknown");
        let is_earthdata_or_generic = matches!(
            profile,
            DomainProfile::AsfEarthdata | DomainProfile::Generic
        );
        let reason_zh = if status == StatusCode::FORBIDDEN {
            if is_earthdata_or_generic {
                format!(
                    "Earthdata 或远端服务器拒绝访问当前资源（HTTP 403 Forbidden），请确认账号权限或资源可用性。 HTTP response status={code_u16} reason={canonical}"
                )
            } else {
                format!(
                    "远端服务器拒绝访问当前资源（HTTP 403 Forbidden），请确认账号权限或资源可用性。 HTTP response status={code_u16} reason={canonical}"
                )
            }
        } else if is_earthdata_or_generic {
            format!(
                "Earthdata 或远端认证凭据被拒绝（HTTP {code_u16} {canonical}），请检查账号密码、令牌或会话状态。 HTTP response status={code_u16} reason={canonical}"
            )
        } else {
            format!(
                "远端认证凭据被拒绝（HTTP {code_u16} {canonical}），请检查账号密码、令牌或会话状态。 HTTP response status={code_u16} reason={canonical}"
            )
        };
        Self::from_parts(
            DownloadFailure {
                code: "DL004".to_string(),
                reason_zh,
                retryable: false,
            },
            false,
            PartAction::Keep,
        )
    }

    fn stall_exhausted(stall_reconnects: u32, zero_progress_stalls: u32) -> Self {
        let reason_zh = if zero_progress_stalls > 2 {
            format!(
                "下载速率持续停滞且连续 {zero_progress_stalls} 次重连无数据进展，已保留断点，请检查网络或代理设置后重试。 network_cause=timeout transport_cause=stream_stalled [source=network]"
            )
        } else {
            format!(
                "下载连接多次停滞无响应（已重连 {stall_reconnects} 次），已保留断点，请检查网络或代理稳定性后重试。 network_cause=timeout transport_cause=stream_stalled [source=network]"
            )
        };
        Self::from_parts(
            DownloadFailure {
                code: "DL005".to_string(),
                reason_zh,
                retryable: true,
            },
            true,
            PartAction::Keep,
        )
    }

    fn segment_range_retry() -> Self {
        Self::from_parts(
            DownloadFailure {
                code: "DL005".to_string(),
                reason_zh: "远端分段 Range 响应不完整或偏移不一致，已保留断点，请稍后重试。 network_cause=stream_interrupted [source=network]".to_string(),
                retryable: true,
            },
            true,
            PartAction::Keep,
        )
    }

    fn stream_read(error: &std::io::Error) -> Self {
        let raw_text = error.to_string();
        let net_cause = crate::transient_retry::classify_network_error_text(&raw_text);
        let cause_zh = match error.kind() {
            std::io::ErrorKind::ConnectionReset => {
                "下载连接被远端服务器重置（ConnectionReset），已保留断点，请稍后重试。"
            }
            std::io::ErrorKind::UnexpectedEof => {
                "下载数据流意外提前结束（UnexpectedEof），已保留断点，请稍后重试。"
            }
            std::io::ErrorKind::BrokenPipe => {
                "下载连接通道意外断开（BrokenPipe），已保留断点，请稍后重试。"
            }
            std::io::ErrorKind::ConnectionAborted => {
                "下载连接被中止（ConnectionAborted），已保留断点，请检查网络或代理后重试。"
            }
            std::io::ErrorKind::TimedOut => {
                "读取远端数据流超时（TimedOut），已保留断点，请检查网络稳定性后重试。"
            }
            _ => match net_cause {
                "tls" => "安全传输（TLS）通道在读取数据时中断，已保留断点，请检查代理或证书设置。",
                "proxy" => "代理转发下载数据流中断，已保留断点，请检查代理配置后重试。",
                "timeout" => "读取远端数据流超时，已保留断点，请检查网络稳定性后重试。",
                "dns" => "域名解析失败（DNS 异常），已保留断点，请检查网络或 DNS 设置。",
                _ => "读取远端响应数据流中断，已保留断点，请检查网络后重试。",
            },
        };
        let effective_cause = match error.kind() {
            std::io::ErrorKind::TimedOut => "timeout",
            std::io::ErrorKind::ConnectionReset
            | std::io::ErrorKind::UnexpectedEof
            | std::io::ErrorKind::BrokenPipe
            | std::io::ErrorKind::ConnectionAborted => "stream_interrupted",
            _ if net_cause != "unknown" => net_cause,
            _ => "stream_interrupted",
        };
        let kind_label = format!("{:?}", error.kind());
        let is_tls_cert = request_error_is_tls_certificate(error);
        let reason_zh = if is_tls_cert {
            format!(
                "{cause_zh} stream_io_kind={kind_label} [transport_cause=tls_certificate source=tls_certificate]"
            )
        } else {
            format!(
                "{cause_zh} stream_io_kind={kind_label} network_cause={effective_cause} [source=network]"
            )
        };
        Self::from_parts(
            DownloadFailure {
                code: "DL005".to_string(),
                reason_zh,
                retryable: !is_tls_cert,
            },
            !is_tls_cert,
            PartAction::Keep,
        )
    }

    fn transient_for_status(status: StatusCode, retry_after: Option<Duration>) -> Self {
        let mut failure = transient_failure();
        let code_u16 = status.as_u16();
        failure.reason_zh = match status {
            StatusCode::TOO_MANY_REQUESTS => match retry_after {
                Some(d) => format!(
                    "远程服务器触发限流（HTTP 429，Retry-After={}s），已保留断点，请稍后重试或降低并发数。 [source=network]",
                    d.as_secs()
                ),
                None => {
                    "远程服务器触发限流（HTTP 429），已保留断点，请稍后重试或降低并发数。 [source=network]"
                        .to_owned()
                }
            },
            StatusCode::BAD_GATEWAY => {
                "上游网关返回异常（HTTP 502 Bad Gateway），已保留断点，请稍后重试。 [source=network]"
                    .to_owned()
            }
            StatusCode::SERVICE_UNAVAILABLE => {
                "远程数据服务暂时不可用（HTTP 503 Service Unavailable），已保留断点，请稍后重试。 [source=network]"
                    .to_owned()
            }
            StatusCode::GATEWAY_TIMEOUT => {
                "远程网关响应超时（HTTP 504 Gateway Timeout），已保留断点，请稍后重试。 [source=network]"
                    .to_owned()
            }
            _ => format!(
                "远程服务器返回临时异常（HTTP {code_u16}），已保留断点，请稍后重试。 [source=network]"
            ),
        };
        Self {
            failure,
            retryable: true,
            cancelled: false,
            part: PartAction::Keep,
            stall_resume_offset: None,
            retry_after_hint: retry_after,
        }
    }

    fn transport(error: reqwest::Error) -> Self {
        let net_cause = crate::transient_retry::classify_reqwest_network_cause(&error);
        let cause = if request_error_is_tls_certificate(&error) {
            TransportFailureCause::TlsCertificate
        } else if error.is_timeout() || error.is_connect() || error.is_request() || error.is_body()
        {
            TransportFailureCause::Network
        } else {
            TransportFailureCause::Other
        };
        let raw_without_url = error.without_url().to_string();
        let (message, redacted) = sanitize_download_diagnostic_text(&raw_without_url);
        let reason = transport_failure_reason_detailed(&message, redacted, cause, Some(net_cause));
        Self::from_parts(
            DownloadFailure {
                code: "DL005".to_string(),
                reason_zh: reason,
                retryable: true,
            },
            true,
            PartAction::Keep,
        )
    }

    fn dns_transient(target: &Url, error: &crate::redirect_policy::SsrfDnsError) -> Self {
        let host = target
            .host_str()
            .filter(|h| !h.is_empty() && h.len() <= 253)
            .unwrap_or("unavailable");
        let (detail, _) = sanitize_download_diagnostic_text(error.detail());
        Self::from_parts(
            DownloadFailure {
                code: "DL005".to_string(),
                reason_zh: format!(
                    "域名解析超时或暂时失败（host={host}，detail={detail}），已保留断点并将自动重试。 network_cause=dns [source=network]"
                ),
                retryable: true,
            },
            true,
            PartAction::Keep,
        )
    }

    fn ssrf_blocked(target: &Url, error: &crate::redirect_policy::SsrfDnsError) -> Self {
        let host = target
            .host_str()
            .filter(|h| !h.is_empty() && h.len() <= 253)
            .unwrap_or("unavailable");
        let (detail, _) = sanitize_download_diagnostic_text(error.detail());
        Self::from_parts(
            DownloadFailure {
                code: "DL005".to_string(),
                reason_zh: format!(
                    "目标主机 {} 解析到非公网或受限地址（{}），已被安全策略拒绝。 [source=ssrf]",
                    host, detail
                ),
                retryable: false,
            },
            false,
            PartAction::Keep,
        )
    }

    fn sanitized_host(url: &Url) -> &str {
        url.host_str()
            .filter(|host| !host.is_empty() && host.len() <= 253)
            .unwrap_or("unavailable")
    }

    fn proxy_dns_transient(url: &Url, detail: &str) -> Self {
        let host = Self::sanitized_host(url);
        let (sanitized_detail, redacted) = sanitize_download_diagnostic_text(detail);
        let mut reason = format!(
            "代理服务器域名解析暂时失败，将自动重试。 host={host} cause={sanitized_detail}"
        );
        if redacted {
            reason.push_str(" secret_material_redacted=true");
        }
        reason.push_str(" network_cause=proxy [source=network]");
        Self::from_parts(
            DownloadFailure {
                code: "DL005".to_string(),
                reason_zh: reason,
                retryable: true,
            },
            true,
            PartAction::Keep,
        )
    }

    fn proxy_bridge_init_transient(url: &Url, detail: &str) -> Self {
        let host = Self::sanitized_host(url);
        let (sanitized_detail, redacted) = sanitize_download_diagnostic_text(detail);
        let mut reason = format!(
            "本地代理安全连接桥初始化失败，将自动重试。 host={host} cause={sanitized_detail}"
        );
        if redacted {
            reason.push_str(" secret_material_redacted=true");
        }
        reason.push_str(" network_cause=proxy [source=network]");
        Self::from_parts(
            DownloadFailure {
                code: "DL005".to_string(),
                reason_zh: reason,
                retryable: true,
            },
            true,
            PartAction::Keep,
        )
    }

    fn proxy_policy_rejected(
        url: &Url,
        kind: crate::redirect_policy::ProxyPolicyRejectionKind,
    ) -> Self {
        let host = Self::sanitized_host(url);
        Self::from_parts(
            DownloadFailure {
                code: "DL005".to_string(),
                reason_zh: format!(
                    "代理服务器配置未通过本地安全策略校验（host={} reason={}），请检查代理设置后重试。",
                    host,
                    kind.as_str()
                ),
                retryable: false,
            },
            false,
            PartAction::Keep,
        )
    }

    fn redirect_rejected(
        initial: &Url,
        candidate: Option<&Url>,
        reason: RedirectRejectionReason,
    ) -> Self {
        let target = candidate
            .and_then(Url::host_str)
            .filter(|host| !host.is_empty() && host.len() <= 253)
            .unwrap_or("unavailable");
        let scheme = candidate.map(Url::scheme).unwrap_or("unavailable");
        let port = match candidate.and_then(Url::port_or_known_default) {
            Some(443) => "default_https",
            Some(_) => "non_default",
            None => "unknown",
        };
        let userinfo =
            candidate.is_some_and(|url| !url.username().is_empty() || url.password().is_some());
        let same_url = candidate.is_some_and(|url| url == initial);
        let extractor_diagnostic = candidate
            .and_then(asf_extractor_signed_object_diagnostic)
            .map(|diagnostic| {
                let query_keys = if diagnostic.query_keys.is_empty() {
                    "none".to_owned()
                } else {
                    diagnostic.query_keys.join(",")
                };
                format!(
                    " ASF_EXTRACTOR_DIAGNOSTIC rejection={} path_segment_count={} path_terminal={} path_encoded={} path_trailing_slash={} query_keys={}",
                    diagnostic.rejection.as_str(),
                    diagnostic.path_segment_count.as_str(),
                    diagnostic.path_terminal.as_str(),
                    diagnostic.path_has_encoded_separator_or_dot,
                    diagnostic.path_trailing_slash,
                    query_keys
                )
            })
            .unwrap_or_default();
        Self::from_parts(
            DownloadFailure {
                code: "DL005".to_string(),
                reason_zh: format!(
                    "重定向目标主机 {} scheme={} port={} userinfo={} same_url={} reason={} 被冻结的远程主机策略拒绝。{}",
                    target, scheme, port, userinfo, same_url, reason.as_str(), extractor_diagnostic
                ),
                retryable: false,
            },
            false,
            PartAction::Keep,
        )
    }

    fn payload_too_large(actual_bytes: u64, max_bytes: u64) -> Self {
        Self::from_parts(
            DownloadFailure {
                code: "PAYLOAD_TOO_LARGE".to_string(),
                reason_zh: format!(
                    "远端响应大小 ({actual_bytes} bytes) 超过单文件上限 ({max_bytes} bytes)，已中止并清理临时文件。"
                ),
                retryable: false,
            },
            false,
            PartAction::Remove,
        )
    }

    fn http_status(status: StatusCode) -> Self {
        let code_u16 = status.as_u16();
        let canonical = status.canonical_reason().unwrap_or("unknown");
        let prefix_zh = match status {
            StatusCode::NOT_FOUND => {
                "远端文件不存在或下载地址已失效（HTTP 404 Not Found），请重新检索后重试。"
                    .to_owned()
            }
            StatusCode::GONE => {
                "远端下载链接已过期失效（HTTP 410 Gone），请重新检索后重试。".to_owned()
            }
            StatusCode::RANGE_NOT_SATISFIABLE => {
                "远端服务器拒绝当前断点范围（HTTP 416 Range Not Satisfiable），请重试。".to_owned()
            }
            _ => format!("远端服务器返回异常状态（HTTP {code_u16} {canonical}），请稍后重试。"),
        };
        Self::from_parts(
            DownloadFailure {
                code: "DL005".to_string(),
                reason_zh: format!(
                    "{prefix_zh} HTTP response status={code_u16} reason={canonical}"
                ),
                retryable: false,
            },
            false,
            PartAction::Keep,
        )
    }

    fn integrity_fatal(clear_part: bool, diagnostic: IntegrityDiagnostic) -> Self {
        let mut err = Self::integrity(clear_part, diagnostic);
        err.failure.retryable = false;
        err.retryable = false;
        err
    }

    fn integrity(clear_part: bool, diagnostic: IntegrityDiagnostic) -> Self {
        Self::from_parts(
            DownloadFailure {
                code: "DL002".to_string(),
                reason_zh: integrity_reason(
                    "下载文件不完整或服务器拒绝断点续传，将按规则重试。",
                    diagnostic,
                ),
                retryable: true,
            },
            true,
            if clear_part {
                PartAction::Remove
            } else {
                PartAction::Keep
            },
        )
    }

    fn resume_refused(diagnostic: IntegrityDiagnostic) -> Self {
        Self::from_parts(
            DownloadFailure {
                code: "DL002".to_string(),
                reason_zh: integrity_reason(
                    "服务器不再接受断点续传，未完成文件已改名另存，将从头重新下载。",
                    diagnostic,
                ),
                retryable: true,
            },
            true,
            PartAction::SetAside,
        )
    }

    fn fatal() -> Self {
        Self::from_parts(
            DownloadFailure {
                code: "DL005".to_string(),
                reason_zh: "下载请求被远端拒绝，请稍后重新检索或重试。".to_string(),
                retryable: false,
            },
            false,
            PartAction::Keep,
        )
    }

    fn bounded() -> Self {
        Self::from_parts(
            DownloadFailure {
                code: "DL005".to_string(),
                reason_zh: "远程服务等待或重定向次数超过安全上限，请稍后重试。".to_string(),
                retryable: false,
            },
            false,
            PartAction::Keep,
        )
    }

    fn artifact_validation(error: CompletedArtifactValidationError) -> Self {
        let part = if error.clears_part() {
            PartAction::Remove
        } else {
            PartAction::Keep
        };
        Self::from_parts(
            DownloadFailure {
                code: error.code().to_string(),
                reason_zh: error.reason_zh().to_string(),
                retryable: error.retryable(),
            },
            false,
            part,
        )
    }

    fn file(error: DownloadFileError) -> Self {
        if matches!(error, DownloadFileError::Cancelled) {
            return Self::cancelled();
        }
        Self::from_parts(
            DownloadFailure {
                code: error.code().to_string(),
                reason_zh: error.reason_zh().to_string(),
                retryable: false,
            },
            false,
            PartAction::Keep,
        )
    }

    fn file_io(error: std::io::Error) -> Self {
        Self::file(DownloadFileError::Filesystem(error))
    }
}

/// What a transport failure tells the task card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TransportFailureCause {
    /// The server certificate could not be verified (L5 recheck 2026-10-19).
    TlsCertificate,
    /// No usable response: a timeout, a connection or a body failure
    /// (downloader enhancement D1d).
    Network,
    Other,
}

/// The reason of a transport failure; a certificate verification failure
/// names its cause first (L5 recheck 2026-10-19) and a network failure
/// declares its cause in the tail (D1d). The `.part` file is kept either way.
#[cfg(test)]
fn transport_failure_reason(message: &str, redacted: bool, cause: TransportFailureCause) -> String {
    transport_failure_reason_detailed(message, redacted, cause, None)
}

fn sanitize_download_diagnostic_text(raw: &str) -> (String, bool) {
    let (sanitized, mut redacted) = sanitize_external_error_message(raw);
    let mut cleaned = Vec::new();
    for token in sanitized.split_whitespace() {
        let trimmed = token.trim_matches(|ch: char| {
            matches!(
                ch,
                '(' | ')' | '[' | ']' | '{' | '}' | '"' | '\'' | ',' | ';'
            )
        });
        let lower = trimmed.to_ascii_lowercase();
        let is_url = lower.starts_with("http://") || lower.starts_with("https://");
        let is_local_path = trimmed.starts_with("/Users/")
            || trimmed.starts_with("/home/")
            || trimmed.starts_with("/var/")
            || trimmed.starts_with("/tmp/")
            || trimmed.starts_with("/private/")
            || (trimmed.len() >= 3
                && trimmed.as_bytes()[0].is_ascii_alphabetic()
                && trimmed.as_bytes()[1] == b':'
                && (trimmed.as_bytes()[2] == b'\\' || trimmed.as_bytes()[2] == b'/'));
        if is_url {
            redacted = true;
            cleaned.push("<url>".to_owned());
        } else if is_local_path {
            redacted = true;
            cleaned.push("<path>".to_owned());
        } else {
            cleaned.push(token.to_owned());
        }
    }
    (cleaned.join(" "), redacted)
}

fn network_cause_summary_zh(network_cause: &str) -> Option<&'static str> {
    match network_cause {
        "timeout" => Some("连接或读取远端服务器超时，已保留断点，请检查网络或代理设置后重试。"),
        "dns" => {
            Some("域名解析失败（DNS 无法解析远端服务器地址），已保留断点，请检查网络或 DNS 设置。")
        }
        "proxy" => Some("代理服务器连接失败，已保留断点，请检查系统或应用代理设置。"),
        "tls" => {
            Some("安全连接（TLS 握手或证书校验）失败，已保留断点，请检查网络环境或代理证书设置。")
        }
        "stream_interrupted" => Some("下载数据流被远端重置或意外中断，已保留断点，请稍后重试。"),
        "connect" => {
            Some("无法建立到远端服务器的网络连接，已保留断点，请检查网络连通性或代理设置。")
        }
        _ => None,
    }
}

fn transport_failure_reason_detailed(
    message: &str,
    redacted: bool,
    cause: TransportFailureCause,
    network_cause: Option<&'static str>,
) -> String {
    let mut reason = if cause == TransportFailureCause::TlsCertificate {
        format!("{TLS_CERTIFICATE_FAILURE_ZH}，断点已保留。HTTP transport error: {message}")
    } else if let Some(prefix_zh) = network_cause.and_then(network_cause_summary_zh) {
        format!("{prefix_zh} HTTP transport error: {message}")
    } else {
        format!("HTTP transport error: {message}")
    };
    if redacted {
        reason.push_str(" secret_material_redacted=true");
    }
    if let Some(nc) = network_cause.filter(|c| *c != "unknown") {
        if cause == TransportFailureCause::Network {
            reason.push_str(&format!(" network_cause={nc}"));
        }
    }
    match cause {
        TransportFailureCause::TlsCertificate => {
            reason.push_str(" [transport_cause=tls_certificate source=tls_certificate]");
        }
        TransportFailureCause::Network => reason.push_str(" [source=network]"),
        TransportFailureCause::Other => {}
    }
    reason
}

fn success(outcome: DownloadOutcome, bytes: u64, attempts: u32) -> TransferResult {
    TransferResult {
        outcome,
        bytes_written: bytes,
        attempt_count: attempts,
        failure: None,
    }
}

fn artifact_validation_failure(
    bytes: u64,
    attempts: u32,
    error: &CompletedArtifactValidationError,
) -> TransferResult {
    TransferResult {
        outcome: DownloadOutcome::Failed,
        bytes_written: bytes,
        attempt_count: attempts,
        failure: Some(DownloadFailure {
            code: error.code().to_string(),
            reason_zh: error.reason_zh().to_string(),
            retryable: error.retryable(),
        }),
    }
}

fn interrupted(destination: &Path, attempts: u32) -> TransferResult {
    TransferResult {
        outcome: DownloadOutcome::Interrupted,
        bytes_written: part_size(destination),
        attempt_count: attempts,
        failure: Some(DownloadFailure {
            code: "DL001".to_string(),
            reason_zh: "下载已中断，已保留 .part 文件，可继续断点续传。".to_string(),
            retryable: true,
        }),
    }
}

fn file_failure(error: DownloadFileError, attempts: u32) -> TransferResult {
    TransferResult {
        outcome: DownloadOutcome::Failed,
        bytes_written: 0,
        attempt_count: attempts,
        failure: Some(DownloadFailure {
            code: error.code().to_string(),
            reason_zh: error.reason_zh().to_string(),
            retryable: false,
        }),
    }
}

fn inspect_resolved_for_session(
    session: &ResolvedTransferSession,
    destination: &Path,
    expected_size: Option<u64>,
    checksum: Option<&ExpectedChecksum>,
) -> Result<FilePreparation, DownloadFileError> {
    let preparation = if let Some(saved) = &session.recovered_checkpoint {
        // This selects the request offset only; no file is opened for writing
        // until the response has independently verified this saved prefix.
        FilePreparation::Resume {
            offset: saved.bytes,
        }
    } else if session.force_restart && !destination.is_file() {
        FilePreparation::Restart
    } else {
        inspect_resolved_destination(destination, expected_size, checksum, session.part_context())?
    };
    if let Some(required) = session.required_resume_offset {
        let actual = match preparation {
            FilePreparation::Resume { offset } => Some(offset),
            FilePreparation::FinalizePart { bytes } => Some(bytes),
            FilePreparation::SkipComplete { bytes } => Some(bytes),
            FilePreparation::Restart => None,
        };
        if actual != Some(required) {
            return Err(DownloadFileError::IntegrityMismatch);
        }
    }
    if resume_diagnostic_enabled() {
        // Fixed decision/reason codes and numeric offsets only; no file names.
        let decision = match &preparation {
            FilePreparation::SkipComplete { .. } => "skip_complete",
            FilePreparation::FinalizePart { .. } => "finalize_part",
            FilePreparation::Resume { .. } => {
                if session.recovered_checkpoint.is_some() {
                    "resume_checkpoint"
                } else {
                    "resume_prefix"
                }
            }
            FilePreparation::Restart => "restart",
        };
        let reason = if session.recovered_checkpoint.is_some() {
            "checkpoint"
        } else if session.force_restart {
            "force_restart"
        } else {
            match session.part_context() {
                crate::file_core::ResolvedPartContext::CurrentExecution => "current_execution",
                crate::file_core::ResolvedPartContext::RecoveredAfterRestart => {
                    "recovered_after_restart"
                }
            }
        };
        let offset = match &preparation {
            FilePreparation::Resume { offset } => Some(*offset),
            _ => None,
        };
        let offset_text = offset
            .map(|value| format!(",\"offset\":{value}"))
            .unwrap_or_default();
        eprintln!(
            "INSAR_USGS_M2M_RESUME_DIAGNOSTIC {{\"event\":\"inspect_destination\",\"decision\":\"{decision}\",\"reason\":\"{reason}\"{offset_text}}}"
        );
    }
    Ok(preparation)
}

fn resolved_failure(
    destination: &Path,
    attempts: u32,
    code: &str,
    reason_zh: &str,
    retryable: bool,
) -> TransferResult {
    TransferResult {
        outcome: DownloadOutcome::Failed,
        bytes_written: part_size(destination),
        attempt_count: attempts,
        failure: Some(DownloadFailure {
            code: code.to_string(),
            reason_zh: reason_zh.to_string(),
            retryable,
        }),
    }
}

fn earthdata_session_transport_failure_for_reqwest(error: &reqwest::Error) -> DownloadFailure {
    let net_cause = crate::transient_retry::classify_reqwest_network_cause(error);
    let prefix = if request_error_is_tls_certificate(error) {
        "Earthdata 会话认证 TLS 证书校验失败，请检查代理或系统证书设置。"
    } else {
        match net_cause {
            "timeout" => "Earthdata 会话认证请求超时，请检查网络或代理后重试。",
            "dns" => "Earthdata 认证服务域名解析失败（DNS 异常），请检查网络设置。",
            "proxy" => "通过代理连接 Earthdata 认证服务失败，请检查代理设置。",
            "tls" => "Earthdata 认证服务 TLS 握手失败，请检查网络环境或代理证书。",
            "stream_interrupted" => "Earthdata 会话认证响应流中断，请稍后重试。",
            "connect" => "无法连接到 Earthdata 认证服务，请检查网络连通性或代理设置。",
            _ => "Earthdata 会话请求未获得可用响应，请检查网络后重试。",
        }
    };
    let tail = if request_error_is_tls_certificate(error) {
        " [transport_cause=tls_certificate source=tls_certificate]"
    } else {
        " [source=network]"
    };
    DownloadFailure {
        code: "DL005".to_string(),
        reason_zh: format!("{prefix}{tail}"),
        retryable: true,
    }
}

fn earthdata_session_transport_failure_for_io(error: &std::io::Error) -> DownloadFailure {
    let kind_zh = match error.kind() {
        std::io::ErrorKind::TimedOut => "读取超时",
        std::io::ErrorKind::ConnectionReset => "连接被远端重置",
        std::io::ErrorKind::UnexpectedEof => "响应提前结束",
        std::io::ErrorKind::BrokenPipe => "连接通道断开",
        _ => "响应流中断",
    };
    DownloadFailure {
        code: "DL005".to_string(),
        reason_zh: format!(
            "读取 Earthdata 会话认证响应失败（{kind_zh}），请检查网络后重试。 [source=network]"
        ),
        retryable: true,
    }
}

fn earthdata_session_cancelled_failure() -> DownloadFailure {
    DownloadFailure {
        code: "DL001".to_string(),
        reason_zh: "Earthdata 会话建立在传输开始前被取消。".to_string(),
        retryable: true,
    }
}

fn earthdata_session_retired_failure() -> DownloadFailure {
    DownloadFailure {
        code: "DL005".to_string(),
        reason_zh: "Earthdata 登录信息已更换，会话需要重新建立。".to_string(),
        retryable: true,
    }
}

fn earthdata_session_credential_failure() -> DownloadFailure {
    DownloadFailure {
        code: "DL004".to_string(),
        reason_zh: "Earthdata 会话凭据被远程服务拒绝。".to_string(),
        retryable: false,
    }
}

fn earthdata_session_cookie_required_failure() -> DownloadFailure {
    DownloadFailure {
        code: BurstSessionError::CookieRequired.code().to_string(),
        reason_zh: BurstSessionError::CookieRequired.reason_zh().to_string(),
        retryable: false,
    }
}

fn earthdata_session_invalid_failure() -> DownloadFailure {
    DownloadFailure {
        code: "DL005".to_string(),
        reason_zh: "Earthdata 会话响应缺少安全的访问令牌。".to_string(),
        retryable: false,
    }
}

fn earthdata_session_http_failure(status: StatusCode) -> DownloadFailure {
    DownloadFailure {
        code: "DL005".to_string(),
        reason_zh: format!("Earthdata 会话 HTTP 状态码 {} 被拒绝。", status.as_u16()),
        retryable: false,
    }
}

fn earthdata_session_redirect_failure() -> DownloadFailure {
    DownloadFailure {
        code: "DL005".to_string(),
        reason_zh: "Earthdata 会话重定向未通过冻结的主机策略。".to_string(),
        retryable: false,
    }
}

fn transient_failure() -> DownloadFailure {
    DownloadFailure {
        code: "DL005".to_string(),
        reason_zh: "下载连接暂时失败，已按重试策略处理。".to_string(),
        retryable: true,
    }
}

fn prepare_response_file(
    resume_from: u64,
    overlap_bytes: u64,
    response: &Response,
) -> Result<(FilePreparation, Option<u64>), AttemptError> {
    let status = response.status();
    let preparation_error = || {
        // A remote response cannot authorize deletion of an existing prefix.
        AttemptError::integrity(
            false,
            IntegrityDiagnostic::for_response(
                IntegritySubtype::ResponsePreparation,
                status,
                resume_from,
                None,
                IntegritySizeRelation::Unknown,
            ),
        )
    };
    if resume_from > 0 {
        let expected_start = resume_from
            .checked_sub(overlap_bytes)
            .ok_or_else(preparation_error)?;
        if status == StatusCode::PARTIAL_CONTENT {
            let (_start, total) = content_range(response)
                .filter(|(start, _)| *start == expected_start)
                .ok_or_else(preparation_error)?;
            Ok((
                FilePreparation::Resume {
                    offset: resume_from,
                },
                total,
            ))
        } else {
            // Ignored Range / failed If-Range needs an explicit new transfer,
            // not truncation of the partial accepted by this execution.
            Err(preparation_error())
        }
    } else if status == StatusCode::OK {
        Ok((FilePreparation::Restart, response.content_length()))
    } else {
        Err(preparation_error())
    }
}

fn content_range(response: &Response) -> Option<(u64, Option<u64>)> {
    let value = response.headers().get(CONTENT_RANGE)?.to_str().ok()?;
    let range_and_total = value.strip_prefix("bytes ")?;
    let (range, total) = range_and_total.split_once('/')?;
    let (start, end) = range.split_once('-')?;
    let start: u64 = start.parse().ok()?;
    let end: u64 = end.parse().ok()?;
    let length = end.checked_sub(start)?.checked_add(1)?;
    if response
        .content_length()
        .is_some_and(|value| value != length)
    {
        return None;
    }
    let total = if total == "*" {
        None
    } else {
        Some(total.parse().ok()?)
    };
    if total.is_some_and(|total| end >= total) {
        return None;
    }
    Some((start, total))
}

fn response_validator(response: &Response, remote_total: Option<u64>) -> RemoteValidator {
    let etag = response
        .headers()
        .get(ETAG)
        .and_then(|value| value.to_str().ok())
        .and_then(strong_etag)
        .map(str::to_string);
    let last_modified = response
        .headers()
        .get(LAST_MODIFIED)
        .and_then(|value| value.to_str().ok())
        .and_then(parse_canonical_http_date);
    RemoteValidator {
        etag,
        last_modified,
        content_length: remote_total.or_else(|| response.content_length()),
    }
}

fn if_range_value(validator: &RemoteValidator) -> Option<&str> {
    validator.etag.as_deref().and_then(strong_etag).or_else(|| {
        validator
            .content_length
            .and(validator.last_modified.as_deref())
    })
}

/// Opt-in resume diagnosis under the shared `INSAR_DIAGNOSTIC_USGS_M2M` gate
/// (same values as the resolve diagnostic). Emits only decisions, offsets and
/// validator kinds — never a URL, path, token or credential.
fn resume_diagnostic_enabled() -> bool {
    std::env::var("INSAR_DIAGNOSTIC_USGS_M2M")
        .ok()
        .is_some_and(|value| {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes"
            )
        })
}

/// Quarantine an unprovable checkpoint's evidence and restart from zero.
///
/// The `.part` file and the `<name>.part.resume.json` record are renamed
/// under conflict names (never deleted or truncated, downloader D3 owner
/// rule 2026-10-18), so a task whose saved prefix cannot be proven safe
/// restarts cleanly instead of failing, and no surviving recovery artifact
/// is destroyed. The record is quarantined as well because it can no longer
/// be paired with its prefix; both stay inspectable under their stamped
/// names. Returns false only when the `.part` could not be quarantined: the
/// caller then fails closed, because a fresh start would truncate the
/// surviving unproven prefix.
fn checkpoint_quarantine_unprovable(destination: &Path) -> bool {
    let stamp = crate::local_reuse::conflict_stamp(&crate::scheduler::timestamp_now());
    if resume_diagnostic_enabled() {
        eprintln!("INSAR_USGS_M2M_RESUME_DIAGNOSTIC {{\"event\":\"checkpoint_quarantined\"}}");
    }
    let quarantined = crate::local_reuse::quarantine_conflict(&part_path(destination), &stamp)
        .map(|_| true)
        .unwrap_or_else(|error| {
            if resume_diagnostic_enabled() {
                eprintln!(
                    "INSAR_USGS_M2M_RESUME_DIAGNOSTIC {{\"event\":\"checkpoint_quarantine_failed\"}}"
                );
            }
            let _ = error;
            false
        });
    if !quarantined {
        return false;
    }
    let parent = destination.parent().unwrap_or_else(|| Path::new("."));
    if let Some(name) = destination.file_name().and_then(|n| n.to_str()) {
        let record = parent.join(format!("{name}.part.resume.json"));
        let _ = crate::local_reuse::quarantine_conflict(&record, &stamp);
    }
    true
}

fn ensure_response_validator_compatible(
    previous: &RemoteValidator,
    current: &RemoteValidator,
    diagnostic: IntegrityDiagnostic,
) -> Result<(), AttemptError> {
    ensure_response_value_compatible(
        previous.etag.as_deref().and_then(strong_etag),
        current.etag.as_deref().and_then(strong_etag),
        diagnostic,
    )?;
    ensure_response_value_compatible(
        previous.last_modified.as_deref(),
        current.last_modified.as_deref(),
        diagnostic,
    )?;
    ensure_response_value_compatible(previous.content_length, current.content_length, diagnostic)
}

fn part_url_identity_digest(url: &Url, session: Option<&ResolvedTransferSession>) -> String {
    if let Some(binding) = session.and_then(ResolvedTransferSession::recovery_identity) {
        return part_url_sha256(&format!("resolved-binding:{binding}"));
    }
    canonical_part_url_sha256(url.as_str())
}

fn part_meta_matches_url_digest(
    meta: &PartMetaCheckpoint,
    part_identity_digest: &str,
    url: &Url,
) -> bool {
    meta.url_sha256 == part_identity_digest
        || meta.url_sha256 == canonical_part_url_sha256(url.as_str())
        || meta.url_sha256 == part_url_sha256(url.as_str())
}

fn strong_etag(value: &str) -> Option<&str> {
    let value = value.trim();
    if value.len() <= 2
        || value.len() > 1024
        || value
            .get(..2)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("w/"))
        || !value.starts_with('"')
        || !value.ends_with('"')
        || value[1..value.len() - 1].contains('"')
        || value.chars().any(char::is_control)
    {
        None
    } else {
        Some(value)
    }
}

fn ensure_response_value_compatible<T: PartialEq>(
    previous: Option<T>,
    current: Option<T>,
    diagnostic: IntegrityDiagnostic,
) -> Result<(), AttemptError> {
    if matches!((previous, current), (Some(left), Some(right)) if left != right) {
        Err(AttemptError::integrity(false, diagnostic))
    } else {
        Ok(())
    }
}

fn remove_part(destination: &Path) {
    let _ = fs::remove_file(part_path(destination));
    cleanup_segment_temp_files(destination);
    PartMetaCheckpoint::clear(destination);
}

/// Returns false only when a part that must be set aside could not be renamed.
fn apply_part_action(destination: &Path, action: PartAction) -> bool {
    match action {
        PartAction::Keep => true,
        PartAction::Remove => {
            remove_part(destination);
            true
        }
        PartAction::SetAside => {
            let ok = crate::local_reuse::quarantine_conflict(
                &part_path(destination),
                &crate::local_reuse::conflict_stamp(&crate::scheduler::timestamp_now()),
            )
            .is_ok();
            if ok {
                cleanup_segment_temp_files(destination);
                PartMetaCheckpoint::clear(destination);
            }
            ok
        }
    }
}

fn part_set_aside_failure(destination: &Path, attempts: u32) -> TransferResult {
    resolved_failure(
        destination,
        attempts,
        "DL002",
        "服务器不再接受断点续传，且未完成文件无法改名另存（可能被占用或无权限），未改动。",
        true,
    )
}

fn part_allocated_size(destination: &Path) -> u64 {
    fs::metadata(part_path(destination))
        .map(|metadata| metadata.len())
        .unwrap_or(0)
}

fn part_size(destination: &Path) -> u64 {
    part_completed_bytes(destination)
}

fn wait_backoff_pausable(
    duration: Duration,
    cancelled: &(dyn Fn() -> bool + Sync),
    paused: &(dyn Fn() -> bool + Sync),
) -> CooldownWaitOutcome {
    let mut remaining = duration;
    while !remaining.is_zero() {
        if cancelled() {
            return CooldownWaitOutcome::Cancelled;
        }
        if paused() {
            return CooldownWaitOutcome::Paused;
        }
        let interval = remaining.min(Duration::from_millis(50));
        thread::sleep(interval);
        remaining = remaining.saturating_sub(interval);
    }
    if cancelled() {
        CooldownWaitOutcome::Cancelled
    } else if paused() {
        CooldownWaitOutcome::Paused
    } else {
        CooldownWaitOutcome::Completed
    }
}

fn wait_backoff(duration: Duration, cancelled: &(dyn Fn() -> bool + Sync)) -> bool {
    wait_backoff_pausable(duration, cancelled, &|| false) != CooldownWaitOutcome::Completed
}

fn same_origin(left: &Url, right: &Url) -> bool {
    left.scheme() == right.scheme()
        && left.host_str() == right.host_str()
        && left.port_or_known_default() == right.port_or_known_default()
}

fn loopback_url(value: &Url) -> bool {
    matches!(value.scheme(), "http" | "https")
        && value.username().is_empty()
        && value.password().is_none()
        && value.query().is_none()
        && value.fragment().is_none()
        && value
            .host_str()
            .and_then(|host| host.parse::<std::net::IpAddr>().ok())
            .is_some_and(|ip| ip.is_loopback())
}

fn range_url_allowed(asset: &ResolvedAsset, value: &Url) -> bool {
    #[cfg(any(test, feature = "offline-nisar-subset-test-support"))]
    if loopback_url(value) {
        return true;
    }
    #[cfg(feature = "nisar-subset-production")]
    {
        asset
            .host_policy()
            .is_some_and(|policy| policy.allows_response_url(value))
    }
    #[cfg(not(feature = "nisar-subset-production"))]
    {
        let _ = asset;
        false
    }
}

fn redirect_host_class(value: &Url) -> &'static str {
    let Some(host) = value.host_str() else {
        return "missing";
    };
    if host.parse::<std::net::IpAddr>().is_ok() {
        if loopback_url(value) {
            return "loopback";
        }
        return "ip-literal";
    }
    let host = host.to_ascii_lowercase();
    if host == "urs.earthdata.nasa.gov"
        || host.ends_with(".earthdata.nasa.gov")
        || host == "earthdatacloud.nasa.gov"
        || host.ends_with(".earthdatacloud.nasa.gov")
    {
        "earthdata"
    } else if host == "asf.alaska.edu" || host.ends_with(".asf.alaska.edu") {
        "asf"
    } else if host.contains("cloudfront.net") {
        "cloudfront"
    } else {
        "other"
    }
}

fn redirect_path_class(value: &Url) -> &'static str {
    let path = value.path();
    if path.is_empty() || path == "/" {
        "root"
    } else if path.contains("oauth") || path.contains("authorize") || path.contains("login") {
        "auth"
    } else if path.ends_with(".tif") || path.ends_with(".tiff") {
        "signed-raster"
    } else {
        "resource"
    }
}

fn scheme_transition(source: &Url, destination: &Url) -> String {
    format!("{}-to-{}", source.scheme(), destination.scheme())
}

fn trusted_redirect_evidence(
    source: &Url,
    destination: Option<&Url>,
    response_status: Option<StatusCode>,
    redirect_hop_index: Option<u8>,
    policy_result: &str,
    rejection_reason: &str,
) -> ExactRangeRedirectEvidence {
    let destination = destination.unwrap_or(source);
    ExactRangeRedirectEvidence {
        response_status: response_status.map(|status| status.as_u16()),
        redirect_occurred: true,
        redirect_hop_index,
        source_host_class: redirect_host_class(source).to_owned(),
        destination_host_class: redirect_host_class(destination).to_owned(),
        source_path_class: redirect_path_class(source).to_owned(),
        destination_path_class: redirect_path_class(destination).to_owned(),
        same_origin: same_origin(source, destination),
        scheme_transition: scheme_transition(source, destination),
        policy_result: policy_result.to_owned(),
        rejection_reason: rejection_reason.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn download_and_download_resolved_preserve_collapse_cooldown_across_reconnects() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        fn fixture() -> (String, Vec<u8>, Arc<AtomicUsize>, thread::JoinHandle<()>) {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let url = format!("http://{}/collapse.bin", listener.local_addr().unwrap());
            let payload = (0..4 * 1024 * 1024)
                .map(|index| (index % 251) as u8)
                .collect::<Vec<_>>();
            let expected = payload.clone();
            let connections = Arc::new(AtomicUsize::new(0));
            let server_connections = Arc::clone(&connections);
            let server = thread::spawn(move || {
                for _ in 0..3 {
                    let deadline = Instant::now() + Duration::from_secs(5);
                    let mut stream = loop {
                        match listener.accept() {
                            Ok((stream, _)) => break stream,
                            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                                if Instant::now() >= deadline {
                                    return;
                                }
                                thread::sleep(Duration::from_millis(5));
                            }
                            Err(_) => return,
                        }
                    };
                    stream.set_nonblocking(false).unwrap();
                    server_connections.fetch_add(1, Ordering::SeqCst);
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut request_line = String::new();
                    reader.read_line(&mut request_line).unwrap();
                    let mut range_start = 0_usize;
                    loop {
                        let mut line = String::new();
                        reader.read_line(&mut line).unwrap();
                        if line == "\r\n" || line.is_empty() {
                            break;
                        }
                        if line.to_ascii_lowercase().starts_with("range: bytes=") {
                            range_start = line
                                .split('=')
                                .nth(1)
                                .unwrap_or("0")
                                .split('-')
                                .next()
                                .unwrap_or("0")
                                .parse()
                                .unwrap();
                        }
                    }
                    let status = if range_start == 0 {
                        "200 OK"
                    } else {
                        "206 Partial Content"
                    };
                    let content_range = if range_start == 0 {
                        String::new()
                    } else {
                        format!(
                            "Content-Range: bytes {}-{}/{}\r\n",
                            range_start,
                            expected.len() - 1,
                            expected.len()
                        )
                    };
                    write!(stream, "HTTP/1.1 {status}\r\nConnection: close\r\nETag: \"cooldown\"\r\n{content_range}Content-Length: {}\r\n\r\n", expected.len() - range_start).unwrap();
                    let mut position = range_start;
                    let fast_end = (position + 512 * 1024).min(expected.len());
                    if stream.write_all(&expected[position..fast_end]).is_err() {
                        continue;
                    }
                    position = fast_end;
                    for _ in 0..40 {
                        thread::sleep(Duration::from_millis(50));
                        if stream.write_all(&expected[position..position + 1]).is_err() {
                            break;
                        }
                        position += 1;
                    }
                    if position < expected.len() {
                        let _ = stream.write_all(&expected[position..]);
                    }
                    let _ = stream.flush();
                    if server_connections.load(Ordering::SeqCst) >= 2 {
                        thread::sleep(Duration::from_millis(100));
                    }
                }
            });
            (url, payload, connections, server)
        }

        let config = crate::stream_health::SpeedCollapseConfig {
            minimum_baseline_bps: 1024,
            collapse_ratio: 0.2,
            sustained_window: Duration::from_millis(200),
            cooldown: Duration::from_secs(60),
            max_reconnects: 2,
            minimum_remaining_bytes: 1024,
            rate_window: Duration::from_millis(100),
        };
        for resolved in [false, true] {
            let (url, payload, connections, server) = fixture();
            let directory = std::env::temp_dir().join(format!(
                "collapse-cooldown-{}-{resolved}",
                std::process::id()
            ));
            std::fs::create_dir_all(&directory).unwrap();
            let destination = directory.join("result.bin");
            let transfer = HttpTransfer::new_with_proxy_policy(
                TransferOptions {
                    max_attempts: 1,
                    backoff: Duration::ZERO,
                    timeout: Duration::from_secs(3),
                    chunk_size: 4096,
                    ..TransferOptions::default()
                },
                insar_core::ProxyPolicy::Direct,
            )
            .unwrap()
            .with_per_file_segments(1)
            .with_speed_collapse_config_for_test(config);
            let request = TransferRequest::new(
                "task",
                "item",
                &url,
                destination.clone(),
                Some(payload.len() as u64),
            )
            .unwrap();
            if resolved {
                let asset = ResolvedAsset::new(&url, ResolvedMethod::Get)
                    .unwrap()
                    .with_expected_size(Some(payload.len() as u64))
                    .with_host_policy(ResolvedHostPolicy::LoopbackFixture);
                let mut session = transfer.resolved_session();
                let result = transfer.download_resolved(
                    &request,
                    &asset,
                    AuthRefreshPolicyId::PublicAnonymousHttpsV1,
                    &mut session,
                    &|| false,
                    &|| false,
                    &mut |_| {},
                );
                assert!(
                    matches!(result, ResolvedTransferResult::Finished(ref result) if result.outcome == DownloadOutcome::Completed),
                    "{result:?}"
                );
            } else {
                let result = transfer.download(&request, &|| false, &|| false, &mut |_| {});
                assert_eq!(
                    result.outcome,
                    DownloadOutcome::Completed,
                    "{:?}",
                    result.failure
                );
            }
            server.join().unwrap();
            assert_eq!(
                connections.load(Ordering::SeqCst),
                2,
                "cooldown must prevent a second reconnect"
            );
            assert_eq!(std::fs::read(destination).unwrap(), payload);
            let _ = std::fs::remove_dir_all(directory);
        }
    }

    #[test]
    fn resolved_session_preserves_speed_collapse_cooldown_across_reconnects() {
        use super::ResolvedTransferSession;
        use std::time::Duration;
        let mut session = ResolvedTransferSession::new(3).unwrap();
        assert!(!session.speed_collapse.observe(
            512 * 1024,
            Duration::from_secs(2),
            4096,
            Duration::ZERO,
        ));
        for second in 2..=13 {
            let triggered = session.speed_collapse.observe(
                1,
                Duration::from_secs(1),
                4096,
                Duration::from_secs(second),
            );
            if triggered {
                assert_eq!(second, 13);
            }
        }
        // A replacement stream uses the same session clock and cannot bypass
        // the 60-second cooldown.
        assert!(!session.speed_collapse.observe(
            512 * 1024,
            Duration::from_secs(2),
            4096,
            Duration::from_secs(15),
        ));
        for second in 16..=25 {
            assert!(!session.speed_collapse.observe(
                1,
                Duration::from_secs(1),
                4096,
                Duration::from_secs(second),
            ));
        }
    }

    #[test]
    fn effective_proxy_change_rebuilds_client_and_routes_through_new_proxy() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        fn proxy(status: &'static str) -> (std::net::SocketAddr, thread::JoinHandle<String>) {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            let handle = thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = [0_u8; 2048];
                let count = stream.read(&mut request).unwrap();
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                )
                .unwrap();
                String::from_utf8_lossy(&request[..count]).into_owned()
            });
            (address, handle)
        }

        let (first_address, first_seen) = proxy("502 Bad Gateway");
        let (second_address, second_seen) = proxy("503 Service Unavailable");
        let first = insar_core::ProxyPolicy::Manual(
            insar_core::ManualProxy::new("127.0.0.1", first_address.port()).unwrap(),
        );
        let second = insar_core::ProxyPolicy::Manual(
            insar_core::ManualProxy::new("127.0.0.1", second_address.port()).unwrap(),
        );
        let fingerprint = insar_provider::network_proxy::ProxyFingerprint::for_policy(first);
        assert_ne!(
            fingerprint,
            insar_provider::network_proxy::ProxyFingerprint::for_policy(second)
        );
        let transfer = HttpTransfer::new_with_proxy_policy(
            TransferOptions {
                timeout: Duration::from_secs(2),
                ..TransferOptions::default()
            },
            first,
        )
        .unwrap();
        assert_eq!(
            transfer
                .active_streaming_client()
                .get("http://127.0.0.1:9/proxy-probe")
                .send()
                .unwrap()
                .status(),
            502
        );
        assert!(first_seen
            .join()
            .unwrap()
            .starts_with("GET http://127.0.0.1:9/proxy-probe HTTP/1.1"));
        assert!(!transfer.set_proxy_policy(first));
        assert!(transfer.set_proxy_policy(second));
        assert_eq!(
            transfer
                .active_streaming_client()
                .get("http://127.0.0.1:9/proxy-probe")
                .send()
                .unwrap()
                .status(),
            503
        );
        assert!(second_seen
            .join()
            .unwrap()
            .starts_with("GET http://127.0.0.1:9/proxy-probe HTTP/1.1"));
    }

    use std::fs;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    };
    use std::thread;
    use std::time::Instant;

    use super::{
        apply_resolved_asset_access, auth_allowed_redirect, classify_auth_rejection,
        direct_archive, redirect_scheme_allowed, resolved_redirect_allowed, same_origin,
        strong_etag, trusted_earthdata_host, BurstAuthEndpoints, Duration, ExactRangeSendOutcome,
        ExactRangeTransportCause, HttpTransfer, ResolvedEarthdataSessionEndpoints,
        ResolvedTransferResult, ResponseHostClass, TransferOptions, TransferRequest, Url,
    };
    use crate::{
        asset_resolver::{ResolvedAuthKind, ResolvedHostPolicy},
        part_path, AdmittedTransferBackend, AuthRefreshPolicyId, CredentialMaterial, ResolvedAsset,
        ResolvedMethod, TransferAdmissionController, TransferBackend,
    };
    use insar_core::{AssetRole, DownloadOutcome};
    use reqwest::{
        cookie::CookieStore,
        header::{AUTHORIZATION, COOKIE},
    };

    #[test]
    fn official_earthdata_sessions_use_the_current_asf_auth_callback_and_cookie_scope() {
        let expected_callback = "https://auth.asf.alaska.edu/login";
        let expected_cookie_scope = "https://auth.asf.alaska.edu/";
        let burst = BurstAuthEndpoints::official();
        let resolved = ResolvedEarthdataSessionEndpoints::official();

        for (authorize_url, cookie_scope_url) in [
            (&burst.authorize_url, &burst.cookie_scope_url),
            (&resolved.authorize_url, &resolved.cookie_scope_url),
        ] {
            assert_eq!(
                authorize_url
                    .query_pairs()
                    .find_map(|(key, value)| (key == "redirect_uri").then(|| value.into_owned()))
                    .as_deref(),
                Some(expected_callback)
            );
            assert_eq!(cookie_scope_url.as_str(), expected_cookie_scope);
            assert_ne!(cookie_scope_url.host_str(), Some("cumulus.asf.alaska.edu"));
        }
        let callback = Url::parse(expected_callback).unwrap();
        assert!(trusted_earthdata_host("auth.asf.alaska.edu"));
        assert!(auth_allowed_redirect(&burst.authorize_url, &callback));
        assert!(auth_allowed_redirect(&resolved.authorize_url, &callback));
    }

    #[test]
    fn extractor_signed_object_second_request_has_no_authorization_or_cookie() {
        let source = Url::parse("https://sentinel1-burst.asf.alaska.edu/0.tiff").unwrap();
        let signed_object = Url::parse("https://extractor-main-extractorstagingbucket-efrxkhdd3zlp.s3.amazonaws.com/S1_301495_IW3_20141003T054235_VV_D5C8-BURST/0.tiff?X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Credential=ASIAFIXTURE%2F20260826%2Fus-west-2%2Fs3%2Faws4_request&X-Amz-Date=20260826T120000Z&X-Amz-Expires=3600&X-Amz-SignedHeaders=host&X-Amz-Security-Token=FIXTURE&X-Amz-Signature=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef").unwrap();
        let mut asset = ResolvedAsset::new(source.as_str(), ResolvedMethod::Get)
            .unwrap()
            .with_host_policy(ResolvedHostPolicy::EarthdataAsfV1);
        CredentialMaterial::basic("fixture-user", "fixture-password")
            .unwrap()
            .apply_to(&mut asset)
            .unwrap();
        let transfer = HttpTransfer::new(TransferOptions::default()).unwrap();
        transfer
            .cookie_jar
            .add_cookie_str("asf-urs=fixture", &source);
        assert!(transfer.cookie_jar.cookies(&source).is_some());
        assert!(transfer.cookie_jar.cookies(&signed_object).is_none());

        let initial = apply_resolved_asset_access(
            &asset,
            &source,
            &source,
            None,
            transfer.active_streaming_client().get(source.clone()),
            transfer
                .uncredentialed_client()
                .ok()
                .expect("uncredentialed client"),
        )
        .build()
        .unwrap();
        assert!(initial.headers().contains_key(AUTHORIZATION));
        let redirected = apply_resolved_asset_access(
            &asset,
            &source,
            &signed_object,
            None,
            transfer
                .active_streaming_client()
                .get(signed_object.clone()),
            transfer
                .uncredentialed_client()
                .ok()
                .expect("uncredentialed client"),
        )
        .build()
        .unwrap();
        assert!(!redirected.headers().contains_key(AUTHORIZATION));
        assert!(!redirected.headers().contains_key(COOKIE));
    }

    #[test]
    fn extractor_redirect_rejection_projects_only_fixed_safe_diagnostics() {
        let source = Url::parse("https://sentinel1-burst.asf.alaska.edu/0.tiff").unwrap();
        let rejected = Url::parse("https://extractor-main-extractorstagingbucket-efrxkhdd3zlp.s3.amazonaws.com/S1_SECRET_NATIVE_ID/0.tiff?X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Credential=ASIASECRET%2F20260826%2Fus-west-2%2Fs3%2Faws4_request&X-Amz-Date=20260826T120000Z&X-Amz-Expires=3600&X-Amz-SignedHeaders=host&X-Amz-Security-Token=SECRET_TOKEN&X-Amz-Signature=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef&x-id=GetObject").unwrap();

        let failure = super::AttemptError::redirect_rejected(
            &source,
            Some(&rejected),
            super::RedirectRejectionReason::PolicyRejected,
        )
        .failure;

        assert!(failure
            .reason_zh
            .contains("userinfo=false same_url=false reason=policy_rejected"));
        assert!(failure
            .reason_zh
            .contains("ASF_EXTRACTOR_DIAGNOSTIC rejection=query_keys"));
        assert!(failure
            .reason_zh
            .contains("path_segment_count=2 path_terminal=exact_0_tiff"));
        assert!(failure
            .reason_zh
            .contains("path_encoded=false path_trailing_slash=false"));
        assert!(failure.reason_zh.contains(
            "query_keys=X-Amz-Algorithm,X-Amz-Credential,X-Amz-Date,X-Amz-Expires,X-Amz-Security-Token,X-Amz-Signature,X-Amz-SignedHeaders,x-id"
        ));
        for forbidden in [
            "S1_SECRET_NATIVE_ID",
            "ASIASECRET",
            "SECRET_TOKEN",
            "GetObject",
            "0123456789abcdef",
        ] {
            assert!(!failure.reason_zh.contains(forbidden));
        }
    }

    #[test]
    fn a_partial_that_cannot_be_set_aside_stops_the_transfer_as_retryable() {
        let destination = std::env::temp_dir()
            .join("sceneport-missing-folder-for-set-aside")
            .join("absent.SAFE.zip");
        assert!(!super::apply_part_action(
            &destination,
            super::PartAction::SetAside
        ));
        assert!(super::apply_part_action(
            &destination,
            super::PartAction::Keep
        ));
        let result = super::part_set_aside_failure(&destination, 2);
        assert_eq!(result.outcome, DownloadOutcome::Failed);
        assert_eq!(result.attempt_count, 2);
        let failure = result.failure.expect("failure");
        assert_eq!(failure.code, "DL002");
        assert!(failure.retryable);
    }

    #[test]
    fn integrity_rejections_project_only_fixed_safe_diagnostics() {
        let cases = [
            (
                super::IntegritySubtype::RangeNotSatisfiable,
                super::IntegrityResponseStatusClass::Range416,
                super::IntegrityResumeState::Resume,
                super::IntegrityRemoteTotalPresence::Unknown,
                super::IntegritySizeRelation::Unknown,
                "range_not_satisfiable",
            ),
            (
                super::IntegritySubtype::ResponsePreparation,
                super::IntegrityResponseStatusClass::Other,
                super::IntegrityResumeState::Fresh,
                super::IntegrityRemoteTotalPresence::Unknown,
                super::IntegritySizeRelation::Unknown,
                "response_preparation",
            ),
            (
                super::IntegritySubtype::ExpectedRemoteTotalMismatch,
                super::IntegrityResponseStatusClass::Partial206,
                super::IntegrityResumeState::Resume,
                super::IntegrityRemoteTotalPresence::Present,
                super::IntegritySizeRelation::Mismatch,
                "expected_remote_total_mismatch",
            ),
            (
                super::IntegritySubtype::ValidatorMismatch,
                super::IntegrityResponseStatusClass::Success2xx,
                super::IntegrityResumeState::Fresh,
                super::IntegrityRemoteTotalPresence::Present,
                super::IntegritySizeRelation::Equal,
                "validator_mismatch",
            ),
            (
                super::IntegritySubtype::BodyFinalSizeMismatch,
                super::IntegrityResponseStatusClass::Success2xx,
                super::IntegrityResumeState::Fresh,
                super::IntegrityRemoteTotalPresence::Absent,
                super::IntegritySizeRelation::Mismatch,
                "body_final_size_mismatch",
            ),
            (
                super::IntegritySubtype::ChecksumMismatch,
                super::IntegrityResponseStatusClass::Success2xx,
                super::IntegrityResumeState::Fresh,
                super::IntegrityRemoteTotalPresence::Absent,
                super::IntegritySizeRelation::Unknown,
                "checksum_mismatch",
            ),
            (
                super::IntegritySubtype::ResolvedIdentityMismatch,
                super::IntegrityResponseStatusClass::Other,
                super::IntegrityResumeState::Fresh,
                super::IntegrityRemoteTotalPresence::Unknown,
                super::IntegritySizeRelation::Unknown,
                "resolved_identity_mismatch",
            ),
            (
                super::IntegritySubtype::ResolvedChecksumInvalid,
                super::IntegrityResponseStatusClass::Other,
                super::IntegrityResumeState::Fresh,
                super::IntegrityRemoteTotalPresence::Unknown,
                super::IntegritySizeRelation::Unknown,
                "resolved_checksum_invalid",
            ),
        ];
        for (subtype, response_status, resume, remote_total, size_relation, label) in cases {
            let failure = super::AttemptError::integrity(
                false,
                super::IntegrityDiagnostic {
                    subtype,
                    response_status,
                    resume,
                    remote_total,
                    size_relation,
                },
            )
            .failure;
            assert_eq!(failure.code, "DL002");
            assert!(failure.retryable);
            assert!(failure.reason_zh.contains(&format!(
                "INTEGRITY_DIAGNOSTIC subtype={label} response_status={} resume={} remote_total={} size_relation={}",
                response_status.as_str(),
                resume.as_str(),
                remote_total.as_str(),
                size_relation.as_str(),
            )));
            for forbidden in [
                "Content-Range",
                "ETag",
                "https://",
                "171218848",
                "fixture-secret",
            ] {
                assert!(!failure.reason_zh.contains(forbidden));
            }
        }
    }

    struct BurstFixtureEvidence {
        result: super::TransferResult,
        promoted: bool,
        part_exists: bool,
    }

    fn run_burst_content_fixture(
        label: &str,
        role: AssetRole,
        body: &'static [u8],
        expected_size: u64,
        auth_refresh_policy: AuthRefreshPolicyId,
    ) -> BurstFixtureEvidence {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            for index in 0..3 {
                let (stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream);
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                }
                let mut stream = reader.into_inner();
                match index {
                    0 => {
                        let token = br#"{"access_token":"fixture-token"}"#;
                        write!(
                            stream,
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            token.len()
                        )
                        .unwrap();
                        stream.write_all(token).unwrap();
                    }
                    1 => write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nSet-Cookie: asf-urs=fixture-session; Path=/; HttpOnly\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                    .unwrap(),
                    _ => {
                        write!(
                            stream,
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        )
                        .unwrap();
                        stream.write_all(body).unwrap();
                    }
                }
                stream.flush().unwrap();
            }
        });

        let destination = std::env::temp_dir().join(format!(
            "insar-burst-validation-{label}-{}.artifact",
            std::process::id()
        ));
        let _ = fs::remove_file(&destination);
        let _ = fs::remove_file(part_path(&destination));
        let burst_url = format!("{base}/burst");
        let mut asset = ResolvedAsset::new(&burst_url, ResolvedMethod::Get)
            .unwrap()
            .with_expected_size(Some(expected_size))
            .with_asset_role(role)
            .with_host_policy(ResolvedHostPolicy::EarthdataBurstLoopbackFixture);
        CredentialMaterial::basic("fixture-user", "fixture-password")
            .unwrap()
            .apply_to(&mut asset)
            .unwrap();
        let request = TransferRequest::new(
            "burst-validation-task",
            format!("burst-validation-{label}"),
            &burst_url,
            destination.clone(),
            Some(expected_size),
        )
        .unwrap();
        let mut transfer = HttpTransfer::new_without_system_proxy(TransferOptions {
            max_attempts: 1,
            backoff: Duration::ZERO,
            timeout: Duration::from_secs(2),
            ..TransferOptions::default()
        })
        .unwrap();
        transfer.resolved_earthdata_session_endpoints = ResolvedEarthdataSessionEndpoints::new(
            &format!("{base}/token"),
            &format!("{base}/authorize"),
            &format!("{base}/"),
        )
        .unwrap();
        let mut session = transfer.resolved_session();
        let result = transfer.download_resolved(
            &request,
            &asset,
            auth_refresh_policy,
            &mut session,
            &|| false,
            &|| false,
            &mut |_| {},
        );
        server.join().unwrap();
        let ResolvedTransferResult::Finished(result) = result else {
            panic!("Burst fixture unexpectedly requested an auth refresh")
        };
        let evidence = BurstFixtureEvidence {
            result,
            promoted: destination.exists(),
            part_exists: part_path(&destination).exists(),
        };
        let _ = fs::remove_file(&destination);
        let _ = fs::remove_file(part_path(&destination));
        evidence
    }

    #[test]
    fn authorization_cross_origin_allowlist_is_https_and_provider_bounded() {
        let asf = Url::parse("https://datapool.asf.alaska.edu/SLC/a.zip").unwrap();
        let urs = Url::parse("https://urs.earthdata.nasa.gov/oauth").unwrap();
        let s3 = Url::parse("https://example-bucket.s3.amazonaws.com/a.zip").unwrap();
        let insecure = Url::parse("http://urs.earthdata.nasa.gov/oauth").unwrap();
        assert!(auth_allowed_redirect(&asf, &urs));
        assert!(!same_origin(&asf, &urs));
        assert!(same_origin(
            &urs,
            &Url::parse("https://urs.earthdata.nasa.gov/another-step").unwrap()
        ));
        assert!(!auth_allowed_redirect(&asf, &s3));
        assert!(!auth_allowed_redirect(&asf, &insecure));
    }

    #[test]
    fn redirect_scheme_never_downgrades_an_https_download() {
        let secure = Url::parse("https://sentinel1-burst.asf.alaska.edu/a.tiff").unwrap();
        let secure_target = Url::parse("https://cumulus.asf.alaska.edu/a.tiff").unwrap();
        let insecure_target = Url::parse("http://sentinel1-burst.asf.alaska.edu/a.tiff").unwrap();
        let local = Url::parse("http://127.0.0.1/source").unwrap();
        let local_target = Url::parse("http://127.0.0.1/target").unwrap();
        assert!(redirect_scheme_allowed(&secure, &secure_target));
        assert!(!redirect_scheme_allowed(&secure, &insecure_target));
        assert!(redirect_scheme_allowed(&local, &local_target));
    }

    #[cfg(feature = "nisar-subset-production")]
    #[test]
    fn trusted_redirect_same_origin_preserves_exact_range_and_counts_hops() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            for index in 0..2 {
                let (stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream);
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                }
                let mut stream = reader.into_inner();
                if index == 0 {
                    write!(
                        stream,
                        "HTTP/1.1 302 Found\r\nLocation: /final\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                    .unwrap();
                } else {
                    let etag = r#""fixture""#;
                    write!(
                        stream,
                        "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-0/1\r\nETag: {etag}\r\nContent-Length: 1\r\nConnection: close\r\n\r\nx"
                    )
                    .unwrap();
                }
                stream.flush().unwrap();
            }
        });
        let mut asset = ResolvedAsset::new(&format!("{base}/start"), ResolvedMethod::Get)
            .unwrap()
            .with_expected_size(Some(1))
            .with_host_policy(ResolvedHostPolicy::LoopbackFixture);
        asset = asset.with_remote_validator(crate::asset_resolver::RemoteValidator {
            etag: Some(r#""fixture""#.to_owned()),
            last_modified: None,
            content_length: Some(1),
        });
        let transfer = HttpTransfer::new_without_system_proxy(TransferOptions {
            max_attempts: 1,
            backoff: Duration::ZERO,
            timeout: Duration::from_secs(2),
            ..TransferOptions::default()
        })
        .unwrap();
        let outcome =
            transfer.send_resolved_preflight_range_once_trusted_redirect(&asset, 0, 1, &|| false);
        let ExactRangeSendOutcome::Response {
            mut response,
            request_count,
        } = outcome
        else {
            panic!("trusted same-origin redirect did not return a response");
        };
        assert_eq!(request_count, 2);
        assert_eq!(response.status().as_u16(), 206);
        assert_eq!(
            response
                .headers()
                .get("content-range")
                .and_then(|value| value.to_str().ok()),
            Some("bytes 0-0/1")
        );
        assert_eq!(
            response
                .headers()
                .get("etag")
                .and_then(|value| value.to_str().ok()),
            Some(r#""fixture""#)
        );
        let mut body = Vec::new();
        response.read_to_end(&mut body).unwrap();
        assert_eq!(body, b"x");
        server.join().unwrap();
    }

    #[cfg(feature = "nisar-subset-production")]
    #[test]
    fn exact_range_retryable_exhaustion_retains_closed_cause_and_status() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let closed_address = listener.local_addr().unwrap();
        drop(listener);
        let closed_asset = ResolvedAsset::new(
            &format!("http://{closed_address}/closed"),
            ResolvedMethod::Get,
        )
        .unwrap()
        .with_expected_size(Some(1))
        .with_host_policy(ResolvedHostPolicy::LoopbackFixture);
        let transfer = HttpTransfer::new_without_system_proxy(TransferOptions {
            max_attempts: 1,
            backoff: Duration::ZERO,
            timeout: Duration::from_secs(2),
            ..TransferOptions::default()
        })
        .unwrap();
        match transfer.send_resolved_exact_range_once_trusted_redirect(
            &closed_asset,
            0,
            1,
            r#""fixture""#,
            &|| false,
        ) {
            ExactRangeSendOutcome::RetryableExhausted {
                request_count,
                diagnostic,
            } => {
                assert_eq!(request_count, 1);
                assert!(matches!(
                    diagnostic.cause,
                    ExactRangeTransportCause::RequestConnect
                        | ExactRangeTransportCause::RequestTimeout
                ));
                assert_eq!(diagnostic.http_status, None);
            }
            other => panic!("unexpected closed-port outcome: {}", outcome_kind(&other)),
        }

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream);
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" || line.is_empty() {
                    break;
                }
            }
            let mut stream = reader.into_inner();
            write!(
                stream,
                "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            stream.flush().unwrap();
        });
        let status_asset = ResolvedAsset::new(&format!("{base}/status"), ResolvedMethod::Get)
            .unwrap()
            .with_expected_size(Some(1))
            .with_host_policy(ResolvedHostPolicy::LoopbackFixture);
        match transfer.send_resolved_exact_range_once_trusted_redirect(
            &status_asset,
            0,
            1,
            r#""fixture""#,
            &|| false,
        ) {
            ExactRangeSendOutcome::RetryableExhausted {
                request_count,
                diagnostic,
            } => {
                assert_eq!(request_count, 1);
                assert_eq!(
                    diagnostic.cause,
                    ExactRangeTransportCause::RetryableHttpStatus
                );
                assert_eq!(diagnostic.http_status, Some(503));
            }
            other => panic!("unexpected 503 outcome: {}", outcome_kind(&other)),
        }
        server.join().unwrap();
    }

    #[cfg(feature = "nisar-subset-production")]
    #[test]
    fn trusted_redirect_rejection_captures_status_hop_and_safe_policy_evidence() {
        let target_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        target_listener.set_nonblocking(true).unwrap();
        let target = target_listener.local_addr().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream);
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" || line.is_empty() {
                    break;
                }
            }
            let mut stream = reader.into_inner();
            write!(
                stream,
                "HTTP/1.1 302 Found\r\nLocation: http://{target}/final\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            stream.flush().unwrap();
        });
        let asset = ResolvedAsset::new(&format!("{base}/start"), ResolvedMethod::Get)
            .unwrap()
            .with_expected_size(Some(1))
            .with_host_policy(ResolvedHostPolicy::EarthdataAsfV1);
        let transfer = HttpTransfer::new_without_system_proxy(TransferOptions {
            max_attempts: 1,
            backoff: Duration::ZERO,
            timeout: Duration::from_secs(2),
            ..TransferOptions::default()
        })
        .unwrap();
        let outcome =
            transfer.send_resolved_preflight_range_once_trusted_redirect(&asset, 0, 1, &|| false);
        match outcome {
            ExactRangeSendOutcome::TrustedRedirectRejected {
                request_count,
                evidence,
            } => {
                assert_eq!(request_count, 1);
                assert_eq!(evidence.response_status, Some(302));
                assert!(evidence.redirect_occurred);
                assert_eq!(evidence.redirect_hop_index, Some(1));
                assert_eq!(evidence.source_host_class, "loopback");
                assert_eq!(evidence.destination_host_class, "loopback");
                assert!(!evidence.same_origin);
                assert_eq!(evidence.scheme_transition, "http-to-http");
                assert_eq!(evidence.policy_result, "rejected");
                assert_eq!(evidence.rejection_reason, "destination_policy_rejected");
            }
            other => panic!(
                "unexpected trusted redirect outcome: {:?}",
                outcome_kind(&other)
            ),
        }
        server.join().unwrap();
        match target_listener.accept() {
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
            Ok(_) => panic!("rejected redirect target received a request"),
            Err(error) => panic!("unexpected target listener error: {error}"),
        }
    }

    #[cfg(feature = "nisar-subset-production")]
    fn outcome_kind(outcome: &ExactRangeSendOutcome) -> &'static str {
        match outcome {
            ExactRangeSendOutcome::Response { .. } => "response",
            ExactRangeSendOutcome::Cancelled { .. } => "cancelled",
            ExactRangeSendOutcome::RetryableExhausted { .. } => "retryable_exhausted",
            ExactRangeSendOutcome::ProtocolRejected { .. } => "protocol_rejected",
            ExactRangeSendOutcome::TrustedRedirectRejected { .. } => "trusted_redirect_rejected",
            ExactRangeSendOutcome::BudgetExceeded { .. } => "budget_exceeded",
        }
    }

    #[test]
    fn legacy_transfer_allows_one_oauth_return_to_the_initial_archive_url() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            for index in 0..3 {
                let (stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream);
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                }
                let mut stream = reader.into_inner();
                match index {
                    0 => write!(
                        stream,
                        "HTTP/1.1 302 Found\r\nLocation: /oauth\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                    .unwrap(),
                    1 => write!(
                        stream,
                        "HTTP/1.1 302 Found\r\nLocation: /archive\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                    .unwrap(),
                    _ => write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                    )
                    .unwrap(),
                }
                stream.flush().unwrap();
            }
        });
        let archive_url = format!("{base}/archive");
        let destination = std::env::temp_dir().join(format!(
            "insar-earthdata-oauth-return-{}.h5",
            std::process::id()
        ));
        let _ = fs::remove_file(&destination);
        let _ = fs::remove_file(part_path(&destination));
        let request = TransferRequest::new(
            "oauth-return-task",
            "oauth-return-item",
            &archive_url,
            destination.clone(),
            Some(2),
        )
        .unwrap();
        let transfer = HttpTransfer::new_without_system_proxy(TransferOptions {
            max_attempts: 1,
            backoff: Duration::ZERO,
            timeout: Duration::from_secs(2),
            ..TransferOptions::default()
        })
        .unwrap();

        let result = transfer.download(&request, &|| false, &|| false, &mut |_| {});

        assert_eq!(result.outcome, DownloadOutcome::Completed);
        server.join().unwrap();
        assert_eq!(fs::read(&destination).unwrap(), b"ok");
        fs::remove_file(destination).unwrap();
    }

    #[test]
    fn earthdata_auth_rejection_classification_is_host_and_auth_typed() {
        let policy = AuthRefreshPolicyId::EarthdataStandardV1;
        assert!(
            classify_auth_rejection(
                policy,
                401,
                ResponseHostClass::Approved,
                ResolvedAuthKind::Bearer,
                None,
            )
            .refresh_candidate
        );
        assert!(
            classify_auth_rejection(
                policy,
                401,
                ResponseHostClass::Approved,
                ResolvedAuthKind::Basic,
                None,
            )
            .refresh_candidate,
            "Earthdata's existing 401 classification must remain unchanged"
        );
        assert!(
            !classify_auth_rejection(
                policy,
                403,
                ResponseHostClass::Approved,
                ResolvedAuthKind::Basic,
                None,
            )
            .refresh_candidate
        );
        assert!(
            !classify_auth_rejection(
                policy,
                401,
                ResponseHostClass::Unapproved,
                ResolvedAuthKind::Bearer,
                None,
            )
            .refresh_candidate
        );
        assert!(
            classify_auth_rejection(
                policy,
                403,
                ResponseHostClass::Approved,
                ResolvedAuthKind::Bearer,
                Some(br#"Bearer error="invalid_token""#),
            )
            .refresh_candidate
        );
    }

    #[test]
    fn www_authenticate_refresh_semantics_are_bounded_ascii_and_exact() {
        let policy = AuthRefreshPolicyId::EarthdataStandardV1;
        for value in [
            vec![b'a'; 1025],
            b"Bearer error=\"not_invalid_token\"".to_vec(),
            b"Basic error=\"invalid_token\"".to_vec(),
            vec![0xff, b'a'],
        ] {
            assert!(
                !classify_auth_rejection(
                    policy,
                    403,
                    ResponseHostClass::Approved,
                    ResolvedAuthKind::Bearer,
                    Some(&value),
                )
                .refresh_candidate
            );
        }
    }

    #[test]
    fn cdse_auth_rejection_requires_approved_bearer_and_exact_invalid_token_evidence() {
        let policy = AuthRefreshPolicyId::CdseOAuthBearerV1;
        assert!(
            classify_auth_rejection(
                policy,
                401,
                ResponseHostClass::Approved,
                ResolvedAuthKind::Bearer,
                None,
            )
            .refresh_candidate
        );
        for (status, host, auth, challenge) in [
            (
                401,
                ResponseHostClass::Approved,
                ResolvedAuthKind::None,
                None,
            ),
            (
                401,
                ResponseHostClass::Approved,
                ResolvedAuthKind::Basic,
                None,
            ),
            (
                401,
                ResponseHostClass::Unapproved,
                ResolvedAuthKind::Bearer,
                None,
            ),
            (
                403,
                ResponseHostClass::Approved,
                ResolvedAuthKind::Bearer,
                None,
            ),
            (
                403,
                ResponseHostClass::Approved,
                ResolvedAuthKind::Basic,
                Some(&b"Bearer error=\"invalid_token\""[..]),
            ),
            (
                403,
                ResponseHostClass::Unapproved,
                ResolvedAuthKind::Bearer,
                Some(&b"Bearer error=\"invalid_token\""[..]),
            ),
            (
                404,
                ResponseHostClass::Approved,
                ResolvedAuthKind::Bearer,
                Some(&b"Bearer error=\"invalid_token\""[..]),
            ),
            (
                429,
                ResponseHostClass::Approved,
                ResolvedAuthKind::Bearer,
                Some(&b"Bearer error=\"invalid_token\""[..]),
            ),
            (
                500,
                ResponseHostClass::Approved,
                ResolvedAuthKind::Bearer,
                Some(&b"Bearer error=\"invalid_token\""[..]),
            ),
        ] {
            assert!(
                !classify_auth_rejection(policy, status, host, auth, challenge).refresh_candidate,
                "unexpected CDSE refresh candidate for status {status}"
            );
        }
        assert!(
            classify_auth_rejection(
                policy,
                403,
                ResponseHostClass::Approved,
                ResolvedAuthKind::Bearer,
                Some(br#"Bearer error="invalid_token""#),
            )
            .refresh_candidate
        );
        for challenge in [
            b"Basic error=\"invalid_token\"".as_slice(),
            b"Bearer error=invalid_token".as_slice(),
            b"Bearer error=\"other\"".as_slice(),
            &[b'x'; 1025][..],
        ] {
            assert!(
                !classify_auth_rejection(
                    policy,
                    403,
                    ResponseHostClass::Approved,
                    ResolvedAuthKind::Bearer,
                    Some(challenge),
                )
                .refresh_candidate
            );
        }
    }

    #[test]
    fn resolved_transfer_redirects_require_policy_approval() {
        let initial = Url::parse("https://download.dataspace.copernicus.eu/odata/v1/Products(00000000-0000-4000-8000-000000000001)/$value").unwrap();
        for candidate in [
            "https://catalogue.dataspace.copernicus.eu/odata/v1/Products(00000000-0000-4000-8000-000000000001)/$value",
            "https://download.dataspace.copernicus.eu:444/other",
            "http://download.dataspace.copernicus.eu/odata/v1/Products(00000000-0000-4000-8000-000000000001)/$value",
            "https://user@download.dataspace.copernicus.eu/other",
            "https://download.dataspace.copernicus.eu/unrelated",
            "http://127.0.0.1:43123/fixture",
        ] {
            let candidate = Url::parse(candidate).unwrap();
            assert!(!resolved_redirect_allowed(
                AuthRefreshPolicyId::CdseOAuthBearerV1,
                true
            ));
            assert!(resolved_redirect_allowed(
                AuthRefreshPolicyId::EarthdataStandardV1,
                true
            ));
            assert!(!resolved_redirect_allowed(
                AuthRefreshPolicyId::EarthdataStandardV1,
                false
            ));
            assert_ne!(candidate, initial);
        }
    }

    #[test]
    fn usgs_signed_url_rejection_reresolves_once_only_for_the_approved_host_class() {
        let policy = AuthRefreshPolicyId::UsgsM2mSignedUrlV1;
        for status in [401, 403] {
            assert!(
                classify_auth_rejection(
                    policy,
                    status,
                    ResponseHostClass::Approved,
                    ResolvedAuthKind::None,
                    None,
                )
                .refresh_candidate
            );
        }
        for (status, host, auth) in [
            (401, ResponseHostClass::Unapproved, ResolvedAuthKind::None),
            (403, ResponseHostClass::Approved, ResolvedAuthKind::Bearer),
            (404, ResponseHostClass::Approved, ResolvedAuthKind::None),
        ] {
            assert!(!classify_auth_rejection(policy, status, host, auth, None).refresh_candidate);
        }
        assert!(resolved_redirect_allowed(policy, true));
        assert!(!resolved_redirect_allowed(policy, false));
    }

    #[test]
    fn resolved_earthdata_session_and_archive_share_one_admission_permit() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let base = format!("http://{address}");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let captured = Arc::clone(&requests);
        let server = thread::spawn(move || {
            for index in 0..4 {
                let (stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream);
                let mut request = String::new();
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                    request.push_str(&line);
                }
                captured.lock().unwrap().push(request);
                let mut stream = reader.into_inner();
                match index {
                    0 => {
                        let body = br#"{"access_token":"fixture-token"}"#;
                        write!(
                            stream,
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        )
                        .unwrap();
                        stream.write_all(body).unwrap();
                    }
                    1 => write!(
                        stream,
                        "HTTP/1.1 302 Found\r\nLocation: /login\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                    .unwrap(),
                    2 => write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nSet-Cookie: asf-urs=fixture-session; Path=/; HttpOnly\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                    .unwrap(),
                    _ => write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                    )
                    .unwrap(),
                }
                stream.flush().unwrap();
            }
        });

        let destination = std::env::temp_dir().join(format!(
            "insar-earthdata-session-admission-{}.zip",
            std::process::id()
        ));
        let _ = fs::remove_file(&destination);
        let _ = fs::remove_file(part_path(&destination));
        let archive_url = format!("{base}/archive");
        let mut asset = ResolvedAsset::new(&archive_url, ResolvedMethod::Get)
            .unwrap()
            .with_expected_size(Some(2))
            .with_host_policy(ResolvedHostPolicy::EarthdataAsfV1);
        CredentialMaterial::basic("fixture-user", "fixture-password")
            .unwrap()
            .apply_to(&mut asset)
            .unwrap();
        let request = TransferRequest::new(
            "earthdata-session-task",
            "earthdata-session-item",
            &archive_url,
            destination.clone(),
            Some(2),
        )
        .unwrap();
        let mut transfer = HttpTransfer::new_without_system_proxy(TransferOptions {
            max_attempts: 1,
            backoff: Duration::ZERO,
            timeout: Duration::from_secs(2),
            ..TransferOptions::default()
        })
        .unwrap();
        transfer.resolved_earthdata_session_endpoints = ResolvedEarthdataSessionEndpoints::new(
            &format!("{base}/token"),
            &format!("{base}/authorize"),
            &format!("{base}/"),
        )
        .unwrap();
        let controller = TransferAdmissionController::compatibility();
        let admitted = AdmittedTransferBackend::new(&transfer, Arc::clone(&controller));
        let mut session = admitted.resolved_session();

        let result = admitted.download_resolved(
            &request,
            &asset,
            AuthRefreshPolicyId::EarthdataStandardV1,
            &mut session,
            &|| false,
            &|| false,
            &mut |_| {},
        );

        assert!(matches!(
            result,
            ResolvedTransferResult::Finished(ref result)
                if result.outcome == DownloadOutcome::Completed
        ));
        server.join().unwrap();
        let requests = Arc::try_unwrap(requests).unwrap().into_inner().unwrap();
        assert_eq!(requests.len(), 4);
        let normalized = requests
            .iter()
            .map(|request| request.to_ascii_lowercase())
            .collect::<Vec<_>>();
        assert!(normalized[0].starts_with("post /token "));
        assert!(normalized[1].starts_with("get /authorize "));
        assert!(normalized[2].starts_with("get /login "));
        assert!(normalized[3].starts_with("get /archive "));
        assert!(normalized[..3]
            .iter()
            .all(|request| request.contains("authorization: basic ")));
        assert!(normalized[3].contains("authorization: bearer fixture-token"));
        assert!(normalized[3].contains("cookie: asf-urs=fixture-session"));
        assert!(normalized
            .iter()
            .all(|request| !request.contains("fixture-password")));
        let admission = controller.snapshot();
        assert_eq!(admission.grants, 1);
        assert_eq!(admission.releases, 1);
        assert_eq!(admission.active_global, 0);
        assert_eq!(fs::read(&destination).unwrap(), b"ok");
        fs::remove_file(destination).unwrap();
    }

    #[test]
    fn completed_earthdata_destination_skips_without_a_session_request() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let destination = std::env::temp_dir().join(format!(
            "insar-earthdata-session-skip-{}.zip",
            std::process::id()
        ));
        let _ = fs::remove_file(&destination);
        let _ = fs::remove_file(part_path(&destination));
        fs::write(&destination, b"ok").unwrap();
        let archive_url = format!("{base}/archive");
        let mut asset = ResolvedAsset::new(&archive_url, ResolvedMethod::Get)
            .unwrap()
            .with_expected_size(Some(2))
            .with_host_policy(ResolvedHostPolicy::EarthdataAsfV1);
        CredentialMaterial::basic("fixture-user", "fixture-password")
            .unwrap()
            .apply_to(&mut asset)
            .unwrap();
        let request = TransferRequest::new(
            "earthdata-session-skip-task",
            "earthdata-session-skip-item",
            &archive_url,
            destination.clone(),
            Some(2),
        )
        .unwrap();
        let mut transfer = HttpTransfer::new_without_system_proxy(TransferOptions {
            max_attempts: 1,
            backoff: Duration::ZERO,
            timeout: Duration::from_secs(2),
            ..TransferOptions::default()
        })
        .unwrap();
        transfer.resolved_earthdata_session_endpoints = ResolvedEarthdataSessionEndpoints::new(
            &format!("{base}/token"),
            &format!("{base}/authorize"),
            &format!("{base}/"),
        )
        .unwrap();
        let controller = TransferAdmissionController::compatibility();
        let admitted = AdmittedTransferBackend::new(&transfer, Arc::clone(&controller));
        let mut session = admitted.resolved_session();

        let result = admitted.download_resolved(
            &request,
            &asset,
            AuthRefreshPolicyId::EarthdataStandardV1,
            &mut session,
            &|| false,
            &|| false,
            &mut |_| {},
        );

        assert!(matches!(
            result,
            ResolvedTransferResult::Finished(ref result)
                if result.outcome == DownloadOutcome::Skipped
        ));
        assert!(matches!(
            listener.accept(),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock
        ));
        let admission = controller.snapshot();
        assert_eq!(admission.grants, 1);
        assert_eq!(admission.releases, 1);
        fs::remove_file(destination).unwrap();
    }

    #[test]
    fn alos2_earthdata_policy_rejects_redirect_before_a_second_request() {
        let target = TcpListener::bind("127.0.0.1:0").unwrap();
        target.set_nonblocking(true).unwrap();
        let target_url = format!("http://{}/target", target.local_addr().unwrap());
        let source = TcpListener::bind("127.0.0.1:0").unwrap();
        let source_url =
            Url::parse(&format!("http://{}/source", source.local_addr().unwrap())).unwrap();
        let server = thread::spawn(move || {
            let (stream, _) = source.accept().unwrap();
            let mut reader = BufReader::new(stream);
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" || line.is_empty() {
                    break;
                }
            }
            let mut stream = reader.into_inner();
            write!(
                stream,
                "HTTP/1.1 302 Found\r\nLocation: {target_url}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            stream.flush().unwrap();
        });
        let transfer = HttpTransfer::new_without_system_proxy(TransferOptions {
            max_attempts: 1,
            backoff: Duration::ZERO,
            timeout: Duration::from_secs(2),
            ..TransferOptions::default()
        })
        .unwrap();

        let destination = std::env::temp_dir().join(format!(
            "insar-alos2-rejected-redirect-{}.zip",
            std::process::id()
        ));
        let _ = fs::remove_file(&destination);
        let _ = fs::remove_file(part_path(&destination));
        let asset = ResolvedAsset::new(source_url.as_str(), ResolvedMethod::Get)
            .unwrap()
            .with_host_policy(ResolvedHostPolicy::EarthdataAsfV1);
        let request = TransferRequest::new(
            "alos2-redirect-task",
            "alos2-redirect-item",
            source_url.as_str(),
            destination.clone(),
            Some(1),
        )
        .unwrap();
        let mut session = transfer.resolved_session();
        let result = transfer.download_resolved(
            &request,
            &asset,
            AuthRefreshPolicyId::EarthdataStandardV1,
            &mut session,
            &|| false,
            &|| false,
            &mut |_| {},
        );
        assert!(matches!(
            result,
            ResolvedTransferResult::Finished(ref result)
                if result.outcome == DownloadOutcome::Failed
        ));
        server.join().unwrap();
        assert!(matches!(
            target.accept(),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock
        ));
        assert!(!destination.exists());
        assert!(!part_path(&destination).exists());
    }

    #[test]
    fn burst_session_polls_and_trusted_redirect_share_attempt_and_admission() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let captured = Arc::clone(&requests);
        let tiff = b"II*\0\x08\0\0\0\0\0\0\0\0\0";
        let server = thread::spawn(move || {
            for index in 0..6 {
                let (stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream);
                let mut request = String::new();
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                    request.push_str(&line);
                }
                captured.lock().unwrap().push(request);
                let mut stream = reader.into_inner();
                match index {
                    0 => {
                        let body = br#"{"access_token":"fixture-token"}"#;
                        write!(
                            stream,
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        )
                        .unwrap();
                        stream.write_all(body).unwrap();
                    }
                    1 => write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nSet-Cookie: asf-urs=fixture-session; Path=/; HttpOnly\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                    .unwrap(),
                    2 | 3 => write!(
                        stream,
                        "HTTP/1.1 202 Accepted\r\nRetry-After: 0\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                    .unwrap(),
                    4 => write!(
                        stream,
                        "HTTP/1.1 307 Temporary Redirect\r\nLocation: /content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                    .unwrap(),
                    _ => {
                        write!(
                            stream,
                            "HTTP/1.1 200 OK\r\nContent-Type: image/tiff\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            tiff.len()
                        )
                        .unwrap();
                        stream.write_all(tiff).unwrap();
                    }
                }
                stream.flush().unwrap();
            }
        });

        let destination = std::env::temp_dir().join(format!(
            "insar-burst-session-loopback-{}.tiff",
            std::process::id()
        ));
        let _ = fs::remove_file(&destination);
        let _ = fs::remove_file(part_path(&destination));
        let burst_url = format!("{base}/burst");
        let mut asset = ResolvedAsset::new(&burst_url, ResolvedMethod::Get)
            .unwrap()
            .with_expected_size(Some(tiff.len() as u64))
            .with_asset_role(AssetRole::Primary)
            .with_host_policy(ResolvedHostPolicy::EarthdataBurstLoopbackFixture);
        CredentialMaterial::basic("fixture-user", "fixture-password")
            .unwrap()
            .apply_to(&mut asset)
            .unwrap();
        let request = TransferRequest::new(
            "burst-session-task",
            "burst-session-item",
            &burst_url,
            destination.clone(),
            Some(tiff.len() as u64),
        )
        .unwrap();
        let mut transfer = HttpTransfer::new_without_system_proxy(TransferOptions {
            max_attempts: 1,
            backoff: Duration::ZERO,
            timeout: Duration::from_secs(2),
            max_accepted_polls: 2,
            accepted_poll_timeout: Duration::from_secs(2),
            ..TransferOptions::default()
        })
        .unwrap();
        transfer.resolved_earthdata_session_endpoints = ResolvedEarthdataSessionEndpoints::new(
            &format!("{base}/token"),
            &format!("{base}/authorize"),
            &format!("{base}/"),
        )
        .unwrap();
        let controller = TransferAdmissionController::compatibility();
        let admitted = AdmittedTransferBackend::new(&transfer, Arc::clone(&controller));
        let mut session = admitted.resolved_session();

        let result = admitted.download_resolved(
            &request,
            &asset,
            AuthRefreshPolicyId::EarthdataBurstSessionV1,
            &mut session,
            &|| false,
            &|| false,
            &mut |_| {},
        );

        assert!(matches!(
            result,
            ResolvedTransferResult::Finished(ref result)
                if result.outcome == DownloadOutcome::Completed && result.attempt_count == 1
        ));
        server.join().unwrap();
        let requests = Arc::try_unwrap(requests).unwrap().into_inner().unwrap();
        assert_eq!(requests.len(), 6);
        let normalized = requests
            .iter()
            .map(|request| request.to_ascii_lowercase())
            .collect::<Vec<_>>();
        assert!(normalized[0].starts_with("post /token "));
        assert!(normalized[1].starts_with("get /authorize "));
        assert!(normalized[2].starts_with("get /burst "));
        assert!(normalized[3].starts_with("get /burst "));
        assert!(normalized[4].starts_with("get /burst "));
        assert!(normalized[5].starts_with("get /content "));
        assert!(normalized[..2]
            .iter()
            .all(|request| request.contains("authorization: basic ")));
        assert!(normalized[2..]
            .iter()
            .all(|request| request.contains("cookie: asf-urs=fixture-session")));
        assert!(normalized[2..]
            .iter()
            .all(|request| request.contains("authorization: bearer fixture-token")));
        assert_eq!(session.attempts_used(), 1);
        let admission = controller.snapshot();
        assert_eq!(admission.grants, 1);
        assert_eq!(admission.releases, 1);
        assert_eq!(fs::read(&destination).unwrap(), tiff);
        fs::remove_file(destination).unwrap();
    }

    #[test]
    fn burst_untrusted_redirect_is_rejected_before_second_request() {
        let target = TcpListener::bind("127.0.0.1:0").unwrap();
        target.set_nonblocking(true).unwrap();
        let target_url = format!("http://{}/stolen", target.local_addr().unwrap());
        let source = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", source.local_addr().unwrap());
        let server = thread::spawn(move || {
            for index in 0..3 {
                let (stream, _) = source.accept().unwrap();
                let mut reader = BufReader::new(stream);
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                }
                let mut stream = reader.into_inner();
                match index {
                    0 => {
                        let body = br#"{"access_token":"fixture-token"}"#;
                        write!(
                            stream,
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        )
                        .unwrap();
                        stream.write_all(body).unwrap();
                    }
                    1 => write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nSet-Cookie: asf-urs=fixture-session; Path=/; HttpOnly\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                    .unwrap(),
                    _ => write!(
                        stream,
                        "HTTP/1.1 307 Temporary Redirect\r\nLocation: {target_url}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                    .unwrap(),
                }
                stream.flush().unwrap();
            }
        });

        let destination = std::env::temp_dir().join(format!(
            "insar-burst-untrusted-redirect-{}.tiff",
            std::process::id()
        ));
        let _ = fs::remove_file(&destination);
        let _ = fs::remove_file(part_path(&destination));
        let burst_url = format!("{base}/burst");
        let mut asset = ResolvedAsset::new(&burst_url, ResolvedMethod::Get)
            .unwrap()
            .with_expected_size(Some(10))
            .with_asset_role(AssetRole::Primary)
            .with_host_policy(ResolvedHostPolicy::EarthdataBurstLoopbackFixture);
        CredentialMaterial::basic("fixture-user", "fixture-password")
            .unwrap()
            .apply_to(&mut asset)
            .unwrap();
        let request = TransferRequest::new(
            "burst-untrusted-task",
            "burst-untrusted-item",
            &burst_url,
            destination.clone(),
            Some(10),
        )
        .unwrap();
        let mut transfer = HttpTransfer::new_without_system_proxy(TransferOptions {
            max_attempts: 1,
            backoff: Duration::ZERO,
            timeout: Duration::from_secs(2),
            ..TransferOptions::default()
        })
        .unwrap();
        transfer.resolved_earthdata_session_endpoints = ResolvedEarthdataSessionEndpoints::new(
            &format!("{base}/token"),
            &format!("{base}/authorize"),
            &format!("{base}/"),
        )
        .unwrap();
        let mut session = transfer.resolved_session();

        let result = transfer.download_resolved(
            &request,
            &asset,
            AuthRefreshPolicyId::EarthdataBurstSessionV1,
            &mut session,
            &|| false,
            &|| false,
            &mut |_| {},
        );

        assert!(matches!(
            result,
            ResolvedTransferResult::Finished(ref result)
                if result.outcome == DownloadOutcome::Failed && result.attempt_count == 1
        ));
        server.join().unwrap();
        assert!(matches!(
            target.accept(),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock
        ));
        assert!(!destination.exists());
        assert!(!part_path(&destination).exists());
    }

    #[test]
    fn burst_accepted_poll_cancellation_is_bounded_and_creates_no_part() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancel_after_accepted = Arc::clone(&cancelled);
        let server = thread::spawn(move || {
            for index in 0..3 {
                let (stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream);
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                }
                let mut stream = reader.into_inner();
                match index {
                    0 => {
                        let body = br#"{"access_token":"fixture-token"}"#;
                        write!(
                            stream,
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        )
                        .unwrap();
                        stream.write_all(body).unwrap();
                    }
                    1 => write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nSet-Cookie: asf-urs=fixture-session; Path=/; HttpOnly\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                    .unwrap(),
                    _ => write!(
                        stream,
                        "HTTP/1.1 202 Accepted\r\nRetry-After: 30\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                    .unwrap(),
                }
                stream.flush().unwrap();
                if index == 2 {
                    cancel_after_accepted.store(true, Ordering::SeqCst);
                }
            }
        });

        let destination = std::env::temp_dir().join(format!(
            "insar-burst-accepted-cancel-{}.tiff",
            std::process::id()
        ));
        let _ = fs::remove_file(&destination);
        let _ = fs::remove_file(part_path(&destination));
        let burst_url = format!("{base}/burst");
        let mut asset = ResolvedAsset::new(&burst_url, ResolvedMethod::Get)
            .unwrap()
            .with_expected_size(Some(14))
            .with_asset_role(AssetRole::Primary)
            .with_host_policy(ResolvedHostPolicy::EarthdataBurstLoopbackFixture);
        CredentialMaterial::basic("fixture-user", "fixture-password")
            .unwrap()
            .apply_to(&mut asset)
            .unwrap();
        let request = TransferRequest::new(
            "burst-accepted-cancel-task",
            "burst-accepted-cancel-item",
            &burst_url,
            destination.clone(),
            Some(14),
        )
        .unwrap();
        let mut transfer = HttpTransfer::new_without_system_proxy(TransferOptions {
            max_attempts: 1,
            backoff: Duration::ZERO,
            timeout: Duration::from_secs(2),
            max_accepted_polls: 2,
            accepted_poll_timeout: Duration::from_secs(60),
            ..TransferOptions::default()
        })
        .unwrap();
        transfer.resolved_earthdata_session_endpoints = ResolvedEarthdataSessionEndpoints::new(
            &format!("{base}/token"),
            &format!("{base}/authorize"),
            &format!("{base}/"),
        )
        .unwrap();
        let controller = TransferAdmissionController::compatibility();
        let admitted = AdmittedTransferBackend::new(&transfer, Arc::clone(&controller));
        let mut session = admitted.resolved_session();
        let started = Instant::now();

        let result = admitted.download_resolved(
            &request,
            &asset,
            AuthRefreshPolicyId::EarthdataBurstSessionV1,
            &mut session,
            &|| cancelled.load(Ordering::SeqCst),
            &|| false,
            &mut |_| {},
        );

        server.join().unwrap();
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(matches!(
            result,
            ResolvedTransferResult::Finished(ref result)
                if result.outcome == DownloadOutcome::Interrupted && result.attempt_count == 1
        ));
        assert_eq!(session.attempts_used(), 1);
        let admission = controller.snapshot();
        assert_eq!(admission.grants, 1);
        assert_eq!(admission.releases, 1);
        assert!(!destination.exists());
        assert!(!part_path(&destination).exists());
    }

    #[test]
    fn burst_tiff_validation_rejects_size_and_structure_without_promotion() {
        for (label, body, expected_size) in [
            ("tiff-non", b"not a tiff".as_slice(), 10),
            ("tiff-truncated", b"II*\0\x08\0\0\0".as_slice(), 8),
        ] {
            let evidence = run_burst_content_fixture(
                label,
                AssetRole::Primary,
                body,
                expected_size,
                AuthRefreshPolicyId::EarthdataBurstSessionV1,
            );
            assert_eq!(evidence.result.outcome, DownloadOutcome::Failed, "{label}");
            assert!(!evidence.promoted, "invalid TIFF was promoted for {label}");
            assert!(
                !evidence.part_exists,
                "invalid TIFF part survived for {label}"
            );
        }
    }

    #[test]
    fn burst_xml_validation_rejects_unsafe_or_invalid_bodies_without_promotion() {
        for (label, body) in [
            ("xml-html", b"<html><form>login</form></html>".as_slice()),
            ("xml-login", b"<login>Earthdata</login>".as_slice()),
            (
                "xml-error",
                b"<Error><Code>AccessDenied</Code></Error>".as_slice(),
            ),
            ("xml-malformed", b"<burst><id></burst>".as_slice()),
            ("xml-invalid-utf8", b"<burst>\xff</burst>".as_slice()),
            (
                "xml-unsafe",
                br#"<!DOCTYPE burst [<!ENTITY xxe SYSTEM "file:///etc/passwd">]><burst>&xxe;</burst>"#
                    .as_slice(),
            ),
        ] {
            let evidence = run_burst_content_fixture(
                label,
                AssetRole::Metadata,
                body,
                body.len() as u64,
                AuthRefreshPolicyId::EarthdataBurstSessionV1,
            );
            assert_eq!(evidence.result.outcome, DownloadOutcome::Failed, "{label}");
            assert!(!evidence.promoted, "invalid XML was promoted for {label}");
            assert!(!evidence.part_exists, "invalid XML part survived for {label}");
        }
    }

    #[test]
    fn burst_xml_validation_accepts_well_formed_safe_metadata() {
        const XML: &[u8] = br#"<?xml version="1.0" encoding="UTF-8"?><burst:product xmlns:burst="urn:asf:burst"><burst:id>S1</burst:id><burst:label>A &amp; B</burst:label></burst:product>"#;
        let evidence = run_burst_content_fixture(
            "xml-valid",
            AssetRole::Metadata,
            XML,
            XML.len() as u64,
            AuthRefreshPolicyId::EarthdataBurstSessionV1,
        );
        assert_eq!(evidence.result.outcome, DownloadOutcome::Completed);
        assert!(evidence.promoted);
        assert!(!evidence.part_exists);
    }

    #[test]
    fn remote_response_size_authority_is_explicit_and_defaults_to_strict() {
        let strict = ResolvedAsset::new("https://example.com/object", ResolvedMethod::Get)
            .unwrap()
            .with_expected_size(Some(5));
        assert!(!super::resolved_size_is_remote_authoritative(
            AuthRefreshPolicyId::UsgsM2mSignedUrlV1,
            &strict,
            None,
        ));

        let remote = strict.with_remote_response_size_authority();
        assert!(super::resolved_size_is_remote_authoritative(
            AuthRefreshPolicyId::UsgsM2mSignedUrlV1,
            &remote,
            None,
        ));
    }

    #[test]
    fn burst_catalog_size_is_advisory_but_standard_expected_size_remains_authoritative() {
        const VALID_TIFF: &[u8] = b"II*\0\x08\0\0\0\0\0\0\0\0\0";
        let burst = run_burst_content_fixture(
            "tiff-advisory-size",
            AssetRole::Primary,
            VALID_TIFF,
            VALID_TIFF.len() as u64 + 1,
            AuthRefreshPolicyId::EarthdataBurstSessionV1,
        );
        assert_eq!(
            burst.result.outcome,
            DownloadOutcome::Completed,
            "{:?}",
            burst.result.failure
        );
        assert!(burst.promoted);
        assert!(!burst.part_exists);

        let standard = run_burst_content_fixture(
            "tiff-standard-size",
            AssetRole::Primary,
            VALID_TIFF,
            VALID_TIFF.len() as u64 + 1,
            AuthRefreshPolicyId::EarthdataStandardV1,
        );
        assert_eq!(standard.result.outcome, DownloadOutcome::Failed);
        let failure = standard.result.failure.unwrap();
        assert_eq!(failure.code, "DL002");
        assert!(failure
            .reason_zh
            .contains("subtype=expected_remote_total_mismatch"));
        assert!(!standard.promoted);
        assert!(!standard.part_exists);
    }

    #[test]
    fn burst_no_checksum_part_resumes_only_within_the_same_execution() {
        let destination = std::env::temp_dir().join(format!(
            "insar-burst-part-scope-{}.tiff",
            std::process::id()
        ));
        let part = part_path(&destination);
        let _ = fs::remove_file(&destination);
        let _ = fs::remove_file(&part);

        let mut same_execution = super::ResolvedTransferSession::new(1).unwrap();
        same_execution.observe_initial_part(&destination);
        fs::write(&part, b"II*\0").unwrap();
        assert_eq!(
            super::inspect_resolved_for_session(&same_execution, &destination, None, None).unwrap(),
            crate::FilePreparation::Resume { offset: 4 }
        );

        let mut restarted_execution = super::ResolvedTransferSession::new(1).unwrap();
        restarted_execution.observe_initial_part(&destination);
        assert_eq!(
            super::inspect_resolved_for_session(&restarted_execution, &destination, None, None)
                .unwrap(),
            crate::FilePreparation::Restart
        );
        let _ = fs::remove_file(part);
    }

    #[test]
    fn only_quoted_non_weak_entity_tags_are_strong_validators() {
        assert_eq!(strong_etag("\"stable\""), Some("\"stable\""));
        for invalid in ["W/\"weak\"", "not-quoted", "\"unterminated", "\"\""] {
            assert_eq!(strong_etag(invalid), None);
        }
    }
    /// L5 recheck 2026-10-19: rustls reports an unverifiable server certificate
    /// as "invalid peer certificate: ..." inside the I/O error of the connect
    /// failure; only that cause is a TLS certificate failure.
    #[test]
    fn a_tls_certificate_failure_is_recognised_in_the_error_chain_only() {
        #[derive(Debug)]
        struct Rustls(&'static str);
        impl std::fmt::Display for Rustls {
            fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str(self.0)
            }
        }
        impl std::error::Error for Rustls {}
        #[derive(Debug)]
        struct Connect(std::io::Error);
        impl std::fmt::Display for Connect {
            fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("client error (Connect)")
            }
        }
        impl std::error::Error for Connect {
            fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
                Some(&self.0)
            }
        }
        let tls = Connect(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            Rustls("invalid peer certificate: UnknownIssuer"),
        ));
        assert!(super::request_error_is_tls_certificate(&tls));
        let alert = Connect(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            Rustls("received fatal alert: HandshakeFailure"),
        ));
        assert!(!super::request_error_is_tls_certificate(&alert));
        assert!(super::error_chain_names_tls_certificate(&[
            "client error (Connect)".to_owned(),
            "invalid peer certificate: UnknownIssuer".to_owned(),
        ]));
        assert!(!super::error_chain_names_tls_certificate(&[
            "operation timed out".to_owned()
        ]));

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let refused = reqwest::blocking::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(format!("http://{address}/"))
            .send()
            .expect_err("closed loopback port must fail");
        assert!(refused.is_connect());
        assert!(!super::request_error_is_tls_certificate(&refused));
    }

    #[test]
    fn a_tls_certificate_transport_failure_names_its_cause_first() {
        use super::TransportFailureCause;
        assert_eq!(
            super::transport_failure_reason(
                "error sending request",
                false,
                TransportFailureCause::TlsCertificate
            ),
            "无法验证服务器证书（本机证书库无法读取或网络被拦截），断点已保留。HTTP transport error: error sending request [transport_cause=tls_certificate source=tls_certificate]"
        );
        // Downloader D1d: no usable response (timeout, connection, body) is a
        // network cause the task card can name.
        assert_eq!(
            super::transport_failure_reason(
                "error sending request",
                true,
                TransportFailureCause::Network
            ),
            "HTTP transport error: error sending request secret_material_redacted=true [source=network]"
        );
        assert_eq!(
            super::transport_failure_reason(
                "error decoding response body",
                false,
                TransportFailureCause::Other
            ),
            "HTTP transport error: error decoding response body"
        );
    }

    #[test]
    fn transport_failure_preserves_reqwest_detail_without_signed_query_secrets() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let client = reqwest::blocking::Client::builder()
            .no_proxy()
            .build()
            .unwrap();
        let error = client
            .get(format!("http://{address}/archive?token=fixture-secret"))
            .send()
            .expect_err("closed loopback port must fail");
        let failure = super::AttemptError::transport(error).failure;

        assert_eq!(failure.code, "DL005");
        assert!(failure.retryable);
        assert!(
            failure.reason_zh.contains("无法建立到远端服务器的网络连接"),
            "expected concrete Chinese network cause, got: {}",
            failure.reason_zh
        );
        assert!(
            failure.reason_zh.contains("HTTP transport error:"),
            "expected sanitized transport detail, got: {}",
            failure.reason_zh
        );
        assert!(!failure.reason_zh.contains("fixture-secret"));
        assert!(!failure.reason_zh.contains("token=fixture-secret"));
        assert!(!failure.reason_zh.contains("http://127.0.0.1"));
        // Downloader D1d: a refused connection is a network cause.
        assert!(
            failure.reason_zh.ends_with(" [source=network]"),
            "{}",
            failure.reason_zh
        );
    }

    #[test]
    fn dl005_preserves_real_sanitized_causes_for_http_status_stream_io_and_stall() {
        let http503 = super::AttemptError::transient_for_status(
            reqwest::StatusCode::SERVICE_UNAVAILABLE,
            None,
        )
        .failure;
        assert_eq!(http503.code, "DL005");
        assert!(http503.reason_zh.contains("HTTP 503"));
        assert!(!http503.reason_zh.contains("下载连接暂时失败"));

        let http429 = super::AttemptError::transient_for_status(
            reqwest::StatusCode::TOO_MANY_REQUESTS,
            Some(Duration::from_secs(45)),
        )
        .failure;
        assert_eq!(http429.code, "DL005");
        assert!(http429.reason_zh.contains("HTTP 429"));
        assert!(http429.reason_zh.contains("45s"));

        let reset_io = std::io::Error::new(
            std::io::ErrorKind::ConnectionReset,
            "connection reset while reading https://secret.host/file?token=abc from /Users/alice/private.h5",
        );
        let reset_failure = super::AttemptError::stream_read(&reset_io).failure;
        assert_eq!(reset_failure.code, "DL005");
        assert!(reset_failure.reason_zh.contains("ConnectionReset"));
        assert!(reset_failure.reason_zh.contains("重置"));
        assert!(!reset_failure.reason_zh.contains("https://secret.host"));
        assert!(!reset_failure.reason_zh.contains("token=abc"));
        assert!(!reset_failure.reason_zh.contains("/Users/alice"));

        let tls_stream_io =
            std::io::Error::other("peer closed connection without sending TLS close_notify");
        let tls_stream_failure = super::AttemptError::stream_read(&tls_stream_io).failure;
        assert_eq!(tls_stream_failure.code, "DL005");
        assert!(
            tls_stream_failure
                .reason_zh
                .contains("network_cause=tls [source=network]"),
            "non-cert TLS stream I/O must emit network_cause=tls [source=network], got: {}",
            tls_stream_failure.reason_zh
        );
        assert!(
            !tls_stream_failure
                .reason_zh
                .contains("source=tls_certificate"),
            "non-cert TLS stream I/O must not masquerade as tls_certificate: {}",
            tls_stream_failure.reason_zh
        );

        let tls_cert_io = std::io::Error::other("invalid peer certificate: UnknownIssuer");
        let tls_cert_failure = super::AttemptError::stream_read(&tls_cert_io).failure;
        assert!(
            tls_cert_failure
                .reason_zh
                .contains("[transport_cause=tls_certificate source=tls_certificate]"),
            "invalid peer certificate must keep tls_certificate tag: {}",
            tls_cert_failure.reason_zh
        );

        let stall_failure = super::AttemptError::stall_exhausted(4, 3).failure;
        assert_eq!(stall_failure.code, "DL005");
        assert!(stall_failure.reason_zh.contains("停滞"));
        assert!(!stall_failure.reason_zh.contains("下载连接暂时失败"));

        let (scrubbed, redacted) = super::sanitize_download_diagnostic_text(
            "failed fetching https://example.com/a.h5?access_token=xyz saving /Users/bob/data.h5",
        );
        assert!(redacted);
        assert!(!scrubbed.contains("https://example.com"));
        assert!(!scrubbed.contains("access_token=xyz"));
        assert!(!scrubbed.contains("/Users/bob"));
    }

    fn encode_test_base64url(bytes: &[u8]) -> String {
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let mut out = String::new();
        let mut i = 0;
        while i < bytes.len() {
            let b0 = bytes[i];
            let b1 = bytes.get(i + 1).copied().unwrap_or(0);
            let b2 = bytes.get(i + 2).copied().unwrap_or(0);
            out.push(TABLE[usize::from(b0 >> 2)] as char);
            out.push(TABLE[usize::from(((b0 & 0x03) << 4) | (b1 >> 4))] as char);
            if i + 1 < bytes.len() {
                out.push(TABLE[usize::from(((b1 & 0x0f) << 2) | (b2 >> 6))] as char);
            }
            if i + 2 < bytes.len() {
                out.push(TABLE[usize::from(b2 & 0x3f)] as char);
            }
            i += 3;
        }
        out
    }

    fn make_test_jwt(uid: &str, exp: u64) -> String {
        let header = encode_test_base64url(br#"{"alg":"RS256","typ":"JWT"}"#);
        let payload_json = format!(r#"{{"type":"User","uid":"{uid}","exp":{exp}}}"#);
        let payload = encode_test_base64url(payload_json.as_bytes());
        format!("{header}.{payload}.sig")
    }

    #[test]
    fn earthdata_bearer_probe_validates_jwt_profile_rejection_and_expiry() {
        use super::{EarthdataAuthProbeOutcome, ProxyPolicy, TransferAuth};
        use crate::http_transfer::SecretString;

        let future_exp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            + 3600;
        let past_exp = 1_500_000_000_u64;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = thread::spawn(move || {
            for idx in 0..3 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut request_line = String::new();
                reader.read_line(&mut request_line).unwrap();
                loop {
                    let mut h = String::new();
                    reader.read_line(&mut h).unwrap();
                    if h.trim().is_empty() {
                        break;
                    }
                }
                let resp = match idx {
                    0 => {
                        assert!(
                            request_line.starts_with("GET /api/users/fixture.user "),
                            "{request_line}"
                        );
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 15\r\n\r\n{\"uid\":\"ok\"}\r\n"
                    }
                    1 => {
                        assert!(
                            request_line.starts_with("GET /api/users/fixture.user "),
                            "{request_line}"
                        );
                        "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n"
                    }
                    _ => "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n",
                };
                stream.write_all(resp.as_bytes()).unwrap();
            }
        });

        let mut transfer =
            HttpTransfer::new_with_proxy_policy(TransferOptions::default(), ProxyPolicy::Direct)
                .unwrap();
        transfer
            .set_resolved_earthdata_session_endpoints_for_test(
                &format!("http://{addr}/api/users/find_or_create_token"),
                &format!("http://{addr}/oauth/authorize?redirect_uri=http://{addr}/cb"),
                &format!("http://{addr}/"),
            )
            .unwrap();

        let valid_jwt = make_test_jwt("fixture.user", future_exp);
        assert_eq!(
            transfer
                .probe_earthdata_auth(&TransferAuth::Bearer(SecretString::new(valid_jwt.clone()))),
            EarthdataAuthProbeOutcome::Valid
        );
        assert_eq!(
            transfer
                .probe_earthdata_auth(&TransferAuth::Bearer(SecretString::new(valid_jwt.clone()))),
            EarthdataAuthProbeOutcome::Invalid
        );
        assert_eq!(
            transfer.probe_earthdata_auth(&TransferAuth::Bearer(SecretString::new(valid_jwt))),
            EarthdataAuthProbeOutcome::Unavailable
        );
        // Expired JWT returns Invalid immediately without hitting network
        let expired_jwt = make_test_jwt("fixture.user", past_exp);
        assert_eq!(
            transfer.probe_earthdata_auth(&TransferAuth::Bearer(SecretString::new(expired_jwt))),
            EarthdataAuthProbeOutcome::Invalid
        );
        handle.join().unwrap();
    }

    #[cfg(feature = "nisar-subset-production")]
    #[test]
    fn range_client_allows_steady_slow_stream_beyond_timeout_and_rejects_idle_stall() {
        use std::io::Read;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            for idx in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                }
                if idx == 0 {
                    write!(
                        stream,
                        "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-15/16\r\nContent-Length: 16\r\nETag: \"steady\"\r\nConnection: close\r\n\r\n"
                    )
                    .unwrap();
                    stream.flush().unwrap();
                    for chunk in [b"aaaa", b"bbbb", b"cccc", b"dddd"] {
                        thread::sleep(Duration::from_millis(90));
                        stream.write_all(chunk).unwrap();
                        stream.flush().unwrap();
                    }
                } else {
                    write!(
                        stream,
                        "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-15/16\r\nContent-Length: 16\r\nETag: \"stall\"\r\nConnection: close\r\n\r\n"
                    )
                    .unwrap();
                    stream.flush().unwrap();
                    stream.write_all(b"aaaa").unwrap();
                    stream.flush().unwrap();
                    thread::sleep(Duration::from_millis(450));
                    let _ = stream.write_all(b"bbbbbbbbbbbb");
                }
            }
        });

        let transfer = HttpTransfer::new_without_system_proxy(TransferOptions {
            max_attempts: 1,
            backoff: Duration::ZERO,
            timeout: Duration::from_millis(250),
            ..TransferOptions::default()
        })
        .unwrap();
        let asset = ResolvedAsset::new(&format!("{base}/range"), ResolvedMethod::Get)
            .unwrap()
            .with_expected_size(Some(16))
            .with_host_policy(ResolvedHostPolicy::LoopbackFixture);

        match transfer.send_resolved_exact_range_once_trusted_redirect(
            &asset,
            0,
            16,
            r#""steady""#,
            &|| false,
        ) {
            ExactRangeSendOutcome::Response { mut response, .. } => {
                let mut body = Vec::new();
                response.read_to_end(&mut body).unwrap();
                assert_eq!(body, b"aaaabbbbccccdddd");
            }
            other => panic!(
                "expected steady stream response, got {}",
                outcome_kind(&other)
            ),
        }

        match transfer.send_resolved_exact_range_once_trusted_redirect(
            &asset,
            0,
            16,
            r#""stall""#,
            &|| false,
        ) {
            ExactRangeSendOutcome::Response { mut response, .. } => {
                let mut body = Vec::new();
                let err = response.read_to_end(&mut body).unwrap_err();
                let timed_out = matches!(
                    err.kind(),
                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                ) || err.get_ref().is_some_and(|inner| {
                    let message = inner.to_string().to_ascii_lowercase();
                    message.contains("timed out")
                        || inner.downcast_ref::<reqwest::Error>().is_some_and(|req| {
                            req.is_timeout() || format!("{req:?}").contains("TimedOut")
                        })
                });
                assert!(
                    timed_out,
                    "expected idle read timeout error in chain, got {err:?}"
                );
            }
            other => panic!(
                "expected response before stall, got {}",
                outcome_kind(&other)
            ),
        }
        server.join().unwrap();
    }

    #[test]
    fn resolve_segment_policy_forces_single_stream_for_bhoonidhi_and_honors_apisix_reset() {
        use reqwest::header::{HeaderMap, HeaderValue};

        let bhoonidhi_url = Url::parse("https://bhoonidhi-api.nrsc.gov.in/download").unwrap();
        let earthdata_url = Url::parse("https://datapool.asf.alaska.edu/file.h5").unwrap();

        assert_eq!(
            HttpTransfer::resolve_segment_policy(
                Some(AuthRefreshPolicyId::BhoonidhiOAuthBearerV1),
                &earthdata_url,
            ),
            (
                "isro_bhoonidhi",
                crate::segment_planner::MaximumSegmentPolicy::AtMost(
                    crate::segment_planner::SegmentLevel::One,
                ),
            )
        );
        assert_eq!(
            HttpTransfer::resolve_segment_policy(None, &earthdata_url),
            ("", crate::segment_planner::MaximumSegmentPolicy::Unbounded)
        );

        let mut apisix_headers = HeaderMap::new();
        apisix_headers.insert("x-ratelimit-reset", HeaderValue::from_static("35"));
        assert_eq!(
            super::HttpTransfer::bhoonidhi_aware_retry_after(
                &bhoonidhi_url,
                reqwest::StatusCode::TOO_MANY_REQUESTS,
                &apisix_headers,
            ),
            Some(Duration::from_secs(36))
        );
        assert_eq!(
            super::HttpTransfer::bhoonidhi_aware_retry_after(
                &earthdata_url,
                reqwest::StatusCode::TOO_MANY_REQUESTS,
                &apisix_headers,
            ),
            Some(Duration::from_secs(36))
        );
    }

    #[test]
    fn no_byte_stall_watchdog_aborts_half_open_stream_and_resumes_part_to_completion() {
        use super::{ResolvedTransferSession, TransferUpdate};
        use std::sync::atomic::AtomicBool;
        use std::sync::Mutex;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let mut held_stalled = None;
            // Attempt 1: send headers + 4 bytes of 16-byte payload, then keep the half-open socket silently idle
            // on a worker holder without blocking the accept loop for Attempt 2.
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0_u8; 1024];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 16\r\nETag: \"halfopen\"\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\nAAAA",
                );
                let _ = stream.flush();
                held_stalled = Some(thread::spawn(move || {
                    let _keep_open = stream;
                    thread::sleep(Duration::from_millis(600));
                }));
            }
            // Attempt 2: serve resumed suffix starting from Range bytes=4-.
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0_u8; 1024];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                if req.to_ascii_lowercase().contains("range: bytes=4-") {
                    let _ = stream.write_all(
                        b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 4-15/16\r\nContent-Length: 12\r\nETag: \"halfopen\"\r\nConnection: close\r\n\r\nBBBBCCCCDDDD",
                    );
                } else {
                    let _ = stream.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 16\r\nETag: \"halfopen\"\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\nAAAABBBBCCCCDDDD",
                    );
                }
                let _ = stream.flush();
            }
            if let Some(h) = held_stalled {
                let _ = h.join();
            }
        });

        let dir = std::env::temp_dir().join(format!("http-no-byte-stall-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let dest = dir.join("payload.bin");

        let transfer = HttpTransfer::new_without_system_proxy(TransferOptions {
            max_attempts: 3,
            backoff: Duration::ZERO,
            timeout: Duration::from_secs(5),
            ..TransferOptions::default()
        })
        .unwrap()
        .with_stall_watchdog(true, 1, Duration::from_secs(30), 2)
        .with_no_byte_stall_timeout_for_test(Duration::from_millis(120));

        let asset = ResolvedAsset::new(&format!("http://{addr}/payload.bin"), ResolvedMethod::Get)
            .unwrap()
            .with_expected_size(Some(16))
            .with_host_policy(ResolvedHostPolicy::LoopbackFixture);
        let req = TransferRequest::new(
            "task",
            "item",
            &format!("http://{addr}/payload.bin"),
            dest.clone(),
            Some(16),
        )
        .unwrap();

        let updates = Mutex::new(Vec::<TransferUpdate>::new());
        let cancel = AtomicBool::new(false);
        let mut session = ResolvedTransferSession::new(3).unwrap();
        let res = transfer.download_resolved(
            &req,
            &asset,
            AuthRefreshPolicyId::PublicAnonymousHttpsV1,
            &mut session,
            &|| cancel.load(Ordering::Relaxed),
            &|| false,
            &mut |u| {
                updates.lock().unwrap().push(u);
            },
        );
        let finished = match res {
            ResolvedTransferResult::Finished(f) => f,
            other => panic!("unexpected result: {other:?}"),
        };
        assert_eq!(
            finished.outcome,
            DownloadOutcome::Completed,
            "finished={finished:?}"
        );
        assert_eq!(fs::read(&dest).unwrap(), b"AAAABBBBCCCCDDDD");
        assert!(
            updates
                .lock()
                .unwrap()
                .iter()
                .any(|u| matches!(u, TransferUpdate::ThroughputStalled { .. })),
            "stall watchdog must emit ThroughputStalled update before reconnecting"
        );
        let _ = server.join();
        let _ = fs::remove_dir_all(&dir);
    }

    fn parse_http_range_for_test(raw: &str, total: usize) -> Option<(usize, usize)> {
        let spec = raw.strip_prefix("bytes=")?.trim();
        let (start_s, end_s) = spec.split_once('-')?;
        let start: usize = start_s.parse().ok()?;
        if start >= total {
            return None;
        }
        let end_inclusive = if end_s.is_empty() {
            total - 1
        } else {
            end_s.parse::<usize>().ok()?.min(total - 1)
        };
        (start <= end_inclusive).then_some((start, end_inclusive))
    }

    #[test]
    fn burst_202_to_307_s3_runs_multisegment_despite_cmr_size_mismatch_and_reuses_direct_s3_url() {
        check_signed_segment_reuse(false);
    }

    #[test]
    fn scene_307_reuses_signed_ranges_without_credentials() {
        check_signed_segment_reuse(true);
    }

    #[test]
    fn archive_staging_respects_volume_size_and_format() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("scene.zip");
        let large = Some((1 << 30) + 1);
        let stage = dir.path().join("stage");
        let transfer = HttpTransfer::new(TransferOptions::default())
            .unwrap()
            .with_ssd_staging(true, true, Some(stage.clone()))
            .with_slow_target_volume_override(Some(false));
        assert_eq!(transfer.resolve_ssd_staging_dir(&archive, large), None);
        assert_eq!(
            transfer.resolve_ssd_staging_dir(&archive, Some(1 << 30)),
            Some(stage.clone())
        );
        assert_eq!(
            transfer.resolve_ssd_staging_dir(&archive.with_extension("h5"), large),
            Some(stage.clone())
        );
        assert_eq!(
            transfer.resolve_ssd_staging_dir(&dir.path().join("missing/scene.zip"), large),
            None
        );
        assert_eq!(
            transfer
                .with_slow_target_volume_override(Some(true))
                .resolve_ssd_staging_dir(&archive, large),
            Some(stage)
        );
    }

    #[test]
    fn fresh_organized_subfolder_bypasses_staging_on_local_volume() {
        let dir = tempfile::tempdir().unwrap();
        let destination = dir
            .path()
            .join("output_root")
            .join("SLC")
            .join("S1A_IW_SLC__1SDV.zip");
        let large = Some((1 << 30) + 1);
        let stage = dir.path().join("stage");
        for enabled in [false, true] {
            let transfer = HttpTransfer::new(TransferOptions::default())
                .unwrap()
                .with_ssd_staging(enabled, true, Some(stage.clone()))
                .with_slow_target_volume_override(Some(false));
            assert_eq!(
                transfer.resolve_ssd_staging_dir(&destination, large),
                None,
                "fresh organized subfolder must bypass SSD staging (enabled={enabled})"
            );
        }
        let auto = HttpTransfer::new(TransferOptions::default())
            .unwrap()
            .with_ssd_staging(false, true, Some(stage));
        assert_eq!(auto.resolve_ssd_staging_dir(&destination, large), None);
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let real = dir.path().join("real");
            fs::create_dir_all(&real).unwrap();
            let link = dir.path().join("link");
            symlink(&real, &link).unwrap();
            assert!(!direct_archive(&link.join("scene.zip"), Some(false)));
        }
    }

    #[test]
    fn unwritable_local_destination_is_not_forced_into_ssd_staging() {
        let dir = tempfile::tempdir().unwrap();
        let large = Some((1 << 30) + 1);
        let stage = dir.path().join("stage");
        let transfer = HttpTransfer::new(TransferOptions::default())
            .unwrap()
            .with_ssd_staging(false, true, Some(stage))
            .with_slow_target_volume_override(Some(false));
        let blocked = dir.path().join("blocked");
        fs::write(&blocked, b"not a directory").unwrap();
        let through_file = blocked.join("SLC/scene.zip");
        assert!(!direct_archive(&through_file, Some(false)));
        assert_eq!(transfer.resolve_ssd_staging_dir(&through_file, large), None);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let readonly = dir.path().join("readonly");
            fs::create_dir_all(&readonly).unwrap();
            fs::set_permissions(&readonly, fs::Permissions::from_mode(0o555)).unwrap();
            let destination = readonly.join("scene.zip");
            let direct = direct_archive(&destination, Some(false));
            let resolved = transfer.resolve_ssd_staging_dir(&destination, large);
            fs::set_permissions(&readonly, fs::Permissions::from_mode(0o755)).unwrap();
            assert!(!direct);
            assert_eq!(resolved, None);
        }
    }

    #[test]
    fn scene_signature_refresh_margin_and_scope() {
        let origin =
            Url::parse("https://datapool.asf.alaska.edu/SLC/SD/S1D_IW_SLC_TEST.zip").unwrap();
        let signed=Url::parse(&format!("https://asf-ngap2w-p-s1-slc-7b420b89.s3.us-west-2.amazonaws.com/S1D_IW_SLC_TEST.zip?X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Date=20260101T000000Z&X-Amz-Expires=600&X-Amz-Signature={}","a".repeat(64))).unwrap();
        let policy = crate::asset_resolver::ResolvedHostPolicy::EarthdataAsfV1;
        assert!(policy.allows_redirect(&origin, &signed));
        assert!(!policy.allows_authenticated_request_url(&signed));
        assert!(!policy.allows_redirect(&origin.join("other.zip").unwrap(), &signed));
        assert!(crate::asset_resolver::scene_signature_fresh(
            &signed,
            1767225600 + 539
        ));
        assert!(!crate::asset_resolver::scene_signature_fresh(
            &signed,
            1767225600 + 540
        ));
    }

    fn check_signed_segment_reuse(scene: bool) {
        use super::ProxyPolicy;
        use crate::CredentialMaterial;
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        let s3_total: usize = 18 * 1024 * 1024;
        let mut payload = vec![0_u8; s3_total];
        payload[..8].copy_from_slice(&[b'I', b'I', 42, 0, 8, 0, 0, 0]);
        for (i, b) in payload[16..].iter_mut().enumerate() {
            *b = ((i * 37 + 11) % 251) as u8;
        }
        let expected_payload = payload.clone();

        let s3_listener = TcpListener::bind("127.0.0.1:0").expect("bind s3");
        s3_listener.set_nonblocking(true).expect("nonblocking s3");
        let s3_addr = s3_listener.local_addr().expect("s3 addr");
        let s3_ranges: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let s3_leaked_auth = Arc::new(AtomicBool::new(false));
        let s3_stop = Arc::new(AtomicBool::new(false));

        let s3_ranges_srv = Arc::clone(&s3_ranges);
        let s3_leaked_srv = Arc::clone(&s3_leaked_auth);
        let s3_stop_srv = Arc::clone(&s3_stop);
        let s3_server = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(15);
            while !s3_stop_srv.load(Ordering::Acquire) && Instant::now() < deadline {
                let stream = match s3_listener.accept() {
                    Ok((s, _)) => s,
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                        continue;
                    }
                    Err(_) => break,
                };
                let _ = stream.set_nonblocking(false);
                let payload_clone = payload.clone();
                let ranges_clone = Arc::clone(&s3_ranges_srv);
                let leaked_clone = Arc::clone(&s3_leaked_srv);
                thread::spawn(move || {
                    let mut reader = BufReader::new(stream);
                    let mut raw_headers = Vec::new();
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                            break;
                        }
                        raw_headers.push(line);
                    }
                    if raw_headers.is_empty() {
                        return;
                    }
                    let mut range_val: Option<String> = None;
                    for h in &raw_headers {
                        let lower = h.to_ascii_lowercase();
                        if lower.starts_with("authorization:") || lower.starts_with("cookie:") {
                            leaked_clone.store(true, Ordering::Release);
                        }
                        if let Some(rest) = lower.strip_prefix("range:") {
                            range_val = Some(rest.trim().to_owned());
                        }
                    }
                    let mut out = reader.into_inner();
                    if let Some(r) = range_val {
                        ranges_clone.lock().unwrap().push(r.clone());
                        if let Some((start, end_inc)) =
                            parse_http_range_for_test(&r, payload_clone.len())
                        {
                            let slice = &payload_clone[start..=end_inc];
                            let hdr = format!(
                                "HTTP/1.1 206 Partial Content\r\nETag: \"burst-s3-etag-v1\"\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {start}-{end_inc}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                payload_clone.len(),
                                slice.len()
                            );
                            let _ = out.write_all(hdr.as_bytes());
                            let _ = out.write_all(slice);
                            let _ = out.flush();
                            return;
                        }
                    }
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nETag: \"burst-s3-etag-v1\"\r\nAccept-Ranges: bytes\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        payload_clone.len()
                    );
                    let _ = out.write_all(hdr.as_bytes());
                    let _ = out.write_all(&payload_clone);
                    let _ = out.flush();
                });
            }
        });

        let asf_listener = TcpListener::bind("127.0.0.1:0").expect("bind asf");
        asf_listener.set_nonblocking(true).expect("nonblocking asf");
        let asf_addr = asf_listener.local_addr().expect("asf addr");
        let asf_hits = Arc::new(AtomicUsize::new(0));
        let asf_saw_bearer = Arc::new(AtomicBool::new(false));
        let asf_saw_cookie = Arc::new(AtomicBool::new(false));
        let asf_stop = Arc::new(AtomicBool::new(false));
        let s3_presigned_url = format!(
            "http://{s3_addr}/0.tiff?X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Signature=deadbeef"
        );

        let asf_hits_srv = Arc::clone(&asf_hits);
        let asf_bearer_srv = Arc::clone(&asf_saw_bearer);
        let asf_cookie_srv = Arc::clone(&asf_saw_cookie);
        let asf_stop_srv = Arc::clone(&asf_stop);
        let asf_server = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(15);
            while !asf_stop_srv.load(Ordering::Acquire) && Instant::now() < deadline {
                let stream = match asf_listener.accept() {
                    Ok((s, _)) => s,
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                        continue;
                    }
                    Err(_) => break,
                };
                let _ = stream.set_nonblocking(false);
                let mut reader = BufReader::new(stream);
                let mut raw_headers = Vec::new();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    raw_headers.push(line);
                }
                if raw_headers.is_empty() {
                    continue;
                }
                for h in &raw_headers {
                    let lower = h.to_ascii_lowercase();
                    if lower.contains("authorization: bearer fixture-earthdata-token") {
                        asf_bearer_srv.store(true, Ordering::Release);
                    }
                    if lower.contains("cookie: asf-urs=fixture-session") {
                        asf_cookie_srv.store(true, Ordering::Release);
                    }
                }
                let hit = asf_hits_srv.fetch_add(1, Ordering::AcqRel) + 1;
                let mut out = reader.into_inner();
                if !scene && hit == 1 {
                    let _ = out.write_all(
                        b"HTTP/1.1 202 Accepted\r\nRetry-After: 1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                } else {
                    let resp = format!(
                        "HTTP/1.1 307 Temporary Redirect\r\nLocation: {s3_presigned_url}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                    let _ = out.write_all(resp.as_bytes());
                }
                let _ = out.flush();
            }
        });

        let dir = std::env::temp_dir().join(format!(
            "insar-burst-s3-seg-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).expect("temp dir");
        let destination = dir.join(if scene {
            "S1D_IW_SLC_TEST.zip"
        } else {
            "0.tiff"
        });
        let asf_origin = Url::parse(&format!("http://{asf_addr}/")).expect("asf origin");
        let asf_url = format!(
            "http://{asf_addr}/{}",
            destination.file_name().unwrap().to_str().unwrap()
        );
        let cmr_advisory_size = s3_total as u64 - if scene { 0 } else { 1_234_567 };

        let options = TransferOptions {
            max_attempts: 2,
            backoff: Duration::from_millis(20),
            timeout: Duration::from_secs(5),
            chunk_size: 256 * 1024,
            max_accepted_polls: 8,
            accepted_poll_timeout: Duration::from_secs(10),
        };
        let transfer = HttpTransfer::new_with_proxy_policy(options, ProxyPolicy::Direct)
            .expect("http transfer")
            .with_per_file_segments(4)
            .with_segment_threshold_bytes(16 * 1024 * 1024);
        transfer
            .cookie_jar
            .add_cookie_str("asf-urs=fixture-session; Path=/", &asf_origin);

        let request = TransferRequest::new(
            "task-burst-seg",
            "item-burst-seg",
            &asf_url,
            destination.clone(),
            Some(cmr_advisory_size),
        )
        .expect("transfer request");
        let mut asset = ResolvedAsset::new(&asf_url, ResolvedMethod::Get)
            .expect("resolved asset")
            .with_asset_role(AssetRole::Primary)
            .with_host_policy(
                crate::asset_resolver::ResolvedHostPolicy::EarthdataBurstLoopbackFixture,
            )
            .with_expected_size(Some(cmr_advisory_size));
        if !scene {
            asset = asset.with_remote_response_size_authority();
        }
        CredentialMaterial::bearer("fixture-earthdata-token")
            .expect("bearer material")
            .apply_to(&mut asset)
            .expect("apply bearer");
        let mut session = transfer.resolved_session();

        let outcome = transfer.download_resolved(
            &request,
            &asset,
            if scene {
                AuthRefreshPolicyId::EarthdataStandardV1
            } else {
                AuthRefreshPolicyId::EarthdataBurstSessionV1
            },
            &mut session,
            &|| false,
            &|| false,
            &mut |_| {},
        );

        asf_stop.store(true, Ordering::Release);
        s3_stop.store(true, Ordering::Release);
        let _ = asf_server.join();
        let _ = s3_server.join();

        match outcome {
            ResolvedTransferResult::Finished(res) => {
                assert_eq!(
                    res.outcome,
                    DownloadOutcome::Completed,
                    "failure={:?}",
                    res.failure
                );
                assert_eq!(res.bytes_written, s3_total as u64);
            }
            other => panic!("expected Finished Completed, got {other:?}"),
        }

        let written = fs::read(&destination).expect("read completed download");
        assert_eq!(written.len(), expected_payload.len());
        assert_eq!(written, expected_payload);
        assert_eq!(
            transfer.segmented_transfers_count(),
            1,
            "Burst asset >16 MiB must transfer via multi-segment Range despite CMR advisory size mismatch"
        );
        assert!(
            asf_saw_bearer.load(Ordering::Acquire) && asf_saw_cookie.load(Ordering::Acquire),
            "ASF endpoint must receive Earthdata credentials before S3 redirect"
        );
        assert!(
            !s3_leaked_auth.load(Ordering::Acquire),
            "Earthdata Bearer token and asf-urs cookie must never leak to presigned S3 host"
        );
        assert_eq!(
            asf_hits.load(Ordering::Acquire),
            if scene { 1 } else { 2 },
            "Segment workers must reuse the signed URL from the initial redirect"
        );
        let recorded_ranges = s3_ranges.lock().unwrap().clone();
        if scene {
            assert!(recorded_ranges.len() >= 4);
        } else {
            assert_eq!(
            recorded_ranges.first().map(String::as_str),
            Some("bytes=0-0"),
            "remote-authoritative Burst probe must start with bytes=0-0 to discover authoritative S3 total: {recorded_ranges:?}"
        );
            assert!(
            recorded_ranges.len() >= 5,
            "expected 1 single-byte probe + >=4 segment Range requests on S3, got {recorded_ranges:?}"
        );
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn prewarm_burst_redirect_classification_distinguishes_urs_oauth_from_object_storage() {
        use super::{BurstPrewarmOutcome, StatusCode};
        let asf_target = Url::parse("https://sentinel1-burst.asf.alaska.edu/0.tiff").unwrap();
        let s3_signed = "https://extractor-main-extractorstagingbucket-efrxkhdd3zlp.s3.amazonaws.com/S1_301495_IW3_20141003T054235_VV_D5C8-BURST/0.tiff?X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Credential=ASIAFIXTURE%2F20260826%2Fus-west-2%2Fs3%2Faws4_request&X-Amz-Date=20260826T120000Z&X-Amz-Expires=3600&X-Amz-SignedHeaders=host&X-Amz-Security-Token=FIXTURE&X-Amz-Signature=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

        assert_eq!(
            super::classify_burst_prewarm_redirect(
                &asf_target,
                StatusCode::FOUND,
                Some(super::EARTHDATA_SESSION_ENDPOINT),
            ),
            BurstPrewarmOutcome::AuthRequired
        );
        assert_eq!(
            super::classify_burst_prewarm_redirect(
                &asf_target,
                StatusCode::FOUND,
                Some(super::EARTHDATA_SESSION_COOKIE_SCOPE),
            ),
            BurstPrewarmOutcome::AuthRequired
        );
        assert_eq!(
            super::classify_burst_prewarm_redirect(
                &asf_target,
                StatusCode::FOUND,
                Some("/oauth/authorize?splash=false"),
            ),
            BurstPrewarmOutcome::AuthRequired
        );
        assert_eq!(
            super::classify_burst_prewarm_redirect(
                &asf_target,
                StatusCode::TEMPORARY_REDIRECT,
                Some(s3_signed),
            ),
            BurstPrewarmOutcome::AlreadyWarm
        );
        assert_eq!(
            super::classify_burst_prewarm_redirect(
                &asf_target,
                StatusCode::FOUND,
                Some("https://10.0.0.1/internal"),
            ),
            BurstPrewarmOutcome::Skipped(302)
        );
        assert_eq!(
            super::classify_burst_prewarm_redirect(
                &asf_target,
                StatusCode::FOUND,
                Some("https://metadata.google.internal/computeMetadata"),
            ),
            BurstPrewarmOutcome::Skipped(302)
        );
        assert_eq!(
            super::classify_burst_prewarm_redirect(&asf_target, StatusCode::FOUND, None),
            BurstPrewarmOutcome::Skipped(302)
        );
    }

    #[test]
    fn prewarm_burst_refuses_to_send_credentials_to_non_whitelisted_host_policy_url() {
        use super::{BurstPrewarmOutcome, ProxyPolicy, TransferAuth};
        let options = TransferOptions {
            max_attempts: 1,
            backoff: Duration::from_millis(10),
            timeout: Duration::from_millis(500),
            chunk_size: 64 * 1024,
            max_accepted_polls: 2,
            accepted_poll_timeout: Duration::from_secs(1),
        };
        let transfer = HttpTransfer::new_with_proxy_policy(options, ProxyPolicy::Direct)
            .expect("http transfer");
        let bearer = TransferAuth::bearer("fixture-secret-token").expect("bearer");
        let basic = TransferAuth::basic("fixture-user", "fixture-pass").expect("basic");

        // Non-whitelisted domain with EarthdataAsfV1 host policy.
        let untrusted_asset = ResolvedAsset::new(
            "https://metadata.google.internal/computeMetadata",
            ResolvedMethod::Get,
        )
        .expect("asset")
        .with_host_policy(crate::asset_resolver::ResolvedHostPolicy::EarthdataAsfV1);
        assert_eq!(
            transfer
                .prewarm_burst_extraction_once(&untrusted_asset, Some(&bearer), &|| false)
                .expect("prewarm outcome"),
            BurstPrewarmOutcome::Skipped(0)
        );
        assert_eq!(
            transfer
                .prewarm_burst_extraction_once(&untrusted_asset, Some(&basic), &|| false)
                .expect("prewarm outcome"),
            BurstPrewarmOutcome::Skipped(0)
        );

        // S3 distribution domain is also not an authenticated request host under EarthdataAsfV1.
        let s3_asset = ResolvedAsset::new(
            "https://extractor-main-extractorstagingbucket-efrxkhdd3zlp.s3.amazonaws.com/S1_301495_IW3_20141003T054235_VV_D5C8-BURST/0.tiff?X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Credential=ASIAFIXTURE%2F20260826%2Fus-west-2%2Fs3%2Faws4_request&X-Amz-Date=20260826T120000Z&X-Amz-Expires=3600&X-Amz-SignedHeaders=host&X-Amz-Security-Token=FIXTURE&X-Amz-Signature=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            ResolvedMethod::Get,
        )
        .expect("s3 asset")
        .with_host_policy(crate::asset_resolver::ResolvedHostPolicy::EarthdataAsfV1);
        assert_eq!(
            transfer
                .prewarm_burst_extraction_once(&s3_asset, Some(&bearer), &|| false)
                .expect("prewarm outcome"),
            BurstPrewarmOutcome::Skipped(0)
        );
    }

    #[test]
    fn prewarm_burst_basic_auth_establishes_session_and_rejects_urs_302_as_auth_required() {
        use super::{BurstPrewarmOutcome, ProxyPolicy, TransferAuth};
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        listener.set_nonblocking(true).expect("nonblocking");
        let addr = listener.local_addr().expect("addr");
        let token_should_succeed = Arc::new(AtomicBool::new(false));
        let burst_redirect_to_urs = Arc::new(AtomicBool::new(true));
        let burst_saw_cookie = Arc::new(AtomicBool::new(false));
        let burst_leaked_basic = Arc::new(AtomicBool::new(false));
        let token_hits = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));

        let token_ok_srv = Arc::clone(&token_should_succeed);
        let redirect_urs_srv = Arc::clone(&burst_redirect_to_urs);
        let saw_cookie_srv = Arc::clone(&burst_saw_cookie);
        let leaked_basic_srv = Arc::clone(&burst_leaked_basic);
        let token_hits_srv = Arc::clone(&token_hits);
        let stop_srv = Arc::clone(&stop);
        let server = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !stop_srv.load(Ordering::Acquire) && Instant::now() < deadline {
                let stream = match listener.accept() {
                    Ok((s, _)) => s,
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                        continue;
                    }
                    Err(_) => break,
                };
                let _ = stream.set_nonblocking(false);
                let mut reader = BufReader::new(stream);
                let mut lines = Vec::new();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    lines.push(line);
                }
                if lines.is_empty() {
                    continue;
                }
                let req_line = lines[0].clone();
                let mut out = reader.into_inner();
                if req_line.starts_with("POST /token ") {
                    token_hits_srv.fetch_add(1, Ordering::AcqRel);
                    if token_ok_srv.load(Ordering::Acquire) {
                        let body = br#"{"access_token":"fixture-edl-token"}"#;
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = out.write_all(hdr.as_bytes());
                        let _ = out.write_all(body);
                    } else {
                        let _ = out.write_all(
                            b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                    }
                } else if req_line.starts_with("GET /authorize ") {
                    let _ = out.write_all(
                        b"HTTP/1.1 200 OK\r\nSet-Cookie: asf-urs=fixture-session; Path=/; HttpOnly\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                } else if req_line.starts_with("GET /burst.tiff ") {
                    for h in &lines[1..] {
                        let lower = h.to_ascii_lowercase();
                        if lower.contains("cookie: asf-urs=fixture-session") {
                            saw_cookie_srv.store(true, Ordering::Release);
                        }
                        if lower.starts_with("authorization: basic") {
                            leaked_basic_srv.store(true, Ordering::Release);
                        }
                    }
                    if redirect_urs_srv.load(Ordering::Acquire) {
                        let hdr = format!(
                            "HTTP/1.1 302 Found\r\nLocation: {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            super::EARTHDATA_SESSION_ENDPOINT
                        );
                        let _ = out.write_all(hdr.as_bytes());
                    } else {
                        let _ = out.write_all(
                            b"HTTP/1.1 202 Accepted\r\nRetry-After: 1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                    }
                }
                let _ = out.flush();
            }
        });

        let options = TransferOptions {
            max_attempts: 1,
            backoff: Duration::from_millis(10),
            timeout: Duration::from_secs(3),
            chunk_size: 64 * 1024,
            max_accepted_polls: 2,
            accepted_poll_timeout: Duration::from_secs(2),
        };
        let mut transfer = HttpTransfer::new_with_proxy_policy(options, ProxyPolicy::Direct)
            .expect("http transfer");
        transfer
            .set_resolved_earthdata_session_endpoints_for_test(
                &format!("http://{addr}/token"),
                &format!("http://{addr}/authorize"),
                &format!("http://{addr}/"),
            )
            .expect("set test endpoints");
        let basic = TransferAuth::basic("fixture-user", "fixture-pass").expect("basic");
        let burst_asset =
            ResolvedAsset::new(&format!("http://{addr}/burst.tiff"), ResolvedMethod::Get)
                .expect("burst asset")
                .with_host_policy(
                    crate::asset_resolver::ResolvedHostPolicy::EarthdataBurstLoopbackFixture,
                );

        // 1. When Basic session establishment fails (401 on /token), prewarm returns AuthRequired.
        assert_eq!(
            transfer
                .prewarm_burst_extraction_once(&burst_asset, Some(&basic), &|| false)
                .expect("failed session prewarm"),
            BurstPrewarmOutcome::AuthRequired
        );

        // 2. Allow session establishment, but Burst endpoint responds 302 -> URS OAuth login:
        // must return AuthRequired (NOT AlreadyWarm), carry asf-urs cookie, and never leak Basic auth.
        token_should_succeed.store(true, Ordering::Release);
        assert_eq!(
            transfer
                .prewarm_burst_extraction_once(&burst_asset, Some(&basic), &|| false)
                .expect("urs 302 prewarm"),
            BurstPrewarmOutcome::AuthRequired
        );
        assert!(burst_saw_cookie.load(Ordering::Acquire));
        assert!(!burst_leaked_basic.load(Ordering::Acquire));

        // 3. Subsequent prewarm reuses established asf-urs cookie without hitting /token again and triggers 202.
        let hits_before = token_hits.load(Ordering::Acquire);
        burst_redirect_to_urs.store(false, Ordering::Release);
        assert_eq!(
            transfer
                .prewarm_burst_extraction_once(&burst_asset, Some(&basic), &|| false)
                .expect("202 prewarm"),
            BurstPrewarmOutcome::ExtractionTriggered {
                retry_after: Some(Duration::from_secs(1)),
            }
        );
        assert_eq!(token_hits.load(Ordering::Acquire), hits_before);
        assert!(!burst_leaked_basic.load(Ordering::Acquire));

        stop.store(true, Ordering::Release);
        let _ = server.join();
    }

    #[test]
    fn segmented_direct_range_url_clears_and_refreshes_across_workers_after_403_expiry() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::sync::Condvar;

        let total_size: usize = 32 * 1024;
        let payload: Vec<u8> = (0..total_size)
            .map(|i| ((i * 19 + 7) % 251) as u8)
            .collect();
        let expected_payload = payload.clone();

        let s3_listener = TcpListener::bind("127.0.0.1:0").expect("bind s3");
        s3_listener.set_nonblocking(true).expect("nonblocking s3");
        let s3_addr = s3_listener.local_addr().expect("s3 addr");

        let v1_expired_403_hits = Arc::new(AtomicUsize::new(0));
        let v2_206_hits = Arc::new(AtomicUsize::new(0));
        let v2_ready_pair = Arc::new((Mutex::new(false), Condvar::new()));
        let s3_stop = Arc::new(AtomicBool::new(false));

        let v1_403_srv = Arc::clone(&v1_expired_403_hits);
        let v2_206_srv = Arc::clone(&v2_206_hits);
        let v2_ready_srv = Arc::clone(&v2_ready_pair);
        let s3_stop_srv = Arc::clone(&s3_stop);
        let s3_server = thread::spawn(move || {
            let v1_probe_served = Arc::new(AtomicBool::new(false));
            let deadline = Instant::now() + Duration::from_secs(10);
            while !s3_stop_srv.load(Ordering::Acquire) && Instant::now() < deadline {
                let stream = match s3_listener.accept() {
                    Ok((s, _)) => s,
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                        continue;
                    }
                    Err(_) => break,
                };
                let _ = stream.set_nonblocking(false);
                let payload_clone = payload.clone();
                let v1_probe_clone = Arc::clone(&v1_probe_served);
                let v1_403_clone = Arc::clone(&v1_403_srv);
                let v2_206_clone = Arc::clone(&v2_206_srv);
                let v2_ready_clone = Arc::clone(&v2_ready_srv);
                thread::spawn(move || {
                    let mut reader = BufReader::new(stream);
                    let mut lines = Vec::new();
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                            break;
                        }
                        lines.push(line);
                    }
                    if lines.is_empty() {
                        return;
                    }
                    let req_line = &lines[0];
                    let is_v1 = req_line.contains("sig=v1");
                    let is_v2 = req_line.contains("sig=v2");
                    let mut range_val = None;
                    for h in &lines[1..] {
                        let lower = h.to_ascii_lowercase();
                        if let Some(rest) = lower.strip_prefix("range:") {
                            range_val = Some(rest.trim().to_owned());
                        }
                    }
                    let mut out = reader.into_inner();
                    if is_v1 {
                        if !v1_probe_clone.swap(true, Ordering::AcqRel) {
                            let (start, end_inc) = range_val
                                .as_deref()
                                .and_then(|r| parse_http_range_for_test(r, payload_clone.len()))
                                .expect("v1 probe range");
                            let slice = &payload_clone[start..=end_inc];
                            let hdr = format!(
                                "HTTP/1.1 206 Partial Content\r\nETag: \"s3-rotate-etag\"\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {start}-{end_inc}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                payload_clone.len(),
                                slice.len()
                            );
                            let _ = out.write_all(hdr.as_bytes());
                            let head_len = slice.len().saturating_sub(1);
                            let _ = out.write_all(&slice[..head_len]);
                            let _ = out.flush();
                            let (lock, cv) = &*v2_ready_clone;
                            let mut guard = lock.lock().unwrap();
                            let wait_deadline = Instant::now() + Duration::from_secs(3);
                            while !*guard && Instant::now() < wait_deadline {
                                let (next_guard, _) =
                                    cv.wait_timeout(guard, Duration::from_millis(20)).unwrap();
                                guard = next_guard;
                            }
                            drop(guard);
                            let _ = out.write_all(&slice[head_len..]);
                            let _ = out.flush();
                        } else {
                            v1_403_clone.fetch_add(1, Ordering::AcqRel);
                            let _ = out.write_all(
                                b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            );
                            let _ = out.flush();
                        }
                    } else if is_v2 {
                        let hit_idx = v2_206_clone.fetch_add(1, Ordering::AcqRel) + 1;
                        let (start, end_inc) = range_val
                            .as_deref()
                            .and_then(|r| parse_http_range_for_test(r, payload_clone.len()))
                            .expect("v2 range");
                        let slice = &payload_clone[start..=end_inc];
                        let hdr = format!(
                            "HTTP/1.1 206 Partial Content\r\nETag: \"s3-rotate-etag\"\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {start}-{end_inc}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            payload_clone.len(),
                            slice.len()
                        );
                        let _ = out.write_all(hdr.as_bytes());
                        if hit_idx == 1 {
                            let first_chunk = 4096.min(slice.len());
                            let _ = out.write_all(&slice[..first_chunk]);
                            let _ = out.flush();
                            thread::sleep(Duration::from_millis(15));
                            {
                                let (lock, cv) = &*v2_ready_clone;
                                let mut guard = lock.lock().unwrap();
                                *guard = true;
                                cv.notify_all();
                            }
                            thread::sleep(Duration::from_millis(40));
                            let _ = out.write_all(&slice[first_chunk..]);
                            let _ = out.flush();
                        } else {
                            let _ = out.write_all(slice);
                            let _ = out.flush();
                        }
                    }
                });
            }
        });

        let origin_listener = TcpListener::bind("127.0.0.1:0").expect("bind origin");
        origin_listener
            .set_nonblocking(true)
            .expect("nonblocking origin");
        let origin_addr = origin_listener.local_addr().expect("origin addr");
        let origin_hits = Arc::new(AtomicUsize::new(0));
        let origin_stop = Arc::new(AtomicBool::new(false));

        let origin_hits_srv = Arc::clone(&origin_hits);
        let origin_stop_srv = Arc::clone(&origin_stop);
        let origin_server = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !origin_stop_srv.load(Ordering::Acquire) && Instant::now() < deadline {
                let stream = match origin_listener.accept() {
                    Ok((s, _)) => s,
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                        continue;
                    }
                    Err(_) => break,
                };
                let _ = stream.set_nonblocking(false);
                let mut reader = BufReader::new(stream);
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                }
                let hit = origin_hits_srv.fetch_add(1, Ordering::AcqRel) + 1;
                let sig = if hit == 1 { "v1" } else { "v2" };
                let loc = format!("http://{s3_addr}/0.tiff?X-Amz-Signature=deadbeef&sig={sig}");
                let mut out = reader.into_inner();
                let resp = format!(
                    "HTTP/1.1 307 Temporary Redirect\r\nLocation: {loc}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                let _ = out.write_all(resp.as_bytes());
                let _ = out.flush();
            }
        });

        let dir = std::env::temp_dir().join(format!(
            "insar-s3-rotate-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).expect("temp dir");
        let destination = dir.join("rotated.bin");
        let origin_url = format!("http://{origin_addr}/rotated.bin");

        let options = TransferOptions {
            max_attempts: 2,
            backoff: Duration::from_millis(10),
            timeout: Duration::from_secs(5),
            chunk_size: 2048,
            max_accepted_polls: 4,
            accepted_poll_timeout: Duration::from_secs(5),
        };
        let transfer = HttpTransfer::new_with_proxy_policy(options, super::ProxyPolicy::Direct)
            .expect("http transfer")
            .with_per_file_segments(2)
            .with_segment_threshold_bytes(4096)
            .with_min_split_chunk_bytes(2048);
        let request = TransferRequest::new(
            "task-rotate",
            "item-rotate",
            &origin_url,
            destination.clone(),
            Some(total_size as u64),
        )
        .expect("request");
        let asset = ResolvedAsset::new(&origin_url, ResolvedMethod::Get)
            .expect("asset")
            .with_host_policy(
                crate::asset_resolver::ResolvedHostPolicy::EarthdataBurstLoopbackFixture,
            )
            .with_expected_size(Some(total_size as u64));
        let mut session = transfer.resolved_session();

        let result = transfer.download_resolved(
            &request,
            &asset,
            AuthRefreshPolicyId::EarthdataStandardV1,
            &mut session,
            &|| false,
            &|| false,
            &mut |_| {},
        );

        origin_stop.store(true, Ordering::Release);
        s3_stop.store(true, Ordering::Release);
        let _ = origin_server.join();
        let _ = s3_server.join();

        match result {
            ResolvedTransferResult::Finished(res) => {
                assert_eq!(
                    res.outcome,
                    DownloadOutcome::Completed,
                    "failure={:?}",
                    res.failure
                );
                assert_eq!(res.bytes_written, total_size as u64);
            }
            other => panic!("expected Completed, got {other:?}"),
        }
        assert_eq!(
            fs::read(&destination).expect("read output"),
            expected_payload
        );
        assert_eq!(
            v1_expired_403_hits.load(Ordering::Acquire),
            1,
            "expired v1 direct_range_url must be cleared after first 403 so subsequent split segments do not hit 403 again"
        );
        assert_eq!(
            origin_hits.load(Ordering::Acquire),
            2,
            "origin should only be hit twice (initial probe -> v1, single 403 fallback -> v2); subsequent split segment must reuse refreshed v2"
        );
        assert!(
            v2_206_hits.load(Ordering::Acquire) >= 2,
            "refreshed v2 direct_range_url must serve both the fallback segment and the dynamically split tail segment"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pooled_clients_reuse_keep_alive_and_isolate_uncredentialed_cookies() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::atomic::AtomicUsize;

        let transfer = HttpTransfer::new(TransferOptions::default()).expect("transfer");
        let jar_url = Url::parse("http://127.0.0.1/").unwrap();
        transfer
            .cookie_jar
            .add_cookie_str("asf-urs=secret-cookie", &jar_url);

        // Two requests to a loopback server verify:
        // 1) range_client sends the cookie and reuses the pooled client across calls;
        // 2) uncredentialed_client NEVER sends the cookie from the credentialed jar.
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().unwrap();
        let saw_cookie = Arc::new(AtomicUsize::new(0));
        let saw_cookie_srv = Arc::clone(&saw_cookie);
        let handle = thread::spawn(move || {
            for _ in 0..3 {
                let (mut stream, _) = listener.accept().expect("accept");
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
                if req.contains("asf-urs=secret-cookie") {
                    saw_cookie_srv.fetch_add(1, Ordering::Relaxed);
                }
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                );
            }
        });

        let url = format!("http://{addr}/object");
        let r1 = transfer.range_client().get(&url).send().expect("range req");
        assert_eq!(r1.status(), reqwest::StatusCode::OK);
        let r2 = transfer
            .uncredentialed_client()
            .ok()
            .expect("uncredentialed client")
            .get(&url)
            .send()
            .expect("uncred req 1");
        assert_eq!(r2.status(), reqwest::StatusCode::OK);
        let r3 = transfer
            .uncredentialed_client()
            .ok()
            .expect("uncredentialed client")
            .get(&url)
            .send()
            .expect("uncred req 2");
        assert_eq!(r3.status(), reqwest::StatusCode::OK);
        handle.join().expect("server thread");

        assert_eq!(
            saw_cookie.load(Ordering::Relaxed),
            1,
            "only the credentialed range_client may send cookies; uncredentialed_client must stay isolated"
        );
    }

    #[test]
    fn uncredentialed_client_fails_closed_instead_of_falling_back_to_credentialed_pool() {
        let transfer = HttpTransfer::new(TransferOptions::default()).expect("transfer");
        let jar_url = Url::parse("http://127.0.0.1/").unwrap();
        transfer
            .cookie_jar
            .add_cookie_str("asf-urs=must-never-leak", &jar_url);

        // Trigger a builder error by configuring an invalid proxy URL.
        let Err(err) = transfer.try_build_uncredentialed_client_with(|builder| {
            builder
                .proxy(reqwest::Proxy::all("://not-a-valid-proxy")?)
                .build()
        }) else {
            panic!("builder failure must fail closed");
        };
        assert!(err.retryable);
        assert!(
            err.failure.reason_zh.contains("无凭证"),
            "unexpected failure reason: {}",
            err.failure.reason_zh
        );
        let clients = transfer.clients.read().unwrap();
        assert!(
            clients.uncredentialed_client.get().is_none(),
            "failed build must never cache the credentialed fallback client"
        );
    }

    #[test]
    fn legacy_download_authenticated_uses_uncredentialed_client_on_cross_origin_redirect() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let target_listener = TcpListener::bind("127.0.0.1:0").expect("bind target");
        let target_addr = target_listener.local_addr().unwrap();
        let origin_listener = TcpListener::bind("127.0.0.1:0").expect("bind origin");
        let origin_addr = origin_listener.local_addr().unwrap();
        assert_ne!(origin_addr.port(), target_addr.port());

        let saw_auth_on_target = Arc::new(AtomicBool::new(false));
        let saw_cookie_on_target = Arc::new(AtomicBool::new(false));
        let auth_flag = Arc::clone(&saw_auth_on_target);
        let cookie_flag = Arc::clone(&saw_cookie_on_target);

        let target_thread = thread::spawn(move || {
            let (mut stream, _) = target_listener.accept().expect("accept target");
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
            if req.contains("\r\nauthorization:") {
                auth_flag.store(true, Ordering::Release);
            }
            if req.contains("asf-urs=legacy-secret") {
                cookie_flag.store(true, Ordering::Release);
            }
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\ndata",
            );
        });
        let origin_thread = thread::spawn(move || {
            let (mut stream, _) = origin_listener.accept().expect("accept origin");
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let resp = format!(
                "HTTP/1.1 307 Temporary Redirect\r\nLocation: http://{target_addr}/signed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            let _ = stream.write_all(resp.as_bytes());
        });

        let dir = tempfile::tempdir().expect("tempdir");
        let destination = dir.path().join("legacy.bin");
        let origin_url = format!("http://{origin_addr}/start");
        let transfer = HttpTransfer::new(TransferOptions::default()).expect("transfer");
        transfer
            .cookie_jar
            .add_cookie_str("asf-urs=legacy-secret", &Url::parse(&origin_url).unwrap());
        let request =
            TransferRequest::new("t-leg", "i-leg", &origin_url, destination.clone(), Some(4))
                .expect("request");
        let auth = crate::TransferAuth::bearer("tok-secret").expect("auth");
        let result =
            transfer.download_authenticated(&request, &auth, &|| false, &|| false, &mut |_| {});

        origin_thread.join().expect("origin");
        target_thread.join().expect("target");
        assert_eq!(result.outcome, DownloadOutcome::Completed);
        assert_eq!(fs::read(&destination).expect("read"), b"data");
        assert!(!saw_auth_on_target.load(Ordering::Acquire));
        assert!(!saw_cookie_on_target.load(Ordering::Acquire));
    }

    #[test]
    fn transport_error_window_rebuilds_only_after_three_consecutive_connect_or_timeout_errors() {
        let transfer = HttpTransfer::new_with_proxy_policy(
            TransferOptions {
                max_attempts: 1,
                backoff: Duration::ZERO,
                timeout: Duration::from_secs(2),
                ..TransferOptions::default()
            },
            super::ProxyPolicy::Direct,
        )
        .unwrap();

        let _ = transfer.range_client();
        assert!(transfer
            .clients
            .read()
            .unwrap()
            .range_client
            .get()
            .is_some());

        // Body read errors must NEVER wipe healthy connection pools.
        for _ in 0..5 {
            transfer.record_transport_error_and_maybe_rebuild(false);
        }
        assert!(
            transfer
                .clients
                .read()
                .unwrap()
                .range_client
                .get()
                .is_some(),
            "body errors must not wipe pool"
        );

        // 1 or 2 consecutive connect/timeout errors must NOT rebuild.
        transfer.record_transport_error_and_maybe_rebuild(true);
        transfer.record_transport_error_and_maybe_rebuild(true);
        assert!(
            transfer
                .clients
                .read()
                .unwrap()
                .range_client
                .get()
                .is_some(),
            "below threshold must not wipe pool"
        );

        // A single success resets the consecutive error window.
        transfer.record_transport_success();
        transfer.record_transport_error_and_maybe_rebuild(true);
        transfer.record_transport_error_and_maybe_rebuild(true);
        assert!(
            transfer
                .clients
                .read()
                .unwrap()
                .range_client
                .get()
                .is_some(),
            "reset after success must keep pool"
        );

        // The 3rd consecutive connect/timeout error within 3s triggers a rebuild.
        transfer.record_transport_error_and_maybe_rebuild(true);
        assert!(
            transfer
                .clients
                .read()
                .unwrap()
                .range_client
                .get()
                .is_none(),
            "3 consecutive connect/timeout errors must rebuild pool"
        );
    }

    #[cfg(feature = "nisar-subset-production")]
    #[test]
    fn bench_nisar_v2_science_high_rtt_ab() {
        use super::{ProxyPolicy, SecretString, SharedDirectRangeUrl, StatusCode};
        use std::sync::atomic::AtomicU64;

        fn spawn_redirect_hop(
            delay: Duration,
            target_url_fn: impl Fn(usize) -> String + Send + Sync + 'static,
            hits: Arc<AtomicU64>,
            stop: Arc<AtomicBool>,
        ) -> (std::net::SocketAddr, thread::JoinHandle<()>) {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let addr = listener.local_addr().unwrap();
            let handle = thread::spawn(move || {
                let mut threads = Vec::new();
                while !stop.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let idx = hits.fetch_add(1, Ordering::AcqRel) as usize;
                            let location = target_url_fn(idx);
                            threads.push(thread::spawn(move || {
                                let mut stream = stream;
                                let _ = stream.set_nonblocking(false);
                                let _ = stream.set_nodelay(true);
                                let mut reader = BufReader::new(stream.try_clone().unwrap());
                                loop {
                                    let mut line = String::new();
                                    if reader.read_line(&mut line).unwrap_or(0) == 0
                                        || line == "\r\n"
                                    {
                                        break;
                                    }
                                }
                                thread::sleep(delay);
                                let _ = write!(
                                    stream,
                                    "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                                );
                                let _ = stream.flush();
                            }));
                        }
                        Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(2));
                        }
                        Err(_) => break,
                    }
                }
                for t in threads {
                    let _ = t.join();
                }
            });
            (addr, handle)
        }

        let payload_len = 64_u64 * 1024;
        let total_requests = 24_usize;
        let s3_rtt = Duration::from_millis(60);
        let hop_delay = Duration::from_millis(30);

        let stop = Arc::new(AtomicBool::new(false));
        let s3_hits = Arc::new(AtomicU64::new(0));
        let s3_auth_leaks = Arc::new(AtomicU64::new(0));
        let s3_cookie_leaks = Arc::new(AtomicU64::new(0));
        let s3_inject_403_at = Arc::new(AtomicU64::new(u64::MAX));
        let s3_injected_403 = Arc::new(AtomicBool::new(false));
        let s3_inject_429 = Arc::new(AtomicBool::new(false));
        let s3_body = Arc::new(vec![0x5a_u8; payload_len as usize]);

        let s3_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        s3_listener.set_nonblocking(true).unwrap();
        let s3_addr = s3_listener.local_addr().unwrap();
        let s3_stop = Arc::clone(&stop);
        let s3_hits_t = Arc::clone(&s3_hits);
        let s3_auth_t = Arc::clone(&s3_auth_leaks);
        let s3_cookie_t = Arc::clone(&s3_cookie_leaks);
        let s3_403_at_t = Arc::clone(&s3_inject_403_at);
        let s3_403_done_t = Arc::clone(&s3_injected_403);
        let s3_429_t = Arc::clone(&s3_inject_429);
        let s3_body_t = Arc::clone(&s3_body);
        let s3_thread = thread::spawn(move || {
            let mut threads = Vec::new();
            while !s3_stop.load(Ordering::Acquire) {
                match s3_listener.accept() {
                    Ok((stream, _)) => {
                        let hits = Arc::clone(&s3_hits_t);
                        let auth_leaks = Arc::clone(&s3_auth_t);
                        let cookie_leaks = Arc::clone(&s3_cookie_t);
                        let inject_403_at = Arc::clone(&s3_403_at_t);
                        let injected_403 = Arc::clone(&s3_403_done_t);
                        let inject_429 = Arc::clone(&s3_429_t);
                        let body = Arc::clone(&s3_body_t);
                        threads.push(thread::spawn(move || {
                            let mut stream = stream;
                            let _ = stream.set_nonblocking(false);
                            let _ = stream.set_nodelay(true);
                            let mut reader = BufReader::new(stream.try_clone().unwrap());
                            let mut req_line = String::new();
                            let _ = reader.read_line(&mut req_line);
                            let is_v1 = req_line.contains("/s3/presigned ");
                            loop {
                                let mut line = String::new();
                                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                                    break;
                                }
                                let lower = line.to_ascii_lowercase();
                                if lower.starts_with("authorization:") {
                                    auth_leaks.fetch_add(1, Ordering::Relaxed);
                                }
                                if lower.starts_with("cookie:") {
                                    cookie_leaks.fetch_add(1, Ordering::Relaxed);
                                }
                            }
                            let hit = hits.fetch_add(1, Ordering::AcqRel);
                            if inject_429.swap(false, Ordering::AcqRel) {
                                let _ = write!(
                                    stream,
                                    "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                                );
                                let _ = stream.flush();
                                return;
                            }
                            let threshold = inject_403_at.load(Ordering::Acquire);
                            if is_v1
                                && hit >= threshold
                                && !injected_403.swap(true, Ordering::AcqRel)
                            {
                                let _ = write!(
                                    stream,
                                    "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                                );
                                let _ = stream.flush();
                                return;
                            }
                            thread::sleep(s3_rtt);
                            let end = body.len() - 1;
                            let total = body.len();
                            let header = format!(
                                "HTTP/1.1 206 Partial Content\r\nETag: \"v2-bench\"\r\nContent-Range: bytes 0-{end}/{total}\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
                            );
                            let _ = stream.write_all(header.as_bytes());
                            let _ = stream.write_all(&body);
                            let _ = stream.flush();
                        }));
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
            for t in threads {
                let _ = t.join();
            }
        });

        let urs_hits = Arc::new(AtomicU64::new(0));
        let (urs_addr, urs_thread) = spawn_redirect_hop(
            hop_delay,
            move |idx| {
                if idx == 0 {
                    format!("http://{s3_addr}/s3/presigned")
                } else {
                    format!("http://{s3_addr}/s3/presigned-v2")
                }
            },
            Arc::clone(&urs_hits),
            Arc::clone(&stop),
        );
        let asf_hits = Arc::new(AtomicU64::new(0));
        let (asf_addr, asf_thread) = spawn_redirect_hop(
            hop_delay,
            move |_| format!("http://{urs_addr}/urs/auth"),
            Arc::clone(&asf_hits),
            Arc::clone(&stop),
        );

        let asf_url = format!("http://{asf_addr}/asf/granule.h5");
        let transfer = Arc::new(
            HttpTransfer::new_with_proxy_policy(
                TransferOptions {
                    max_attempts: 1,
                    backoff: Duration::ZERO,
                    timeout: Duration::from_secs(10),
                    ..TransferOptions::default()
                },
                ProxyPolicy::Direct,
            )
            .unwrap(),
        );
        transfer
            .cookie_jar
            .add_cookie_str("asf-urs=top-secret-cookie", &Url::parse(&asf_url).unwrap());
        let asset = Arc::new(
            ResolvedAsset::new(&asf_url, ResolvedMethod::Get)
                .unwrap()
                .with_expected_size(Some(payload_len))
                .with_host_policy(ResolvedHostPolicy::LoopbackFixture),
        );
        let bearer = SecretString::new("secret-earthdata-bearer".to_owned());

        // Baseline A: serial, no SharedDirectRangeUrl (every request pays 302 chain + S3 RTT).
        let serial_start = Instant::now();
        for _ in 0..total_requests {
            let outcome = transfer.send_resolved_exact_range_once_with_request_gate_and_bearer(
                &asset,
                0,
                payload_len,
                "\"v2-bench\"",
                Some(&bearer),
                &|| false,
                &|| true,
            );
            match outcome {
                ExactRangeSendOutcome::Response { mut response, .. } => {
                    assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
                    let mut buf = Vec::new();
                    response.read_to_end(&mut buf).unwrap();
                    assert_eq!(buf.len() as u64, payload_len);
                }
                other => panic!("serial baseline failed: {}", outcome_kind(&other)),
            }
        }
        let serial_elapsed = serial_start.elapsed();
        let serial_asf_hits = asf_hits.load(Ordering::Acquire);
        assert_eq!(serial_asf_hits, total_requests as u64);

        // Reset counters and run Optimized B: 8 workers + SharedDirectRangeUrl + mid-transfer 403 re-sign.
        asf_hits.store(0, Ordering::Release);
        urs_hits.store(0, Ordering::Release);
        s3_hits.store(0, Ordering::Release);
        s3_inject_403_at.store(10, Ordering::Release);
        s3_injected_403.store(false, Ordering::Release);
        let shared_direct = Arc::new(SharedDirectRangeUrl::new(asset.effective_url().clone()));

        let opt_start = Instant::now();
        let remaining = std::sync::atomic::AtomicUsize::new(total_requests);
        let in_flight = std::sync::atomic::AtomicUsize::new(0);
        let max_in_flight = std::sync::atomic::AtomicUsize::new(0);
        thread::scope(|scope| {
            let mut handles = Vec::new();
            for _ in 0..8 {
                let transfer_ref = &transfer;
                let asset_ref = &asset;
                let shared_ref = &shared_direct;
                let bearer_ref = &bearer;
                let rem_ref = &remaining;
                let in_flight_ref = &in_flight;
                let max_in_flight_ref = &max_in_flight;
                handles.push(scope.spawn(move || loop {
                    let mut cur_rem = rem_ref.load(Ordering::Acquire);
                    let claimed = loop {
                        if cur_rem == 0 {
                            break false;
                        }
                        match rem_ref.compare_exchange_weak(
                            cur_rem,
                            cur_rem - 1,
                            Ordering::AcqRel,
                            Ordering::Acquire,
                        ) {
                            Ok(_) => break true,
                            Err(actual) => cur_rem = actual,
                        }
                    };
                    if !claimed {
                        break;
                    }
                    let cur = in_flight_ref.fetch_add(1, Ordering::AcqRel) + 1;
                    let mut m = max_in_flight_ref.load(Ordering::Relaxed);
                    while cur > m {
                        match max_in_flight_ref.compare_exchange_weak(
                            m,
                            cur,
                            Ordering::Relaxed,
                            Ordering::Relaxed,
                        ) {
                            Ok(_) => break,
                            Err(actual) => m = actual,
                        }
                    }
                    let outcome = transfer_ref
                        .send_resolved_exact_range_once_with_request_gate_bearer_and_direct_url(
                            asset_ref,
                            0,
                            payload_len,
                            "\"v2-bench\"",
                            Some(bearer_ref),
                            &|| false,
                            &|| true,
                            Some(shared_ref),
                        );
                    in_flight_ref.fetch_sub(1, Ordering::AcqRel);
                    match outcome {
                        ExactRangeSendOutcome::Response { mut response, .. } => {
                            assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
                            let mut buf = Vec::new();
                            response.read_to_end(&mut buf).unwrap();
                            assert_eq!(buf.len() as u64, payload_len);
                        }
                        other => panic!("optimized request failed: {}", outcome_kind(&other)),
                    }
                }));
            }
            for h in handles {
                h.join().unwrap();
            }
        });
        let opt_elapsed = opt_start.elapsed();
        let opt_asf_hits = asf_hits.load(Ordering::Acquire);

        // Verify 429 Retry-After header parsing without pool wipeout.
        let _ = transfer.range_client();
        s3_inject_429.store(true, Ordering::Release);
        match transfer.send_resolved_exact_range_once_with_request_gate_bearer_and_direct_url(
            &asset,
            0,
            payload_len,
            "\"v2-bench\"",
            Some(&bearer),
            &|| false,
            &|| true,
            Some(&shared_direct),
        ) {
            ExactRangeSendOutcome::RetryableExhausted { diagnostic, .. } => {
                assert_eq!(diagnostic.http_status, Some(429));
                assert_eq!(diagnostic.retry_after, Some(Duration::from_secs(1)));
            }
            other => panic!(
                "expected 429 RetryableExhausted, got {}",
                outcome_kind(&other)
            ),
        }
        assert!(
            transfer
                .clients
                .read()
                .unwrap()
                .range_client
                .get()
                .is_some(),
            "single 429 must not wipe healthy connection pool"
        );

        stop.store(true, Ordering::Release);
        let _ = asf_thread.join();
        let _ = urs_thread.join();
        let _ = s3_thread.join();

        let speedup = serial_elapsed.as_secs_f64() / opt_elapsed.as_secs_f64().max(0.001);
        eprintln!(
            "item187_high_rtt_ab serial_ms={} opt_ms={} speedup={speedup:.2}x serial_asf_redirects={serial_asf_hits} opt_asf_redirects={opt_asf_hits} direct_hits={} resigns={}",
            serial_elapsed.as_millis(),
            opt_elapsed.as_millis(),
            shared_direct.direct_url_hits(),
            shared_direct.resign_count(),
        );
        assert_eq!(
            s3_auth_leaks.load(Ordering::Acquire),
            0,
            "Authorization header leaked to S3 presigned URL"
        );
        assert_eq!(
            s3_cookie_leaks.load(Ordering::Acquire),
            0,
            "Cookie header leaked to S3 presigned URL"
        );
        assert!(
            opt_asf_hits <= 2,
            "expected <= 2 single-flight 302 chains (initial + 1 re-sign), got {opt_asf_hits}"
        );
        assert_eq!(shared_direct.resign_count(), 1);
        assert!(shared_direct.direct_url_hits() >= (total_requests as u64).saturating_sub(2));
        assert!(
            max_in_flight.load(Ordering::Acquire) > 1,
            "expected concurrent direct S3 requests (> 1 in flight)"
        );
        assert!(
            opt_elapsed < serial_elapsed,
            "expected optimized run faster than serial baseline (serial={serial_elapsed:?}, opt={opt_elapsed:?}, speedup={speedup:.2}x)"
        );
    }

    #[test]
    fn jwt_bearer_switch_misses_presigned_cache_in_download_resolved() {
        use super::{ExpectedChecksum, PresignedUrlCache, ResolvedTransferSession, SystemTime};
        use sha2::Digest;
        use std::sync::atomic::AtomicUsize;

        let sha_hex = |bytes: &[u8]| {
            let mut hasher = sha2::Sha256::new();
            hasher.update(bytes);
            let digest = hasher.finalize();
            let mut out = String::with_capacity(digest.len() * 2);
            for b in digest {
                let _ = std::fmt::Write::write_fmt(&mut out, format_args!("{b:02x}"));
            }
            out
        };
        let read_head = |stream: &mut std::net::TcpStream| {
            let mut buf = Vec::new();
            let mut chunk = [0_u8; 1024];
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            loop {
                match stream.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => {
                        buf.extend_from_slice(&chunk[..n]);
                        if buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.len() > 16 * 1024 {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            String::from_utf8_lossy(&buf).into_owned()
        };
        let dir = std::env::temp_dir().join(format!(
            "insar-jwt-presigned-isolation-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let payload = Arc::new(vec![0x5a_u8; 256 * 1024]);
        let expected_sha = sha_hex(&payload);

        let cdn_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        cdn_listener.set_nonblocking(true).unwrap();
        let cdn_addr = cdn_listener.local_addr().unwrap();
        let cdn_stop = Arc::new(AtomicBool::new(false));
        let cdn_stop_bg = Arc::clone(&cdn_stop);
        let cdn_data = Arc::clone(&payload);
        let cdn_srv = thread::spawn(move || {
            while !cdn_stop_bg.load(Ordering::Relaxed) {
                match cdn_listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let req = read_head(&mut stream);
                        if req.is_empty() {
                            continue;
                        }
                        let total = cdn_data.len();
                        let range = req.lines().find_map(|line| {
                            let val = line
                                .split_once(':')
                                .filter(|(k, _)| k.eq_ignore_ascii_case("range"))?
                                .1
                                .trim();
                            let spec = val.strip_prefix("bytes=")?;
                            let (s, e) = spec.split_once('-')?;
                            let start = s.parse::<usize>().ok()?;
                            let end = if e.is_empty() {
                                total - 1
                            } else {
                                e.parse::<usize>().ok()?.min(total - 1)
                            };
                            Some((start, end))
                        });
                        if let Some((s, e)) = range {
                            let slice = &cdn_data[s..=e];
                            let hdr = format!(
                                "HTTP/1.1 206 Partial Content\r\nETag: \"jwt-v1\"\r\nContent-Range: bytes {s}-{e}/{total}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                slice.len()
                            );
                            let _ = stream.write_all(hdr.as_bytes());
                            let _ = stream.write_all(slice);
                        } else {
                            let hdr = format!(
                                "HTTP/1.1 200 OK\r\nETag: \"jwt-v1\"\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
                            );
                            let _ = stream.write_all(hdr.as_bytes());
                            let _ = stream.write_all(&cdn_data);
                        }
                        let _ = stream.flush();
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });

        let origin_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        origin_listener.set_nonblocking(true).unwrap();
        let origin_addr = origin_listener.local_addr().unwrap();
        let origin_stop = Arc::new(AtomicBool::new(false));
        let origin_stop_bg = Arc::clone(&origin_stop);
        let origin_hits = Arc::new(AtomicUsize::new(0));
        let origin_hits_bg = Arc::clone(&origin_hits);
        let origin_srv = thread::spawn(move || {
            while !origin_stop_bg.load(Ordering::Relaxed) {
                match origin_listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let req = read_head(&mut stream);
                        if req.is_empty() {
                            continue;
                        }
                        origin_hits_bg.fetch_add(1, Ordering::SeqCst);
                        let resp = format!(
                            "HTTP/1.1 307 Temporary Redirect\r\nLocation: http://{cdn_addr}/scene.h5?Expires=4102444800\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        );
                        let _ = stream.write_all(resp.as_bytes());
                        let _ = stream.flush();
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });

        let origin_url = format!("http://{origin_addr}/scene.h5");
        let engine = HttpTransfer::new_without_system_proxy(TransferOptions {
            max_attempts: 1,
            backoff: Duration::ZERO,
            timeout: Duration::from_secs(5),
            chunk_size: 32 * 1024,
            ..TransferOptions::default()
        })
        .unwrap()
        .with_per_file_segments(2)
        .with_segment_threshold_bytes(64 * 1024)
        .with_presigned_cache(Arc::new(PresignedUrlCache::new()))
        .with_ssd_staging(false, false, None);

        let run = |label: &str, token: Option<&str>| {
            let dest = dir.join(format!("{label}.h5"));
            let mut asset = ResolvedAsset::new(&origin_url, ResolvedMethod::Get)
                .unwrap()
                .with_expected_size(Some(payload.len() as u64));
            if let Some(tok) = token {
                asset.set_bearer_authorization_for_test(tok).unwrap();
            }
            let req = TransferRequest::new(
                "t-jwt",
                format!("i-{label}"),
                &origin_url,
                dest.clone(),
                Some(payload.len() as u64),
            )
            .unwrap()
            .with_checksum(Some(
                ExpectedChecksum::new("sha256", &expected_sha).unwrap(),
            ));
            let mut session = ResolvedTransferSession::new(1).unwrap();
            let res = engine.download_resolved(
                &req,
                &asset,
                AuthRefreshPolicyId::EarthdataStandardV1,
                &mut session,
                &|| false,
                &|| false,
                &mut |_| {},
            );
            match res {
                ResolvedTransferResult::Finished(r) => {
                    assert_eq!(
                        r.outcome,
                        DownloadOutcome::Completed,
                        "{label}: {:?}",
                        r.failure
                    );
                }
                ResolvedTransferResult::AuthRejected(rej) => {
                    panic!("{label}: unexpected auth rejection {rej:?}");
                }
            }
            assert_eq!(sha_hex(&fs::read(&dest).unwrap()), expected_sha);
        };

        run("jwt_a", Some("jwt-account-a"));
        assert_eq!(origin_hits.load(Ordering::SeqCst), 1);

        // Switching JWT Bearer Token A -> Token B MUST miss the presigned cache.
        run("jwt_b", Some("jwt-account-b"));
        assert_eq!(origin_hits.load(Ordering::SeqCst), 2);

        // Same JWT Bearer Token B MUST reuse the cached presigned URL.
        run("jwt_b_repeat", Some("jwt-account-b"));
        assert_eq!(origin_hits.load(Ordering::SeqCst), 2);

        // Logging out (no token) MUST miss the presigned cache.
        run("logged_out", None);
        assert_eq!(origin_hits.load(Ordering::SeqCst), 3);

        origin_stop.store(true, Ordering::Relaxed);
        cdn_stop.store(true, Ordering::Relaxed);
        let _ = origin_srv.join();
        let _ = cdn_srv.join();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn transient_dns_timeout_is_retryable_and_ssrf_and_proxy_errors_are_truthful() {
        use crate::redirect_policy::SsrfPinnedDnsResolver;
        use insar_core::{ManualProxy, ProxyPolicy};
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::atomic::AtomicUsize;

        let dir = tempfile::tempdir().unwrap();

        // 1. Transient DNS timeout -> retryable DL005 with truthful DNS diagnostic, retries max_attempts.
        let dns_calls = Arc::new(AtomicUsize::new(0));
        let dns_calls_cl = Arc::clone(&dns_calls);
        let timeout_resolver = Arc::new(SsrfPinnedDnsResolver::with_resolver(Arc::new(
            move |_, _, _| {
                dns_calls_cl.fetch_add(1, Ordering::SeqCst);
                Err("dns lookup timed out".to_owned())
            },
        )));
        let transfer = HttpTransfer::new_with_proxy_policy(
            TransferOptions {
                max_attempts: 2,
                backoff: Duration::from_millis(1),
                timeout: Duration::from_secs(3),
                ..TransferOptions::default()
            },
            ProxyPolicy::Direct,
        )
        .unwrap()
        .with_dns_resolver_for_test(timeout_resolver);
        let req = TransferRequest::new(
            "t-dns",
            "i-dns",
            "https://cumulus.asf.earthdatacloud.nasa.gov/scene.h5",
            dir.path().join("dns_timeout.h5"),
            None,
        )
        .unwrap();
        let res = transfer.download(&req, &|| false, &|| false, &mut |_| {});
        assert_eq!(res.outcome, DownloadOutcome::Failed);
        assert_eq!(res.attempt_count, 2, "transient DNS timeout must retry");
        assert_eq!(dns_calls.load(Ordering::SeqCst), 2);
        let failure = res.failure.expect("failure expected");
        assert_eq!(failure.code, "DL005");
        assert!(failure.retryable, "transient DNS timeout must be retryable");
        assert!(
            failure.reason_zh.contains("network_cause=dns"),
            "diagnostic must report DNS cause: {}",
            failure.reason_zh
        );
        assert!(
            !failure.reason_zh.contains("重定向目标主机"),
            "must never report fake redirect rejection: {}",
            failure.reason_zh
        );

        // 2. Non-public IP rejection -> fail-closed DL005 (retryable=false) with truthful SSRF diagnostic.
        let ssrf_calls = Arc::new(AtomicUsize::new(0));
        let ssrf_calls_cl = Arc::clone(&ssrf_calls);
        let ssrf_resolver = Arc::new(SsrfPinnedDnsResolver::with_resolver(Arc::new(
            move |_, _, _| {
                ssrf_calls_cl.fetch_add(1, Ordering::SeqCst);
                Ok(vec!["10.0.0.5:443".parse().unwrap()])
            },
        )));
        let transfer_ssrf = HttpTransfer::new_with_proxy_policy(
            TransferOptions {
                max_attempts: 3,
                backoff: Duration::from_millis(1),
                timeout: Duration::from_secs(3),
                ..TransferOptions::default()
            },
            ProxyPolicy::Direct,
        )
        .unwrap()
        .with_dns_resolver_for_test(ssrf_resolver);
        let req_ssrf = TransferRequest::new(
            "t-ssrf",
            "i-ssrf",
            "https://cumulus.asf.earthdatacloud.nasa.gov/ssrf.h5",
            dir.path().join("ssrf.h5"),
            None,
        )
        .unwrap();
        let res_ssrf = transfer_ssrf.download(&req_ssrf, &|| false, &|| false, &mut |_| {});
        assert_eq!(res_ssrf.outcome, DownloadOutcome::Failed);
        assert_eq!(
            res_ssrf.attempt_count, 1,
            "SSRF must fail closed on attempt 1"
        );
        assert_eq!(ssrf_calls.load(Ordering::SeqCst), 1);
        let ssrf_fail = res_ssrf.failure.expect("ssrf failure");
        assert_eq!(ssrf_fail.code, "DL005");
        assert!(!ssrf_fail.retryable);
        assert!(
            ssrf_fail.reason_zh.contains("非公网"),
            "must report non-public IP: {}",
            ssrf_fail.reason_zh
        );
        assert!(!ssrf_fail.reason_zh.contains("重定向目标主机"));

        // 3. Active ManualProxy delegates resolution when local DNS fails transiently.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let proxy_port = listener.local_addr().unwrap().port();
        let seen_connect = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen_bg = Arc::clone(&seen_connect);
        let proxy_thread = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(3);
            let stream = loop {
                match listener.accept() {
                    Ok((s, _)) => break Some(s),
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        if Instant::now() >= deadline {
                            break None;
                        }
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break None,
                }
            };
            if let Some(mut stream) = stream {
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                let mut buf = [0u8; 2048];
                if let Ok(n) = stream.read(&mut buf) {
                    if let Some(first) = String::from_utf8_lossy(&buf[..n]).lines().next() {
                        seen_bg.lock().unwrap().push(first.to_owned());
                    }
                }
                let _ = stream.write_all(
                    b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
            }
        });
        let failing_local_dns = Arc::new(SsrfPinnedDnsResolver::with_resolver(Arc::new(
            move |_, _, _| Err("dns lookup timed out".to_owned()),
        )));
        let transfer_proxy_dns = HttpTransfer::new_with_proxy_policy(
            TransferOptions {
                max_attempts: 1,
                timeout: Duration::from_secs(3),
                ..TransferOptions::default()
            },
            ProxyPolicy::Manual(ManualProxy::new("127.0.0.1", proxy_port).unwrap()),
        )
        .unwrap()
        .with_dns_resolver_for_test(failing_local_dns);
        let req_proxy = TransferRequest::new(
            "t-pdns",
            "i-pdns",
            "https://cumulus.asf.earthdatacloud.nasa.gov/via-proxy.h5",
            dir.path().join("via_proxy.h5"),
            None,
        )
        .unwrap();
        let _ = transfer_proxy_dns.download(&req_proxy, &|| false, &|| false, &mut |_| {});
        let _ = proxy_thread.join();
        let recorded = seen_connect.lock().unwrap().clone();
        assert_eq!(
            recorded.len(),
            1,
            "active HTTP proxy should receive CONNECT when local DNS fails transiently"
        );
        assert!(
            recorded[0].starts_with("CONNECT cumulus.asf.earthdatacloud.nasa.gov:443 "),
            "unexpected CONNECT line: {}",
            recorded[0]
        );

        // 4. Validated https:// manual proxy is accepted (never fails with SSRF_REJECTED_UNPINNABLE_PROXY_SCHEME)
        //    and reaches the proxy listener cleanly.
        let https_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        https_listener.set_nonblocking(true).unwrap();
        let https_proxy_port = https_listener.local_addr().unwrap().port();
        let https_accepted = Arc::new(AtomicUsize::new(0));
        let https_accepted_bg = Arc::clone(&https_accepted);
        let https_proxy_thread = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                match https_listener.accept() {
                    Ok((stream, _)) => {
                        https_accepted_bg.fetch_add(1, Ordering::SeqCst);
                        drop(stream);
                        break;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        if Instant::now() >= deadline {
                            break;
                        }
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });
        let public_dns = Arc::new(SsrfPinnedDnsResolver::with_resolver(Arc::new(
            move |_, _, _| Ok(vec!["93.184.216.34:443".parse().unwrap()]),
        )));
        let https_proxy =
            ManualProxy::from_url(&format!("https://127.0.0.1:{https_proxy_port}")).unwrap();
        let transfer_https_proxy = HttpTransfer::new_with_proxy_policy(
            TransferOptions {
                max_attempts: 1,
                timeout: Duration::from_secs(3),
                ..TransferOptions::default()
            },
            ProxyPolicy::Manual(https_proxy),
        )
        .unwrap()
        .with_dns_resolver_for_test(public_dns);
        let req_hp = TransferRequest::new(
            "t-hp",
            "i-hp",
            "https://cumulus.asf.earthdatacloud.nasa.gov/https-proxy.h5",
            dir.path().join("https_proxy.h5"),
            None,
        )
        .unwrap();
        let res_hp = transfer_https_proxy.download(&req_hp, &|| false, &|| false, &mut |_| {});
        let _ = https_proxy_thread.join();
        assert_eq!(res_hp.outcome, DownloadOutcome::Failed);
        assert_eq!(
            https_accepted.load(Ordering::SeqCst),
            1,
            "validated https:// proxy must be dialed instead of failing with unpinnable_proxy_scheme"
        );
        let hp_fail = res_hp.failure.expect("transport failure expected");
        assert_eq!(hp_fail.code, "DL005");
        assert!(hp_fail.retryable);
        assert!(!hp_fail.reason_zh.contains("unpinnable_proxy_scheme"));
        assert!(!hp_fail.reason_zh.contains("重定向目标主机"));

        // 5. Metadata proxy (169.254.169.254) fails closed as forbidden_proxy_ip even when local DNS
        //    fails transiently (never masked as redirect_rejected same_url=true).
        let meta_timeout_resolver = Arc::new(SsrfPinnedDnsResolver::with_resolver(Arc::new(
            move |_, _, _| Err("dns lookup timed out".to_owned()),
        )));
        let transfer_meta = HttpTransfer::new_with_proxy_policy(
            TransferOptions {
                max_attempts: 2,
                backoff: Duration::from_millis(1),
                timeout: Duration::from_secs(3),
                ..TransferOptions::default()
            },
            ProxyPolicy::Manual(ManualProxy::new("169.254.169.254", 80).unwrap()),
        )
        .unwrap()
        .with_dns_resolver_for_test(meta_timeout_resolver);
        let req_meta = TransferRequest::new(
            "t-meta",
            "i-meta",
            "https://cumulus.asf.earthdatacloud.nasa.gov/meta.h5",
            dir.path().join("meta.h5"),
            None,
        )
        .unwrap();
        let res_meta = transfer_meta.download(&req_meta, &|| false, &|| false, &mut |_| {});
        assert_eq!(res_meta.outcome, DownloadOutcome::Failed);
        assert_eq!(res_meta.attempt_count, 1);
        let meta_fail = res_meta.failure.expect("metadata proxy failure");
        assert_eq!(meta_fail.code, "DL005");
        assert!(!meta_fail.retryable);
        assert!(meta_fail.reason_zh.contains("forbidden_proxy_ip"));
        assert!(!meta_fail.reason_zh.contains("重定向目标主机"));
    }

    #[test]
    fn pr276_proxy_scheme_delegation_and_redirect_rejection_reasons() {
        use crate::redirect_policy::SsrfDnsError;
        use insar_core::ProxyPolicy;
        use std::io::Read;
        use std::net::TcpListener;

        let transfer = HttpTransfer::new_with_proxy_policy(
            TransferOptions {
                max_attempts: 1,
                timeout: Duration::from_secs(3),
                ..TransferOptions::default()
            },
            ProxyPolicy::Direct,
        )
        .unwrap();
        let target = Url::parse("https://datapool.asf.alaska.edu/SLC/SA/scene.zip").unwrap();
        let pinned_public = vec!["93.184.216.34:443".parse().unwrap()];

        // 1. socks5:// (local DNS) must NOT bypass transient target DNS failure.
        let socks5_err = transfer
            .prepare_proxy_hop_dispatch(
                ProxyPolicy::System,
                Some("socks5://127.0.0.1:1080"),
                &target,
                false,
                Err(SsrfDnsError::Timeout("dns lookup timed out".to_owned())),
            )
            .err()
            .expect("socks5 local-DNS proxy must not delegate target DNS");
        assert!(socks5_err.retryable);
        assert!(socks5_err.failure.reason_zh.contains("network_cause=dns"));

        // 2. socks5h:// (remote DNS), http://, and https:// validated proxies DO delegate transient target DNS.
        for remote_dns_proxy in [
            "http://127.0.0.1:7890",
            "https://127.0.0.1:8443",
            "socks4a://127.0.0.1:1080",
            "socks5h://127.0.0.1:1080",
        ] {
            let dispatch = transfer
                .prepare_proxy_hop_dispatch(
                    ProxyPolicy::System,
                    Some(remote_dns_proxy),
                    &target,
                    false,
                    Err(SsrfDnsError::Timeout("dns lookup timed out".to_owned())),
                )
                .unwrap_or_else(|e| {
                    panic!(
                        "{remote_dns_proxy} should delegate target DNS: {:?}",
                        e.failure
                    )
                });
            assert!(matches!(dispatch, super::ProxyHopDispatch::DirectOrClient));
        }

        // 3. socks5h:// proxy client builds cleanly without SSRF_REJECTED_UNPINNABLE_PROXY_SCHEME
        //    and, when reqwest's `socks` feature is unified in the workspace (e.g. desktop build),
        //    actually dials the SOCKS5 listener. Keep listener non-blocking with a bounded deadline
        //    so standalone `cargo test -p insar-download` never deadlocks if `socks` is off.
        let socks_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        socks_listener.set_nonblocking(true).unwrap();
        let socks_port = socks_listener.local_addr().unwrap().port();
        let socks_first_byte = Arc::new(Mutex::new(None::<u8>));
        let socks_first_byte_bg = Arc::clone(&socks_first_byte);
        let socks_thread = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(2);
            let stream = loop {
                match socks_listener.accept() {
                    Ok((s, _)) => break Some(s),
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        if Instant::now() >= deadline {
                            break None;
                        }
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break None,
                }
            };
            if let Some(mut stream) = stream {
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut buf = [0u8; 16];
                if let Ok(n) = stream.read(&mut buf) {
                    if n > 0 {
                        *socks_first_byte_bg.lock().unwrap() = Some(buf[0]);
                    }
                }
            }
        });
        let socks5h_url = format!("socks5h://127.0.0.1:{socks_port}");
        let socks_client = transfer
            .build_validated_upstream_proxy_hop_client(
                &target,
                &socks5h_url,
                "127.0.0.1",
                vec![format!("127.0.0.1:{socks_port}").parse().unwrap()],
                false,
            )
            .unwrap_or_else(|e| {
                panic!("socks5h:// hop client must build cleanly: {:?}", e.failure)
            });
        let socks_send_res = socks_client.get(target.clone()).send();
        let _ = socks_thread.join();
        if let Some(first_byte) = *socks_first_byte.lock().unwrap() {
            assert_eq!(
                first_byte, 0x05,
                "socks5h:// proxy client must initiate SOCKS5 greeting (0x05)"
            );
        } else {
            let send_err = socks_send_res
                .err()
                .map(|e| e.to_string())
                .unwrap_or_default();
            assert!(
                !send_err.contains("SSRF_REJECTED_UNPINNABLE_PROXY_SCHEME"),
                "socks5h:// must not be rejected by proxy scheme policy: {send_err}"
            );
        }

        // 4. ProxyPolicy::System allows RFC1918 LAN proxy literals while rejecting link-local metadata.
        assert!(transfer
            .prepare_proxy_hop_dispatch(
                ProxyPolicy::System,
                Some("https://192.168.1.10:8443"),
                &target,
                false,
                Ok(pinned_public.clone()),
            )
            .is_ok());
        let (_bridge_guard, _) = match transfer
            .prepare_proxy_hop_dispatch(
                ProxyPolicy::System,
                Some("http://192.168.1.10:7890"),
                &target,
                false,
                Ok(pinned_public.clone()),
            )
            .unwrap_or_else(|e| panic!("System LAN http proxy must be allowed: {:?}", e.failure))
        {
            super::ProxyHopDispatch::PinnedBridge(g, c) => (g, c),
            _ => panic!("expected PinnedBridge for System http:// LAN proxy"),
        };
        drop(_bridge_guard);
        for meta_proxy in ["http://169.254.169.254:80", "https://[fe80::1]:8443"] {
            let err = transfer
                .prepare_proxy_hop_dispatch(
                    ProxyPolicy::System,
                    Some(meta_proxy),
                    &target,
                    false,
                    Ok(pinned_public.clone()),
                )
                .err()
                .expect("link-local metadata proxy must fail closed under System policy");
            assert!(!err.retryable);
            assert!(err.failure.reason_zh.contains("forbidden_proxy_ip"));
        }

        // 5. Unsupported upstream proxy scheme (ftp://) fails closed pre-DNS on both Ok and Transient DNS.
        for dns_res in [
            Ok(pinned_public),
            Err(SsrfDnsError::Timeout("dns lookup timed out".to_owned())),
        ] {
            let err = transfer
                .prepare_proxy_hop_dispatch(
                    ProxyPolicy::System,
                    Some("ftp://unresolvable.proxy.invalid:21"),
                    &target,
                    false,
                    dns_res,
                )
                .err()
                .expect("ftp:// proxy must fail closed pre-DNS");
            assert!(!err.retryable);
            assert!(err.failure.reason_zh.contains("unpinnable_proxy_scheme"));
        }

        // 6. AttemptError::redirect_rejected separates userinfo=, same_url=, and emits distinct reason=.
        let self_rej = super::AttemptError::redirect_rejected(
            &target,
            Some(&target),
            super::RedirectRejectionReason::SelfRedirect,
        )
        .failure;
        assert!(self_rej
            .reason_zh
            .contains("userinfo=false same_url=true reason=self_redirect"));

        let oauth_rej = super::AttemptError::redirect_rejected(
            &target,
            Some(&target),
            super::RedirectRejectionReason::RepeatOauthReturn,
        )
        .failure;
        assert!(oauth_rej
            .reason_zh
            .contains("userinfo=false same_url=true reason=repeat_oauth_return"));

        let other = Url::parse("https://user:pass@evil.example.invalid/x").unwrap();
        let policy_rej = super::AttemptError::redirect_rejected(
            &target,
            Some(&other),
            super::RedirectRejectionReason::PolicyRejected,
        )
        .failure;
        assert!(policy_rej
            .reason_zh
            .contains("userinfo=true same_url=false reason=policy_rejected"));

        let invalid_rej = super::AttemptError::redirect_rejected(
            &target,
            None,
            super::RedirectRejectionReason::InvalidLocation,
        )
        .failure;
        assert!(invalid_rej
            .reason_zh
            .contains("userinfo=false same_url=false reason=invalid_location"));

        let scheme_target = Url::parse("http://datapool.asf.alaska.edu/SLC/SA/scene.zip").unwrap();
        let scheme_rej = super::AttemptError::redirect_rejected(
            &target,
            Some(&scheme_target),
            super::RedirectRejectionReason::SchemeRejected,
        )
        .failure;
        assert!(scheme_rej
            .reason_zh
            .contains("userinfo=false same_url=false reason=scheme_rejected"));
    }

    #[test]
    fn segmented_presigned_sas_refresh_resumes_cleanly_without_dl002_and_resolves_staged_bytes() {
        use crate::file_core::staging_target_path;
        use crate::{RefreshDecision, RemoteValidator, ResolvedTransferSession};
        use sha2::Digest as _;
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::atomic::AtomicUsize;

        let payload: Vec<u8> = (0..(64 * 1024))
            .map(|i| ((i * 31 + 7) % 251) as u8)
            .collect();
        let total = payload.len() as u64;
        let expected_sha = {
            let mut h = sha2::Sha256::new();
            sha2::Digest::update(&mut h, &payload);
            format!("{:x}", sha2::Digest::finalize(h))
        };

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let old_sig_served = Arc::new(AtomicUsize::new(0));
        let old_sig_served_bg = Arc::clone(&old_sig_served);
        let payload_bg = payload.clone();
        let server = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(15);
            while !stop_bg.load(Ordering::Acquire) && Instant::now() < deadline {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let old_sig_served_bg = Arc::clone(&old_sig_served_bg);
                        let payload_bg = payload_bg.clone();
                        thread::spawn(move || {
                            let _ = stream.set_nonblocking(false);
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                            let mut req_buf = Vec::with_capacity(1024);
                            let mut tmp = [0u8; 1024];
                            while req_buf.len() < 8192 {
                                match stream.read(&mut tmp) {
                                    Ok(0) => break,
                                    Ok(n) => {
                                        req_buf.extend_from_slice(&tmp[..n]);
                                        if req_buf.windows(4).any(|w| w == b"\r\n\r\n") {
                                            break;
                                        }
                                    }
                                    Err(_) => break,
                                }
                            }
                            let req_str = String::from_utf8_lossy(&req_buf);
                            let req_line = req_str.lines().next().unwrap_or("");
                            // First segment with OLD_SIG succeeds; subsequent segments with OLD_SIG
                            // simulate mid-download SAS token expiration (HTTP 403).
                            if req_line.contains("sig=OLD_SIG")
                                && old_sig_served_bg.fetch_add(1, Ordering::SeqCst) >= 1
                            {
                                let _ = stream.write_all(
                                    b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                );
                                return;
                            }
                            let mut start = 0usize;
                            let mut end = payload_bg.len() - 1;
                            let mut is_range = false;
                            for line in req_str.lines() {
                                if let Some((k, v)) = line.split_once(':') {
                                    if k.trim().eq_ignore_ascii_case("range") {
                                        if let Some(spec) = v.trim().strip_prefix("bytes=") {
                                            if let Some((a, b)) = spec.split_once('-') {
                                                if let Ok(s) = a.parse::<usize>() {
                                                    start = s;
                                                    end = b
                                                        .parse::<usize>()
                                                        .unwrap_or(payload_bg.len() - 1)
                                                        .min(payload_bg.len() - 1);
                                                    is_range = true;
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            if is_range && start <= end {
                                let slice = &payload_bg[start..=end];
                                let header = format!(
                                    "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {start}-{end}/{}\r\nAccept-Ranges: bytes\r\nETag: \"sas-strong-v1\"\r\nConnection: close\r\n\r\n",
                                    slice.len(),
                                    payload_bg.len()
                                );
                                let _ = stream.write_all(header.as_bytes());
                                let _ = stream.write_all(slice);
                            } else {
                                let header = format!(
                                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\nETag: \"sas-strong-v1\"\r\nConnection: close\r\n\r\n",
                                    payload_bg.len()
                                );
                                let _ = stream.write_all(header.as_bytes());
                                let _ = stream.write_all(&payload_bg);
                            }
                        });
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("mpc_granule.tif");
        let old_url = format!(
            "http://{addr}/s1-grd/granule.tif?st=2026-01-01&se=2026-01-02&sp=r&sv=2024-01-01&sr=b&sig=OLD_SIG"
        );
        let new_url = format!(
            "http://{addr}/s1-grd/granule.tif?st=2026-01-03&se=2026-01-04&sp=r&sv=2024-01-01&sr=b&sig=NEW_SIG"
        );

        let transfer = HttpTransfer::new_without_system_proxy(TransferOptions {
            max_attempts: 2,
            backoff: Duration::from_millis(5),
            timeout: Duration::from_secs(5),
            ..TransferOptions::default()
        })
        .unwrap()
        .with_per_file_segments(4)
        .with_segment_threshold_bytes(16 * 1024);

        let old_asset = ResolvedAsset::new(&old_url, ResolvedMethod::Get)
            .unwrap()
            .with_host_policy(crate::asset_resolver::ResolvedHostPolicy::LoopbackFixture)
            .with_expected_size(Some(total))
            .with_remote_validator(RemoteValidator {
                etag: Some("\"sas-strong-v1\"".to_owned()),
                last_modified: None,
                content_length: Some(total),
            });
        let old_req =
            TransferRequest::new("t-sas", "i-sas", &old_url, dest.clone(), Some(total)).unwrap();
        let mut session = ResolvedTransferSession::new(2).unwrap();
        session.set_recovery_identity("stable-mpc-binding-key".to_owned());

        let first = transfer.download_resolved(
            &old_req,
            &old_asset,
            AuthRefreshPolicyId::PlanetaryComputerSasV1,
            &mut session,
            &|| false,
            &|| false,
            &mut |_| {},
        );
        assert!(
            matches!(first, ResolvedTransferResult::AuthRejected(rej) if rej.status_code == 403),
            "first segmented transfer must return 403 AuthRejected on SAS expiry: {first:?}"
        );

        let completed_before_refresh = transfer.completed_part_bytes(&dest);
        assert!(
            completed_before_refresh > 0 && completed_before_refresh < total,
            "expected partial segmented progress before refresh, got {completed_before_refresh}/{total}"
        );

        let new_asset = ResolvedAsset::new(&new_url, ResolvedMethod::Get)
            .unwrap()
            .with_host_policy(crate::asset_resolver::ResolvedHostPolicy::LoopbackFixture)
            .with_expected_size(Some(total))
            .with_remote_validator(RemoteValidator {
                etag: Some("\"sas-strong-v1\"".to_owned()),
                last_modified: None,
                content_length: Some(total),
            });
        let new_req =
            TransferRequest::new("t-sas", "i-sas", &new_url, dest.clone(), Some(total)).unwrap();
        session.apply_refresh_decision(RefreshDecision::ResumeFrom {
            offset: completed_before_refresh,
        });

        let res = transfer.download_resolved(
            &new_req,
            &new_asset,
            AuthRefreshPolicyId::PlanetaryComputerSasV1,
            &mut session,
            &|| false,
            &|| false,
            &mut |_| {},
        );
        stop.store(true, Ordering::Release);
        let _ = server.join();

        match res {
            ResolvedTransferResult::Finished(done) => {
                assert_eq!(
                    done.outcome,
                    DownloadOutcome::Completed,
                    "refreshed SAS URL must resume segmented part cleanly, got {:?}",
                    done.failure
                );
            }
            ResolvedTransferResult::AuthRejected(rej) => panic!("unexpected auth reject: {rej:?}"),
        }
        let landed = fs::read(&dest).unwrap();
        let landed_sha = {
            let mut h = sha2::Sha256::new();
            sha2::Digest::update(&mut h, &landed);
            format!("{:x}", sha2::Digest::finalize(h))
        };
        assert_eq!(landed_sha, expected_sha);

        // Verify TransferBackend::completed_part_bytes resolves Auto-SSD staging target path.
        let staging_dir = dir.path().join("ssd_stage");
        let slow_dest = dir.path().join("external/granule.tif");
        let staged = staging_target_path(&staging_dir, &slow_dest);
        fs::create_dir_all(staged.parent().unwrap()).unwrap();
        fs::write(part_path(&staged), vec![42u8; 4096]).unwrap();
        let staging_transfer = HttpTransfer::new_without_system_proxy(TransferOptions::default())
            .unwrap()
            .with_ssd_staging(false, true, Some(staging_dir));
        assert_eq!(staging_transfer.completed_part_bytes(&slow_dest), 4096);
    }

    #[test]
    fn segmented_weak_etag_enforces_last_modified_and_strict_part_context_requires_strong_etag() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::atomic::AtomicUsize;

        let payload: Vec<u8> = (0..(48 * 1024))
            .map(|i| ((i * 17 + 3) % 251) as u8)
            .collect();
        let total = payload.len() as u64;

        let spawn_weak_etag_server = |vary_lm_on_second: bool| {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            listener.set_nonblocking(true).unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let stop_bg = Arc::clone(&stop);
            let hits = Arc::new(AtomicUsize::new(0));
            let hits_bg = Arc::clone(&hits);
            let payload_bg = payload.clone();
            let handle = thread::spawn(move || {
                let deadline = Instant::now() + Duration::from_secs(10);
                while !stop_bg.load(Ordering::Acquire) && Instant::now() < deadline {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            let _ = stream.set_nonblocking(false);
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                            let mut buf = [0u8; 4096];
                            let n = stream.read(&mut buf).unwrap_or(0);
                            let req_str = String::from_utf8_lossy(&buf[..n]);
                            let hit = hits_bg.fetch_add(1, Ordering::SeqCst);
                            let mut start = 0usize;
                            let mut end = payload_bg.len() - 1;
                            let mut is_range = false;
                            for line in req_str.lines() {
                                if let Some((k, v)) = line.split_once(':') {
                                    if k.trim().eq_ignore_ascii_case("range") {
                                        if let Some(spec) = v.trim().strip_prefix("bytes=") {
                                            if let Some((a, b)) = spec.split_once('-') {
                                                if let Ok(s) = a.parse::<usize>() {
                                                    start = s;
                                                    end = b
                                                        .parse::<usize>()
                                                        .unwrap_or(payload_bg.len() - 1)
                                                        .min(payload_bg.len() - 1);
                                                    is_range = true;
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            let lm = if vary_lm_on_second && hit >= 1 {
                                "Thu, 22 Oct 2025 07:28:00 GMT"
                            } else {
                                "Wed, 21 Oct 2025 07:28:00 GMT"
                            };
                            let weak_etag = if vary_lm_on_second {
                                "W/\"same-weak\""
                            } else if hit.is_multiple_of(2) {
                                " W/\"edge-a\""
                            } else {
                                "W/\"edge-b\""
                            };
                            if is_range && start <= end {
                                let slice = &payload_bg[start..=end];
                                let header = format!(
                                    "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {start}-{end}/{}\r\nAccept-Ranges: bytes\r\nETag: {weak_etag}\r\nLast-Modified: {lm}\r\nConnection: close\r\n\r\n",
                                    slice.len(),
                                    payload_bg.len()
                                );
                                let _ = stream.write_all(header.as_bytes());
                                let _ = stream.write_all(slice);
                            } else {
                                let header = format!(
                                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\nETag: {weak_etag}\r\nLast-Modified: {lm}\r\nConnection: close\r\n\r\n",
                                    payload_bg.len()
                                );
                                let _ = stream.write_all(header.as_bytes());
                                let _ = stream.write_all(&payload_bg);
                            }
                        }
                        Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            });
            (addr, stop, handle)
        };

        let dir = tempfile::tempdir().unwrap();

        // 1. Varying weak ETag with stable Last-Modified must succeed in segmented mode (no false DL002).
        let (addr1, stop1, srv1) = spawn_weak_etag_server(false);
        let transfer1 = HttpTransfer::new_without_system_proxy(TransferOptions {
            max_attempts: 1,
            timeout: Duration::from_secs(5),
            ..TransferOptions::default()
        })
        .unwrap()
        .with_per_file_segments(4)
        .with_segment_threshold_bytes(16 * 1024);
        let dest1 = dir.path().join("weak_ok.bin");
        let req1 = TransferRequest::new(
            "t-w1",
            "i-w1",
            &format!("http://{addr1}/weak_ok.bin"),
            dest1.clone(),
            Some(total),
        )
        .unwrap();
        let res1 = transfer1.download(&req1, &|| false, &|| false, &mut |_| {});
        stop1.store(true, Ordering::Release);
        let _ = srv1.join();
        assert_eq!(
            res1.outcome,
            DownloadOutcome::Completed,
            "{:?}",
            res1.failure
        );
        assert!(transfer1.segmented_transfers_count() >= 1);
        assert_eq!(fs::read(&dest1).unwrap(), payload);

        // 2. Identical weak ETag with changed Last-Modified must fail (Last-Modified NOT bypassed).
        let (addr2, stop2, srv2) = spawn_weak_etag_server(true);
        let transfer2 = HttpTransfer::new_without_system_proxy(TransferOptions {
            max_attempts: 1,
            timeout: Duration::from_secs(5),
            ..TransferOptions::default()
        })
        .unwrap()
        .with_per_file_segments(4)
        .with_segment_threshold_bytes(16 * 1024);
        let dest2 = dir.path().join("weak_changed_lm.bin");
        let req2 = TransferRequest::new(
            "t-w2",
            "i-w2",
            &format!("http://{addr2}/weak_changed_lm.bin"),
            dest2,
            Some(total),
        )
        .unwrap();
        let res2 = transfer2.download(&req2, &|| false, &|| false, &mut |_| {});
        stop2.store(true, Ordering::Release);
        let _ = srv2.join();
        assert_eq!(
            res2.outcome,
            DownloadOutcome::Failed,
            "changed Last-Modified under weak ETag must fail closed"
        );
        assert_eq!(
            res2.failure.as_ref().map(|f| f.code.as_str()),
            Some("DL002")
        );

        // 3. strict_part_context without checksum must fall back to single-stream when only weak ETag + Last-Modified exist.
        let (addr3, stop3, srv3) = spawn_weak_etag_server(false);
        let transfer3 = HttpTransfer::new_without_system_proxy(TransferOptions {
            max_attempts: 1,
            timeout: Duration::from_secs(5),
            ..TransferOptions::default()
        })
        .unwrap()
        .with_per_file_segments(4)
        .with_segment_threshold_bytes(16 * 1024);
        let dest3 = dir.path().join("strict_no_ck.bin");
        let req3 = TransferRequest::new(
            "t-w3",
            "i-w3",
            &format!("http://{addr3}/strict_no_ck.bin"),
            dest3.clone(),
            Some(total),
        )
        .unwrap()
        .with_strict_part_context(true);
        let res3 = transfer3.download(&req3, &|| false, &|| false, &mut |_| {});
        stop3.store(true, Ordering::Release);
        let _ = srv3.join();
        assert_eq!(
            res3.outcome,
            DownloadOutcome::Completed,
            "{:?}",
            res3.failure
        );
        assert_eq!(
            transfer3.segmented_transfers_count(),
            0,
            "strict_part_context without checksum or strong ETag must fall back to single-stream"
        );
        assert_eq!(fs::read(&dest3).unwrap(), payload);
    }

    #[test]
    fn caller_redirect_allowlist_authorizes_non_default_domain_while_enforcing_hygiene() {
        let init = Url::parse("https://catalogue.ceda.ac.uk/file.nc").unwrap();
        let custom_cand = Url::parse("https://dap.ceda.ac.uk/data/file.nc").unwrap();
        let downgrade = Url::parse("http://dap.ceda.ac.uk/data/file.nc").unwrap();
        let private_ip = Url::parse("https://10.0.0.1/data/file.nc").unwrap();
        let userinfo = Url::parse("https://u:p@dap.ceda.ac.uk/data/file.nc").unwrap();

        // Default allowlist does not include ceda.ac.uk, while hygiene allows standard HTTPS public host.
        assert!(!crate::redirect_policy::default_redirect_target_allowed(
            &init,
            &custom_cand
        ));
        assert!(crate::redirect_policy::redirect_target_hygiene_allowed(
            &init,
            &custom_cand
        ));
        // Hygiene always blocks scheme downgrade, private IP, and userinfo even before caller allowlist runs.
        assert!(!crate::redirect_policy::redirect_target_hygiene_allowed(
            &init, &downgrade
        ));
        assert!(!crate::redirect_policy::redirect_target_hygiene_allowed(
            &init,
            &private_ip
        ));
        assert!(!crate::redirect_policy::redirect_target_hygiene_allowed(
            &init, &userinfo
        ));
    }
}

#[cfg(test)]
#[path = "http_transfer_recovered_tests.rs"]
mod recovered_part_tests;

#[cfg(test)]
#[path = "http_transfer_earthdata_session_tests.rs"]
mod earthdata_session_tests;
