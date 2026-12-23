//! Remote signed control-plane overlay manager (`control-plane-overlay.v1.json` + `.sig`).
//!
//! Responsibilities:
//! - Crash-safe atomic local disk cache under `<app_data_dir>/control-plane/`.
//! - Zero-blocking synchronous startup verification (`< 5 ms`, zero network I/O).
//! - Background 15–45s jittered `If-None-Match` (`304`) refresh loop with 6–12h cooldown.
//! - Zero telemetry (`PRIV-REG-001`): no `Authorization`, no `Cookie`, no device ID.
//! - Optional `assets.eostage.org` fallback strictly on transport / 5xx errors only
//!   (NEVER on signature, expiry, rollback, or schema/URL validation failures).
//! - Live `RwLock<Arc<...>>` hot-swap fanout to `ResourceRegistry`, `nisar_catalog`,
//!   and `execution_policy::nisar`.

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use chrono::{DateTime, SecondsFormat, Utc};
use insar_core::control_plane_overlay::{
    verify_and_parse_control_plane_overlay, verify_and_parse_control_plane_overlay_with_keys,
    ControlPlaneOverlayV1, OverlayError, ReleaseNoticeV1, DEFAULT_REFRESH_HINT_SECONDS,
    EMBEDDED_OVERLAY_BASELINE_REVISION, MAX_REFRESH_HINT_SECONDS, MIN_REFRESH_HINT_SECONDS,
};
use insar_core::ed25519_trust::{TrustedEd25519Key, MAX_SIGNATURE_BYTES, MAX_SIGNED_JSON_BYTES};
use insar_core::{set_active_control_plane_overlay_revision, ResourceRegistry};
use insar_download::{
    commit_nisar_overlay_policies, reset_nisar_overlay_policies, stage_nisar_overlay_policies,
    NisarOverlayCollectionPolicy,
};
use insar_provider::asf::nisar_catalog::{
    commit_nisar_catalog, reset_nisar_catalog_to_embedded, stage_nisar_catalog_overlay,
    NisarProductCatalogRecord,
};
use reqwest::header::{ACCEPT, ETAG, IF_NONE_MATCH};
use reqwest::redirect::Policy as RedirectPolicy;
use reqwest::{StatusCode, Url};
use serde::{Deserialize, Serialize};
use serde_json::json;

pub const CONTROL_PLANE_DIR_NAME: &str = "control-plane";
pub const OVERLAY_CACHE_FILENAME: &str = "control-plane-overlay.v1.json";
pub const OVERLAY_SIG_CACHE_FILENAME: &str = "control-plane-overlay.v1.json.sig";
pub const OVERLAY_META_CACHE_FILENAME: &str = "control-plane-meta.v1.json";

pub const CONTROL_PLANE_PRIMARY_ORIGIN: &str = "https://api.eostage.org";
pub const CONTROL_PLANE_FALLBACK_ORIGIN: &str = "https://assets.eostage.org";
pub const CONTROL_PLANE_OVERLAY_PATH: &str = "/eostage/v1/control-plane/overlay.v1.json";
pub const CONTROL_PLANE_SIG_PATH: &str = "/eostage/v1/control-plane/overlay.v1.json.sig";
pub const CONTROL_PLANE_FALLBACK_OVERLAY_PATH: &str = "/control-plane/overlay.v1.json";
pub const CONTROL_PLANE_FALLBACK_SIG_PATH: &str = "/control-plane/overlay.v1.json.sig";

pub const CONTROL_PLANE_EVENT_NAME: &str = "eostage:control-plane-updated";
pub const CONTROL_PLANE_MANUAL_DEBOUNCE_SECS: u64 = 60;
const CONTROL_PLANE_REQUEST_TIMEOUT_SECS: u64 = 15;
const STARTUP_JITTER_MIN_SECS: u64 = 15;
const STARTUP_JITTER_MAX_SECS: u64 = 45;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ControlPlaneMetaV1 {
    #[serde(default)]
    pub etag: Option<String>,
    #[serde(default)]
    pub last_checked_at: Option<String>,
    #[serde(default)]
    pub last_updated_at: Option<String>,
    #[serde(default)]
    pub applied_revision: u64,
    #[serde(default)]
    pub source_host: Option<String>,
    #[serde(default)]
    pub last_http_status: Option<u16>,
    #[serde(default)]
    pub last_error_code: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ControlPlaneReleaseNoticeView {
    pub channel: String,
    pub latest_version: String,
    pub recommended_version: String,
    pub min_supported_version: String,
    pub published_at: String,
    pub severity: Option<String>,
    pub summary_en: Option<String>,
    pub summary_zh_cn: Option<String>,
    pub summary_ja: Option<String>,
    pub github_releases_url: Option<String>,
    pub cn_mirror_url: Option<String>,
    pub release_manifest_url: Option<String>,
}

impl From<&ReleaseNoticeV1> for ControlPlaneReleaseNoticeView {
    fn from(notice: &ReleaseNoticeV1) -> Self {
        Self {
            channel: notice.channel.clone(),
            latest_version: notice.latest_version.clone(),
            recommended_version: notice.recommended_version.clone(),
            min_supported_version: notice.min_supported_version.clone(),
            published_at: notice.published_at.clone(),
            severity: notice.severity.clone(),
            summary_en: notice.summary.as_ref().and_then(|s| s.en.clone()),
            summary_zh_cn: notice.summary.as_ref().and_then(|s| s.zh_cn.clone()),
            summary_ja: notice.summary.as_ref().and_then(|s| s.ja.clone()),
            github_releases_url: notice
                .download_pages
                .as_ref()
                .and_then(|p| p.github_releases_url()),
            cn_mirror_url: notice
                .download_pages
                .as_ref()
                .and_then(|p| p.cn_mirror_url()),
            release_manifest_url: notice
                .download_pages
                .as_ref()
                .and_then(|p| p.release_manifest_url()),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ControlPlaneStatus {
    pub source: String,
    pub applied_revision: u64,
    pub last_checked_at: Option<String>,
    pub last_updated_at: Option<String>,
    pub source_host: Option<String>,
    pub last_http_status: Option<u16>,
    pub last_error_code: Option<String>,
    pub refresh_hint_seconds: u64,
    pub release_notice: Option<ControlPlaneReleaseNoticeView>,
}

impl Default for ControlPlaneStatus {
    fn default() -> Self {
        Self {
            source: "embedded".to_owned(),
            applied_revision: EMBEDDED_OVERLAY_BASELINE_REVISION,
            last_checked_at: None,
            last_updated_at: None,
            source_host: None,
            last_http_status: None,
            last_error_code: None,
            refresh_hint_seconds: DEFAULT_REFRESH_HINT_SECONDS,
            release_notice: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ControlPlaneRefreshResult {
    /// One of: `updated`, `not_modified`, `debounced`, `fallback_embedded`, `kept_cached`, `error`.
    pub outcome: String,
    #[serde(default)]
    pub previous_revision: u64,
    #[serde(default)]
    pub upgraded: bool,
    pub status: ControlPlaneStatus,
    pub error_code: Option<String>,
}

struct RuntimeState {
    status: ControlPlaneStatus,
    last_manual_refresh: Option<Instant>,
    active_expires_at: Option<DateTime<Utc>>,
}

fn runtime_state() -> &'static Mutex<RuntimeState> {
    static STATE: OnceLock<Mutex<RuntimeState>> = OnceLock::new();
    STATE.get_or_init(|| {
        Mutex::new(RuntimeState {
            status: ControlPlaneStatus::default(),
            last_manual_refresh: None,
            active_expires_at: None,
        })
    })
}

/// Dedicated coordinator lock serializing startup cache loading and all
/// manual/background refreshes so concurrent calls never race or roll back.
fn refresh_coordinator_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn reset_all_overlays_to_embedded() {
    let _ = ResourceRegistry::reset_active_to_embedded();
    reset_nisar_catalog_to_embedded();
    reset_nisar_overlay_policies();
    set_active_control_plane_overlay_revision(EMBEDDED_OVERLAY_BASELINE_REVISION);
}

/// Return the currently active control-plane status snapshot.
pub fn current_status() -> ControlPlaneStatus {
    match runtime_state().lock() {
        Ok(guard) => guard.status.clone(),
        Err(poisoned) => poisoned.into_inner().status.clone(),
    }
}

/// Return the active applied overlay revision (`0` when running embedded baseline only).
pub fn active_overlay_revision() -> u64 {
    current_status().applied_revision
}

/// Reset in-memory control-plane status and all hot-swappable registries back
/// to the compiled baseline (used by tests simulating a cold process restart).
#[doc(hidden)]
pub fn reset_runtime_for_tests() {
    reset_all_overlays_to_embedded();
    let mut guard = match runtime_state().lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    guard.status = ControlPlaneStatus::default();
    guard.last_manual_refresh = None;
    guard.active_expires_at = None;
}

/// Explicit endpoint/verifier configuration used by deterministic loopback E2E tests.
#[doc(hidden)]
#[derive(Debug, Clone)]
pub struct ControlPlaneEndpointConfig {
    pub primary_origin: String,
    pub primary_overlay_path: String,
    pub primary_sig_path: String,
    pub fallback_origin: Option<String>,
    pub fallback_overlay_path: String,
    pub fallback_sig_path: String,
    pub allow_test_loopback: bool,
    pub bypass_debounce: bool,
    pub now_override: Option<DateTime<Utc>>,
    pub trusted_keys_override: Option<Vec<TrustedEd25519Key>>,
}

impl Default for ControlPlaneEndpointConfig {
    fn default() -> Self {
        Self {
            primary_origin: CONTROL_PLANE_PRIMARY_ORIGIN.to_owned(),
            primary_overlay_path: CONTROL_PLANE_OVERLAY_PATH.to_owned(),
            primary_sig_path: CONTROL_PLANE_SIG_PATH.to_owned(),
            fallback_origin: Some(CONTROL_PLANE_FALLBACK_ORIGIN.to_owned()),
            fallback_overlay_path: CONTROL_PLANE_FALLBACK_OVERLAY_PATH.to_owned(),
            fallback_sig_path: CONTROL_PLANE_FALLBACK_SIG_PATH.to_owned(),
            allow_test_loopback: false,
            bypass_debounce: false,
            now_override: None,
            trusted_keys_override: None,
        }
    }
}

fn cache_dir(app_data_dir: &Path) -> PathBuf {
    app_data_dir.join(CONTROL_PLANE_DIR_NAME)
}

fn overlay_json_path(app_data_dir: &Path) -> PathBuf {
    cache_dir(app_data_dir).join(OVERLAY_CACHE_FILENAME)
}

fn overlay_sig_path(app_data_dir: &Path) -> PathBuf {
    cache_dir(app_data_dir).join(OVERLAY_SIG_CACHE_FILENAME)
}

fn overlay_meta_path(app_data_dir: &Path) -> PathBuf {
    cache_dir(app_data_dir).join(OVERLAY_META_CACHE_FILENAME)
}

fn format_rfc3339(dt: DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(SecondsFormat::Secs, true)
}

fn read_bounded_file(path: &Path, max_bytes: usize) -> Result<Vec<u8>, String> {
    let meta = fs::symlink_metadata(path).map_err(|e| format!("read metadata failed: {e}"))?;
    if meta.file_type().is_symlink() {
        return Err("symlink rejected".to_owned());
    }
    if !meta.is_file() || meta.len() == 0 {
        return Err("file missing or empty".to_owned());
    }
    if meta.len() as usize > max_bytes {
        return Err("OVERLAY_TOO_LARGE".to_owned());
    }
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = opts.open(path).map_err(|e| format!("open failed: {e}"))?;
    let mut buf = Vec::with_capacity((meta.len() as usize).min(max_bytes));
    let n = Read::by_ref(&mut file)
        .take((max_bytes + 1) as u64)
        .read_to_end(&mut buf)
        .map_err(|e| format!("read failed: {e}"))?;
    if n == 0 {
        return Err("file empty".to_owned());
    }
    if n > max_bytes {
        return Err("OVERLAY_TOO_LARGE".to_owned());
    }
    Ok(buf)
}

fn load_meta(app_data_dir: &Path) -> ControlPlaneMetaV1 {
    let path = overlay_meta_path(app_data_dir);
    let Ok(bytes) = read_bounded_file(&path, 16 * 1024) else {
        return ControlPlaneMetaV1::default();
    };
    serde_json::from_slice(&bytes).unwrap_or_default()
}

fn atomic_write_bytes(target: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = target
        .parent()
        .ok_or_else(|| "cache target missing parent directory".to_owned())?;
    fs::create_dir_all(parent).map_err(|e| format!("create cache dir failed: {e}"))?;
    let parent_meta =
        fs::symlink_metadata(parent).map_err(|e| format!("read cache dir metadata failed: {e}"))?;
    if parent_meta.file_type().is_symlink() || !parent_meta.is_dir() {
        return Err("cache directory symlink rejected".to_owned());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
    }
    if let Ok(existing_meta) = fs::symlink_metadata(target) {
        if existing_meta.file_type().is_symlink() {
            return Err("cache target symlink rejected".to_owned());
        }
    }
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("overlay");
    let tmp_name = format!("{file_name}.tmp.{}.{nonce}", std::process::id());
    let tmp_path = parent.join(tmp_name);

    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = opts
        .open(&tmp_path)
        .map_err(|e| format!("create temp file failed: {e}"))?;
    if let Err(err) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("write/sync temp file failed: {err}"));
    }
    drop(file);

    if let Err(err) = fs::rename(&tmp_path, target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("atomic rename failed: {err}"));
    }
    Ok(())
}

/// Crash-safe atomic persistence order: `.sig` first, then `.json`, then metadata.
/// If the process crashes between step 1 and step 2, next startup rejects the
/// mismatched pair and fails closed to the embedded baseline.
fn persist_verified_overlay(
    app_data_dir: &Path,
    raw_json: &[u8],
    raw_sig: &[u8],
    meta: &ControlPlaneMetaV1,
) -> Result<(), String> {
    atomic_write_bytes(&overlay_sig_path(app_data_dir), raw_sig)?;
    atomic_write_bytes(&overlay_json_path(app_data_dir), raw_json)?;
    let meta_bytes =
        serde_json::to_vec_pretty(meta).map_err(|e| format!("serialize meta failed: {e}"))?;
    atomic_write_bytes(&overlay_meta_path(app_data_dir), &meta_bytes)?;
    Ok(())
}

fn persist_meta(app_data_dir: &Path, meta: &ControlPlaneMetaV1) -> Result<(), String> {
    let meta_bytes =
        serde_json::to_vec_pretty(meta).map_err(|e| format!("serialize meta failed: {e}"))?;
    atomic_write_bytes(&overlay_meta_path(app_data_dir), &meta_bytes)
}

fn verify_overlay_pair(
    raw_json: &[u8],
    raw_sig: &[u8],
    now_utc: DateTime<Utc>,
    min_revision: u64,
    keys_override: Option<&[TrustedEd25519Key]>,
) -> Result<ControlPlaneOverlayV1, OverlayError> {
    match keys_override {
        Some(keys) => verify_and_parse_control_plane_overlay_with_keys(
            raw_json,
            raw_sig,
            now_utc,
            min_revision,
            keys,
        ),
        None => verify_and_parse_control_plane_overlay(raw_json, raw_sig, now_utc, min_revision),
    }
}

struct StagedOverlay {
    registry: Arc<ResourceRegistry>,
    catalog: Option<Arc<Vec<NisarProductCatalogRecord>>>,
    policies: Option<Arc<HashMap<String, NisarOverlayCollectionPolicy>>>,
}

/// Build and semantically validate every runtime overlay replacement in memory
/// WITHOUT mutating any live global slot or touching disk. Once validated,
/// callers persist atomically and invoke [`commit_staged_overlay`] infallibly.
fn stage_verified_overlay(overlay: &ControlPlaneOverlayV1) -> Result<StagedOverlay, String> {
    if !overlay
        .catalog_overlays
        .provider_collection_bindings
        .is_empty()
    {
        return Err(
            "provider_collection_bindings is not yet supported by runtime consumers".to_owned(),
        );
    }
    let registry = if overlay
        .catalog_overlays
        .resource_registry_patches
        .is_empty()
    {
        Arc::new(ResourceRegistry::embedded()?)
    } else {
        let (candidate, _) = ResourceRegistry::stage_overlay_patches(
            &overlay.catalog_overlays.resource_registry_patches,
        )?;
        candidate
    };
    let (catalog, policies) = if overlay.catalog_overlays.nisar_l_band_collections.is_empty() {
        (None, None)
    } else {
        let (staged_catalog, _) =
            stage_nisar_catalog_overlay(&overlay.catalog_overlays.nisar_l_band_collections);
        let (staged_policies, _) =
            stage_nisar_overlay_policies(&overlay.catalog_overlays.nisar_l_band_collections);
        (Some(staged_catalog), Some(staged_policies))
    };
    Ok(StagedOverlay {
        registry,
        catalog,
        policies,
    })
}

/// Infallibly swap all pre-validated overlay snapshots into active globals.
fn commit_staged_overlay(staged: StagedOverlay, revision: u64) {
    ResourceRegistry::commit_active_registry(staged.registry);
    match staged.catalog {
        Some(catalog) => commit_nisar_catalog(catalog),
        None => reset_nisar_catalog_to_embedded(),
    }
    match staged.policies {
        Some(policies) => commit_nisar_overlay_policies(policies),
        None => reset_nisar_overlay_policies(),
    }
    set_active_control_plane_overlay_revision(revision);
}

fn parse_overlay_expiry(raw: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

/// Zero-blocking synchronous startup loader (`< 5 ms`, ZERO network I/O).
/// Loads and verifies `<app_data_dir>/control-plane/control-plane-overlay.v1.json` + `.sig`,
/// enforcing the persisted monotonic `applied_revision` floor and falling back
/// cleanly to the embedded baseline on any missing, corrupt, expired, or
/// downgraded cache file.
pub fn load_cached_overlay_on_startup(app_data_dir: &Path) -> ControlPlaneStatus {
    load_cached_overlay_on_startup_with_keys(app_data_dir, Utc::now(), None)
}

#[doc(hidden)]
pub fn load_cached_overlay_on_startup_with_keys(
    app_data_dir: &Path,
    now_utc: DateTime<Utc>,
    keys_override: Option<&[TrustedEd25519Key]>,
) -> ControlPlaneStatus {
    let _refresh_guard = match refresh_coordinator_lock().lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    let mut meta = load_meta(app_data_dir);
    let json_path = overlay_json_path(app_data_dir);
    let sig_path = overlay_sig_path(app_data_dir);

    if !json_path.is_file() || !sig_path.is_file() {
        reset_all_overlays_to_embedded();
        let status = ControlPlaneStatus {
            source: "embedded".to_owned(),
            applied_revision: EMBEDDED_OVERLAY_BASELINE_REVISION,
            last_checked_at: meta.last_checked_at,
            last_updated_at: meta.last_updated_at,
            source_host: meta.source_host,
            last_http_status: meta.last_http_status,
            last_error_code: None,
            refresh_hint_seconds: DEFAULT_REFRESH_HINT_SECONDS,
            release_notice: None,
        };
        if let Ok(mut guard) = runtime_state().lock() {
            guard.status = status.clone();
            guard.active_expires_at = None;
        }
        return status;
    }

    let raw_json = match read_bounded_file(&json_path, MAX_SIGNED_JSON_BYTES) {
        Ok(bytes) => bytes,
        Err(err) => {
            eprintln!("CONTROL_PLANE_CACHE_READ_WARNING json={err}");
            reset_all_overlays_to_embedded();
            return fail_closed_status(&meta, "OVERLAY_CACHE_INVALID");
        }
    };
    let raw_sig = match read_bounded_file(&sig_path, MAX_SIGNATURE_BYTES) {
        Ok(bytes) => bytes,
        Err(err) => {
            eprintln!("CONTROL_PLANE_CACHE_READ_WARNING sig={err}");
            reset_all_overlays_to_embedded();
            return fail_closed_status(&meta, "OVERLAY_CACHE_INVALID");
        }
    };

    let min_revision = meta.applied_revision;
    let overlay =
        match verify_overlay_pair(&raw_json, &raw_sig, now_utc, min_revision, keys_override) {
            Ok(ov) => ov,
            Err(err) => {
                eprintln!("CONTROL_PLANE_CACHE_VERIFY_WARNING code={}", err.code());
                reset_all_overlays_to_embedded();
                if err.code() == "OVERLAY_EXPIRED" {
                    let _ = fs::remove_file(&json_path);
                    let _ = fs::remove_file(&sig_path);
                    meta.etag = None;
                    meta.last_error_code = Some("OVERLAY_EXPIRED".to_owned());
                    let _ = persist_meta(app_data_dir, &meta);
                }
                return fail_closed_status(&meta, err.code());
            }
        };

    let staged = match stage_verified_overlay(&overlay) {
        Ok(staged) => staged,
        Err(err) => {
            eprintln!("CONTROL_PLANE_CACHE_APPLY_WARNING err={err}");
            reset_all_overlays_to_embedded();
            return fail_closed_status(&meta, "OVERLAY_APPLY_FAILED");
        }
    };
    commit_staged_overlay(staged, overlay.revision);

    let expires_at = parse_overlay_expiry(&overlay.expires_at);
    let status = ControlPlaneStatus {
        source: "cache".to_owned(),
        applied_revision: overlay.revision,
        last_checked_at: meta.last_checked_at,
        last_updated_at: meta.last_updated_at,
        source_host: meta.source_host,
        last_http_status: meta.last_http_status,
        last_error_code: None,
        refresh_hint_seconds: overlay.clamped_refresh_hint_seconds(),
        release_notice: overlay
            .release_notice
            .as_ref()
            .map(ControlPlaneReleaseNoticeView::from),
    };
    if let Ok(mut guard) = runtime_state().lock() {
        guard.status = status.clone();
        guard.active_expires_at = expires_at;
    }
    status
}

fn fail_closed_status(meta: &ControlPlaneMetaV1, error_code: &str) -> ControlPlaneStatus {
    let status = ControlPlaneStatus {
        source: "embedded".to_owned(),
        applied_revision: EMBEDDED_OVERLAY_BASELINE_REVISION,
        last_checked_at: meta.last_checked_at.clone(),
        last_updated_at: meta.last_updated_at.clone(),
        source_host: meta.source_host.clone(),
        last_http_status: meta.last_http_status,
        last_error_code: Some(error_code.to_owned()),
        refresh_hint_seconds: DEFAULT_REFRESH_HINT_SECONDS,
        release_notice: None,
    };
    if let Ok(mut guard) = runtime_state().lock() {
        guard.status = status.clone();
        guard.active_expires_at = None;
    }
    status
}

/// Validate a control-plane endpoint URL (HTTPS only on official hosts, or
/// loopback HTTP strictly when `allow_test_loopback == true`).
fn validate_control_plane_url(
    origin: &str,
    path: &str,
    is_fallback: bool,
    allow_test_loopback: bool,
) -> Result<(Url, String), String> {
    let full = format!("{}{}", origin.trim_end_matches('/'), path);
    let parsed = Url::parse(&full).map_err(|_| "CONTROL_PLANE_URL_INVALID".to_owned())?;
    let host = parsed
        .host_str()
        .filter(|h| !h.is_empty())
        .ok_or_else(|| "CONTROL_PLANE_URL_INVALID".to_owned())?
        .to_ascii_lowercase();
    let is_loopback = host == "127.0.0.1" || host == "[::1]" || host == "::1";
    if allow_test_loopback && is_loopback {
        if parsed.scheme() != "http" && parsed.scheme() != "https" {
            return Err("CONTROL_PLANE_URL_INVALID".to_owned());
        }
        return Ok((parsed, host));
    }
    if parsed.scheme() != "https" || parsed.port_or_known_default() != Some(443) {
        return Err("CONTROL_PLANE_URL_DISALLOWED".to_owned());
    }
    let expected_host = if is_fallback {
        "assets.eostage.org"
    } else {
        "api.eostage.org"
    };
    if host != expected_host || !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("CONTROL_PLANE_URL_DISALLOWED".to_owned());
    }
    Ok((parsed, host))
}

fn build_telemetry_free_client(
    use_system_proxy: bool,
) -> Result<reqwest::blocking::Client, String> {
    let mut builder = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(CONTROL_PLANE_REQUEST_TIMEOUT_SECS))
        .connect_timeout(Duration::from_secs(8))
        .redirect(RedirectPolicy::none())
        .cookie_store(false)
        .user_agent("EOStage-ControlPlane/1");
    if !use_system_proxy {
        builder = builder.no_proxy();
    }
    builder
        .build()
        .map_err(|_| "CONTROL_PLANE_HTTP_CLIENT_FAILED".to_owned())
}

enum FetchError {
    Transport,
    TooLarge,
}

fn read_response_capped(
    resp: reqwest::blocking::Response,
    max_bytes: usize,
) -> Result<Vec<u8>, FetchError> {
    if let Some(len) = resp.content_length() {
        if len > max_bytes as u64 {
            return Err(FetchError::TooLarge);
        }
    }
    let mut buf = Vec::new();
    let mut chunk_reader = resp.take((max_bytes + 1) as u64);
    chunk_reader
        .read_to_end(&mut buf)
        .map_err(|_| FetchError::Transport)?;
    if buf.len() > max_bytes {
        return Err(FetchError::TooLarge);
    }
    if buf.is_empty() {
        return Err(FetchError::Transport);
    }
    Ok(buf)
}

fn get_with_direct_then_proxy(
    url: &Url,
    if_none_match: Option<&str>,
    accept: &str,
) -> Result<reqwest::blocking::Response, FetchError> {
    // Strictly send zero Authorization, Cookie, or device/installation ID headers.
    let attempt = |use_proxy: bool| -> Result<reqwest::blocking::Response, FetchError> {
        let client = build_telemetry_free_client(use_proxy).map_err(|_| FetchError::Transport)?;
        let mut req = client.get(url.clone()).header(ACCEPT, accept);
        if let Some(etag) = if_none_match.filter(|s| !s.trim().is_empty()) {
            req = req.header(IF_NONE_MATCH, etag.trim());
        }
        req.send().map_err(|_| FetchError::Transport)
    };

    match attempt(false) {
        Ok(resp) => Ok(resp),
        Err(_) => attempt(true),
    }
}

struct OriginTarget<'a> {
    origin: &'a str,
    overlay_path: &'a str,
    sig_path: &'a str,
    is_fallback: bool,
}

enum SingleOriginOutcome {
    Updated {
        overlay: Box<ControlPlaneOverlayV1>,
        raw_json: Vec<u8>,
        raw_sig: Vec<u8>,
        etag: Option<String>,
        host: String,
    },
    NotModified {
        etag: Option<String>,
        host: String,
    },
    /// Cryptographic, expiry, rollback, schema, URL, or size failure.
    /// Caller MUST NOT fall back to another mirror.
    SecurityOrPolicyRejected {
        error_code: String,
        http_status: Option<u16>,
        host: String,
    },
    /// Network or 5xx failure eligible for static fallback mirror.
    TransportOrServerFailure {
        error_code: String,
        http_status: Option<u16>,
        host: String,
    },
}

fn fetch_and_verify_from_origin(
    target: OriginTarget<'_>,
    etag: Option<&str>,
    min_revision: u64,
    config: &ControlPlaneEndpointConfig,
    now_utc: DateTime<Utc>,
) -> SingleOriginOutcome {
    let (overlay_url, host) = match validate_control_plane_url(
        target.origin,
        target.overlay_path,
        target.is_fallback,
        config.allow_test_loopback,
    ) {
        Ok(v) => v,
        Err(code) => {
            return SingleOriginOutcome::SecurityOrPolicyRejected {
                error_code: code,
                http_status: None,
                host: target.origin.to_owned(),
            };
        }
    };
    let (sig_url, _) = match validate_control_plane_url(
        target.origin,
        target.sig_path,
        target.is_fallback,
        config.allow_test_loopback,
    ) {
        Ok(v) => v,
        Err(code) => {
            return SingleOriginOutcome::SecurityOrPolicyRejected {
                error_code: code,
                http_status: None,
                host,
            };
        }
    };

    let resp = match get_with_direct_then_proxy(&overlay_url, etag, "application/json") {
        Ok(r) => r,
        Err(FetchError::Transport) => {
            return SingleOriginOutcome::TransportOrServerFailure {
                error_code: "CONTROL_PLANE_UNREACHABLE".to_owned(),
                http_status: None,
                host,
            };
        }
        Err(FetchError::TooLarge) => {
            return SingleOriginOutcome::SecurityOrPolicyRejected {
                error_code: "OVERLAY_TOO_LARGE".to_owned(),
                http_status: None,
                host,
            };
        }
    };

    let status = resp.status();
    if status == StatusCode::NOT_MODIFIED {
        let new_etag = resp
            .headers()
            .get(ETAG)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
            .or_else(|| etag.map(str::to_owned));
        return SingleOriginOutcome::NotModified {
            etag: new_etag,
            host,
        };
    }
    if status.is_server_error() {
        return SingleOriginOutcome::TransportOrServerFailure {
            error_code: format!("CONTROL_PLANE_HTTP_{}", status.as_u16()),
            http_status: Some(status.as_u16()),
            host,
        };
    }
    if !status.is_success() {
        return SingleOriginOutcome::TransportOrServerFailure {
            error_code: format!("CONTROL_PLANE_HTTP_{}", status.as_u16()),
            http_status: Some(status.as_u16()),
            host,
        };
    }

    let response_etag = resp
        .headers()
        .get(ETAG)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let raw_json = match read_response_capped(resp, MAX_SIGNED_JSON_BYTES) {
        Ok(b) => b,
        Err(FetchError::TooLarge) => {
            return SingleOriginOutcome::SecurityOrPolicyRejected {
                error_code: "OVERLAY_TOO_LARGE".to_owned(),
                http_status: Some(200),
                host,
            };
        }
        Err(_) => {
            return SingleOriginOutcome::TransportOrServerFailure {
                error_code: "CONTROL_PLANE_BODY_READ_FAILED".to_owned(),
                http_status: Some(200),
                host,
            };
        }
    };

    let sig_resp = match get_with_direct_then_proxy(&sig_url, None, "text/plain") {
        Ok(r) => r,
        Err(_) => {
            return SingleOriginOutcome::TransportOrServerFailure {
                error_code: "CONTROL_PLANE_SIG_UNREACHABLE".to_owned(),
                http_status: None,
                host,
            };
        }
    };
    if !sig_resp.status().is_success() {
        return SingleOriginOutcome::TransportOrServerFailure {
            error_code: format!("CONTROL_PLANE_SIG_HTTP_{}", sig_resp.status().as_u16()),
            http_status: Some(sig_resp.status().as_u16()),
            host,
        };
    }
    let raw_sig = match read_response_capped(sig_resp, MAX_SIGNATURE_BYTES) {
        Ok(b) => b,
        Err(FetchError::TooLarge) => {
            return SingleOriginOutcome::SecurityOrPolicyRejected {
                error_code: "OVERLAY_TOO_LARGE".to_owned(),
                http_status: Some(200),
                host,
            };
        }
        Err(_) => {
            return SingleOriginOutcome::TransportOrServerFailure {
                error_code: "CONTROL_PLANE_SIG_READ_FAILED".to_owned(),
                http_status: Some(200),
                host,
            };
        }
    };

    match verify_overlay_pair(
        &raw_json,
        &raw_sig,
        now_utc,
        min_revision,
        config.trusted_keys_override.as_deref(),
    ) {
        Ok(overlay) => SingleOriginOutcome::Updated {
            overlay: Box::new(overlay),
            raw_json,
            raw_sig,
            etag: response_etag,
            host,
        },
        Err(err) => SingleOriginOutcome::SecurityOrPolicyRejected {
            error_code: err.code().to_owned(),
            http_status: Some(200),
            host,
        },
    }
}

/// Manual refresh entrypoint invoked by `shell_refresh_control_plane` (enforces
/// 60-second client-side debounce).
pub fn refresh_now(app_data_dir: &Path) -> ControlPlaneRefreshResult {
    refresh_with_config(app_data_dir, &ControlPlaneEndpointConfig::default(), true)
}

/// Refresh with explicit endpoint/verifier configuration (used by background loop
/// and deterministic loopback E2E tests).
#[doc(hidden)]
pub fn refresh_with_config(
    app_data_dir: &Path,
    config: &ControlPlaneEndpointConfig,
    is_manual: bool,
) -> ControlPlaneRefreshResult {
    let _refresh_guard = match refresh_coordinator_lock().lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    let now_utc = config.now_override.unwrap_or_else(Utc::now);
    let (current, active_expires_at) = {
        let mut guard = match runtime_state().lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        if is_manual && !config.bypass_debounce {
            if let Some(last) = guard.last_manual_refresh {
                if last.elapsed() < Duration::from_secs(CONTROL_PLANE_MANUAL_DEBOUNCE_SECS) {
                    return ControlPlaneRefreshResult {
                        outcome: "debounced".to_owned(),
                        previous_revision: guard.status.applied_revision,
                        upgraded: false,
                        status: guard.status.clone(),
                        error_code: None,
                    };
                }
            }
            guard.last_manual_refresh = Some(Instant::now());
        }
        (guard.status.clone(), guard.active_expires_at)
    };

    let mut meta = load_meta(app_data_dir);
    let min_revision = current.applied_revision.max(meta.applied_revision);
    // Omit If-None-Match when running on the embedded baseline so an expired
    // or evicted cache can never be masked by a CDN/server 304 response.
    let etag_ref = if current.applied_revision > EMBEDDED_OVERLAY_BASELINE_REVISION {
        meta.etag.as_deref()
    } else {
        None
    };

    let mut outcome = fetch_and_verify_from_origin(
        OriginTarget {
            origin: &config.primary_origin,
            overlay_path: &config.primary_overlay_path,
            sig_path: &config.primary_sig_path,
            is_fallback: false,
        },
        etag_ref,
        min_revision,
        config,
        now_utc,
    );

    // Fallback mirror runs strictly on transport / 5xx errors — NEVER on
    // signature, expiry, rollback, schema, URL, or size failures.
    if matches!(
        outcome,
        SingleOriginOutcome::TransportOrServerFailure { .. }
    ) {
        if let Some(fallback_origin) = config.fallback_origin.as_deref() {
            let fallback_outcome = fetch_and_verify_from_origin(
                OriginTarget {
                    origin: fallback_origin,
                    overlay_path: &config.fallback_overlay_path,
                    sig_path: &config.fallback_sig_path,
                    is_fallback: true,
                },
                etag_ref,
                min_revision,
                config,
                now_utc,
            );
            if !matches!(
                fallback_outcome,
                SingleOriginOutcome::TransportOrServerFailure { .. }
            ) {
                outcome = fallback_outcome;
            }
        }
    }

    let now_str = format_rfc3339(now_utc);
    match outcome {
        SingleOriginOutcome::Updated {
            overlay,
            raw_json,
            raw_sig,
            etag,
            host,
        } => {
            let current_floor = meta.applied_revision.max(current_status().applied_revision);
            if overlay.revision < current_floor {
                meta.last_checked_at = Some(now_str.clone());
                meta.last_error_code = Some("OVERLAY_REVISION_ROLLBACK".to_owned());
                let _ = persist_meta(app_data_dir, &meta);
                let mut next_status = current;
                next_status.last_checked_at = Some(now_str);
                next_status.last_error_code = Some("OVERLAY_REVISION_ROLLBACK".to_owned());
                set_status(next_status.clone(), active_expires_at);
                return ControlPlaneRefreshResult {
                    outcome: "kept_cached".to_owned(),
                    previous_revision: min_revision,
                    upgraded: false,
                    status: next_status,
                    error_code: Some("OVERLAY_REVISION_ROLLBACK".to_owned()),
                };
            }

            // Stage & semantically validate all runtime snapshots BEFORE
            // overwriting the last-known-good on-disk cache files.
            let staged = match stage_verified_overlay(&overlay) {
                Ok(staged) => staged,
                Err(apply_err) => {
                    eprintln!("CONTROL_PLANE_APPLY_ERROR err={apply_err}");
                    meta.last_checked_at = Some(now_str.clone());
                    meta.last_error_code = Some("OVERLAY_APPLY_FAILED".to_owned());
                    let _ = persist_meta(app_data_dir, &meta);
                    let mut next_status = current;
                    next_status.last_checked_at = Some(now_str);
                    next_status.last_error_code = Some("OVERLAY_APPLY_FAILED".to_owned());
                    set_status(next_status.clone(), active_expires_at);
                    return ControlPlaneRefreshResult {
                        outcome: "error".to_owned(),
                        previous_revision: min_revision,
                        upgraded: false,
                        status: next_status,
                        error_code: Some("OVERLAY_APPLY_FAILED".to_owned()),
                    };
                }
            };

            // Persist atomically (.sig -> .json -> meta) BEFORE mutating live
            // in-memory registries so disk/rename failures fail closed cleanly.
            let mut next_meta = meta.clone();
            next_meta.etag = etag;
            next_meta.last_checked_at = Some(now_str.clone());
            next_meta.last_updated_at = Some(now_str.clone());
            next_meta.applied_revision = overlay.revision;
            next_meta.source_host = Some(host.clone());
            next_meta.last_http_status = Some(200);
            next_meta.last_error_code = None;
            if let Err(persist_err) =
                persist_verified_overlay(app_data_dir, &raw_json, &raw_sig, &next_meta)
            {
                eprintln!("CONTROL_PLANE_PERSIST_ERROR err={persist_err}");
                let mut next_status = current;
                next_status.last_checked_at = Some(now_str);
                next_status.last_error_code = Some("CONTROL_PLANE_CACHE_PERSIST_FAILED".to_owned());
                set_status(next_status.clone(), active_expires_at);
                return ControlPlaneRefreshResult {
                    outcome: "error".to_owned(),
                    previous_revision: min_revision,
                    upgraded: false,
                    status: next_status,
                    error_code: Some("CONTROL_PLANE_CACHE_PERSIST_FAILED".to_owned()),
                };
            }

            commit_staged_overlay(staged, overlay.revision);

            let expires_at = parse_overlay_expiry(&overlay.expires_at);
            let next_status = ControlPlaneStatus {
                source: "remote".to_owned(),
                applied_revision: overlay.revision,
                last_checked_at: Some(now_str.clone()),
                last_updated_at: Some(now_str),
                source_host: Some(host),
                last_http_status: Some(200),
                last_error_code: None,
                refresh_hint_seconds: overlay.clamped_refresh_hint_seconds(),
                release_notice: overlay
                    .release_notice
                    .as_ref()
                    .map(ControlPlaneReleaseNoticeView::from),
            };
            let upgraded = overlay.revision > min_revision;
            set_status(next_status.clone(), expires_at);
            ControlPlaneRefreshResult {
                outcome: "updated".to_owned(),
                previous_revision: min_revision,
                upgraded,
                status: next_status,
                error_code: None,
            }
        }
        SingleOriginOutcome::NotModified { etag, host } => {
            if active_expires_at.is_some_and(|exp| now_utc > exp) {
                reset_all_overlays_to_embedded();
                let _ = fs::remove_file(overlay_json_path(app_data_dir));
                let _ = fs::remove_file(overlay_sig_path(app_data_dir));
                meta.etag = None;
                meta.last_checked_at = Some(now_str.clone());
                meta.source_host = Some(host.clone());
                meta.last_http_status = Some(304);
                meta.last_error_code = Some("OVERLAY_EXPIRED".to_owned());
                let _ = persist_meta(app_data_dir, &meta);
                let status = fail_closed_status(&meta, "OVERLAY_EXPIRED");
                return ControlPlaneRefreshResult {
                    outcome: "fallback_embedded".to_owned(),
                    previous_revision: min_revision,
                    upgraded: false,
                    status,
                    error_code: Some("OVERLAY_EXPIRED".to_owned()),
                };
            }
            meta.etag = etag;
            meta.last_checked_at = Some(now_str.clone());
            meta.source_host = Some(host.clone());
            meta.last_http_status = Some(304);
            meta.last_error_code = None;
            let _ = persist_meta(app_data_dir, &meta);

            let mut next_status = current;
            next_status.last_checked_at = Some(now_str);
            next_status.source_host = Some(host);
            next_status.last_http_status = Some(304);
            next_status.last_error_code = None;
            set_status(next_status.clone(), active_expires_at);
            ControlPlaneRefreshResult {
                outcome: "not_modified".to_owned(),
                previous_revision: min_revision,
                upgraded: false,
                status: next_status,
                error_code: None,
            }
        }
        SingleOriginOutcome::SecurityOrPolicyRejected {
            error_code,
            http_status,
            host,
        }
        | SingleOriginOutcome::TransportOrServerFailure {
            error_code,
            http_status,
            host,
        } => {
            if active_expires_at.is_some_and(|exp| now_utc > exp) {
                reset_all_overlays_to_embedded();
                let _ = fs::remove_file(overlay_json_path(app_data_dir));
                let _ = fs::remove_file(overlay_sig_path(app_data_dir));
                meta.etag = None;
                meta.last_checked_at = Some(now_str.clone());
                meta.source_host = Some(host.clone());
                meta.last_http_status = http_status;
                meta.last_error_code = Some("OVERLAY_EXPIRED".to_owned());
                let _ = persist_meta(app_data_dir, &meta);
                let status = fail_closed_status(&meta, "OVERLAY_EXPIRED");
                return ControlPlaneRefreshResult {
                    outcome: "fallback_embedded".to_owned(),
                    previous_revision: min_revision,
                    upgraded: false,
                    status,
                    error_code: Some("OVERLAY_EXPIRED".to_owned()),
                };
            }
            meta.last_checked_at = Some(now_str.clone());
            meta.source_host = Some(host.clone());
            meta.last_http_status = http_status;
            meta.last_error_code = Some(error_code.clone());
            let _ = persist_meta(app_data_dir, &meta);

            let mut next_status = current;
            next_status.last_checked_at = Some(now_str);
            next_status.source_host = Some(host);
            next_status.last_http_status = http_status;
            next_status.last_error_code = Some(error_code.clone());
            set_status(next_status.clone(), active_expires_at);

            let outcome_label = if next_status.applied_revision > EMBEDDED_OVERLAY_BASELINE_REVISION
            {
                "kept_cached"
            } else {
                "fallback_embedded"
            };
            ControlPlaneRefreshResult {
                outcome: outcome_label.to_owned(),
                previous_revision: min_revision,
                upgraded: false,
                status: next_status,
                error_code: Some(error_code),
            }
        }
    }
}

fn set_status(status: ControlPlaneStatus, expires_at: Option<DateTime<Utc>>) {
    if let Ok(mut guard) = runtime_state().lock() {
        guard.status = status;
        guard.active_expires_at = expires_at;
    }
}

pub(crate) fn emit_updated_event(
    app: &tauri::AppHandle,
    status: &ControlPlaneStatus,
    previous_revision: u64,
    upgraded: bool,
) {
    let payload = json!({
        "source": status.source,
        "applied_revision": status.applied_revision,
        "previous_revision": previous_revision,
        "upgraded": upgraded,
        "last_checked_at": status.last_checked_at,
        "release_notice": status.release_notice,
    });
    crate::emit_host_event(app, CONTROL_PLANE_EVENT_NAME, payload);
}

fn startup_jitter_duration() -> Duration {
    let span = STARTUP_JITTER_MAX_SECS - STARTUP_JITTER_MIN_SECS + 1;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .subsec_nanos() as u64;
    Duration::from_secs(STARTUP_JITTER_MIN_SECS + (nanos % span))
}

fn remaining_cooldown_secs(app_data_dir: &Path, hint_secs: u64) -> u64 {
    let clamped = hint_secs.clamp(MIN_REFRESH_HINT_SECONDS, MAX_REFRESH_HINT_SECONDS);
    let meta = load_meta(app_data_dir);
    let Some(last_str) = meta.last_checked_at.as_deref() else {
        return 0;
    };
    let Ok(last_dt) = DateTime::parse_from_rfc3339(last_str) else {
        return 0;
    };
    let elapsed = Utc::now().timestamp().saturating_sub(last_dt.timestamp());
    if elapsed < 0 || elapsed as u64 >= clamped {
        0
    } else {
        clamped.saturating_sub(elapsed as u64)
    }
}

/// Start the background refresh loop on a single lightweight named OS thread
/// so `src-tauri` avoids blocking Tokio worker threads or adding a direct
/// `tokio` dependency.
pub fn start_background_refresh_thread(app: tauri::AppHandle, app_data_dir: PathBuf) {
    let _ = std::thread::Builder::new()
        .name("eostage-control-plane".to_owned())
        .spawn(move || {
            std::thread::sleep(startup_jitter_duration());
            loop {
                let hint = current_status()
                    .refresh_hint_seconds
                    .clamp(MIN_REFRESH_HINT_SECONDS, MAX_REFRESH_HINT_SECONDS);
                let cooldown = remaining_cooldown_secs(&app_data_dir, hint);
                if cooldown > 0 {
                    std::thread::sleep(Duration::from_secs(cooldown));
                }
                let result = refresh_with_config(
                    &app_data_dir,
                    &ControlPlaneEndpointConfig::default(),
                    false,
                );
                if result.outcome == "updated"
                    || (result.outcome == "fallback_embedded" && result.previous_revision > 0)
                {
                    emit_updated_event(
                        &app,
                        &result.status,
                        result.previous_revision,
                        result.upgraded,
                    );
                }
                let next_sleep = result
                    .status
                    .refresh_hint_seconds
                    .clamp(MIN_REFRESH_HINT_SECONDS, MAX_REFRESH_HINT_SECONDS);
                std::thread::sleep(Duration::from_secs(next_sleep));
            }
        });
}
