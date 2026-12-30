pub mod catalog;
pub mod quota;
pub mod raster_mosaic;
pub mod recipes;
pub mod reproduce_script;
pub mod resilience;
pub mod script_runner;

use base64::engine::general_purpose::{STANDARD as B64_STD, URL_SAFE_NO_PAD as B64_URL};
use base64::Engine;
use catalog::{
    compare_gee_datasets, curated_science_guidance, dataset_deprecation_info,
    fetch_dataset_stac_bands, known_asset_spatial_bounds, lookup_dataset_profile,
    recommend_gee_dataset_bundle, search_gee_catalog_with_options, verify_gee_dataset,
    CatalogSearchOptions, GeeDatasetProfile,
};
use quota::{
    estimate_job_eecu_seconds, finalize_gee_tracker, flush_pending_profiles, get_gee_quota_status,
    invalidate_quota_cache, GeeCallTracker, GeeLedgerOpKind,
};
#[cfg(test)]
use raster_mosaic::write_geotiff_f32_epsg4326;
use raster_mosaic::{
    decode_npy_tile, plan_chunk_grid, summarize_raster_stats,
    write_geotiff_f32_epsg4326_with_options, ChunkGridPlan, DecodedNpyTile,
    AUTO_CHUNK_CONFIRM_THRESHOLD, CHUNK_TILE_MAX_PX, HARD_MAX_CHUNKS,
};
use ring::rand::SystemRandom;
use ring::signature::{RsaKeyPair, RSA_PKCS1_SHA256};
use script_runner::{
    execute_approved_gee_script, get_script_env_status, inspect_gee_python_script,
    preview_approved_gee_script, sha256_hex,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const GEE_CREDENTIAL_CHANNEL: &str = "gee-credentials";
const DEFAULT_TOKEN_URI: &str = "https://oauth2.googleapis.com/token";
const GEE_SCOPE: &str =
    "https://www.googleapis.com/auth/earthengine https://www.googleapis.com/auth/cloud-platform";

#[derive(Clone, Debug)]
struct CachedBearerToken {
    access_token: String,
    expires_at_epoch: u64,
}

static TOKEN_CACHE: LazyLock<Mutex<HashMap<String, CachedBearerToken>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SavedGeeCredentialMaterial {
    pub project_id: String,
    pub auth_mode: String, // "service_account" | "oauth_token"
    pub client_email: Option<String>,
    pub private_key_pem: Option<String>,
    pub token_uri: String,
    pub oauth_token: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GeeArtifactRecord {
    pub artifact_id: String,
    pub title: String,
    pub dataset_id: String,
    pub operation: String,
    pub bbox: [f64; 4],
    pub start_date: Option<String>,
    pub end_date: Option<String>,
    pub preview_data_url: Option<String>,
    pub before_preview_data_url: Option<String>,
    pub after_preview_data_url: Option<String>,
    pub tile_url_template: Option<String>,
    pub before_tile_url_template: Option<String>,
    pub after_tile_url_template: Option<String>,
    pub output_path: Option<String>,
    pub size_bytes: Option<u64>,
    pub vis_min: f64,
    pub vis_max: f64,
    pub palette: Vec<String>,
    pub unit: String,
    pub stats: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_layer_record: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reproducible_script: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reproducible_script_sha256: Option<String>,
    #[serde(default)]
    pub healing_log: Vec<resilience::HealingEvent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimated_eecu_seconds: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expression_dag: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qa_mask_method: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale_m: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vector_geojson: Option<Value>,
    pub created_at: u64,
}

const MAX_ARTIFACT_CACHE_ENTRIES: usize = 64;

#[derive(Default)]
struct BoundedArtifactCache {
    entries: HashMap<String, GeeArtifactRecord>,
    order: VecDeque<String>,
}

impl BoundedArtifactCache {
    fn insert(&mut self, key: String, record: GeeArtifactRecord) {
        self.order.retain(|existing| existing != &key);
        self.order.push_back(key.clone());
        self.entries.insert(key, record);
        while self.order.len() > MAX_ARTIFACT_CACHE_ENTRIES {
            if let Some(evict) = self.order.pop_front() {
                self.entries.remove(&evict);
            }
        }
    }

    fn get(&mut self, key: &str) -> Option<GeeArtifactRecord> {
        let rec = self.entries.get(key)?.clone();
        self.order.retain(|existing| existing != key);
        self.order.push_back(key.to_owned());
        Some(rec)
    }

    fn remove(&mut self, key: &str) {
        self.entries.remove(key);
        self.order.retain(|existing| existing != key);
    }

    fn retain_not_prefixed(&mut self, prefix: &str) {
        self.entries.retain(|k, _| !k.starts_with(prefix));
        self.order.retain(|k| !k.starts_with(prefix));
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.len()
    }
}

static ARTIFACT_CACHE: LazyLock<Mutex<BoundedArtifactCache>> =
    LazyLock::new(|| Mutex::new(BoundedArtifactCache::default()));

/// Serializes restyle in-place updates against concurrent session delete / turn
/// truncation cleanup so an in-flight `/maps` response can never resurrect a
/// removed artifact or recreate a deleted session directory.
static SESSION_ARTIFACT_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub(super) fn gee_rest_api_base(_app_data_dir: &Path) -> String {
    #[cfg(test)]
    {
        if let Ok(raw) = fs::read_to_string(_app_data_dir.join("gee_credentials.json")) {
            if let Ok(parsed) = serde_json::from_str::<Value>(&raw) {
                if let Some(base) = parsed
                    .get("api_base_url")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|u| u.starts_with("http://127.0.0.1:"))
                {
                    return base.trim_end_matches('/').to_owned();
                }
            }
        }
    }
    "https://earthengine.googleapis.com".to_owned()
}

#[cfg(test)]
std::thread_local! {
    static TEST_GEE_API_BASE_OVERRIDE: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
struct TestGeeApiBaseGuard(Option<String>);

#[cfg(test)]
impl Drop for TestGeeApiBaseGuard {
    fn drop(&mut self) {
        TEST_GEE_API_BASE_OVERRIDE.with(|slot| {
            *slot.borrow_mut() = self.0.take();
        });
    }
}

#[cfg(test)]
fn enter_test_gee_api_base(app_data_dir: &Path) -> TestGeeApiBaseGuard {
    let base = gee_rest_api_base(app_data_dir);
    let override_val = if base.starts_with("http://127.0.0.1:") {
        Some(base)
    } else {
        None
    };
    let prev = TEST_GEE_API_BASE_OVERRIDE
        .with(|slot| std::mem::replace(&mut *slot.borrow_mut(), override_val));
    TestGeeApiBaseGuard(prev)
}

fn active_gee_rest_api_base() -> String {
    #[cfg(test)]
    {
        if let Some(base) = TEST_GEE_API_BASE_OVERRIDE.with(|slot| slot.borrow().clone()) {
            if !base.is_empty() {
                return base;
            }
        }
    }
    "https://earthengine.googleapis.com".to_owned()
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum EffectiveGeeProxy {
    Direct,
    ProxyUrl(String),
    SystemDefault,
}

fn is_supported_http_proxy_url(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("socks5h://")
        || lower.starts_with("socks5://")
        || lower.starts_with("socks4a://")
        || lower.starts_with("socks4://")
}

#[cfg_attr(not(windows), allow(dead_code))]
fn matches_gee_win_proxy_override(override_raw: &str, host: &str) -> bool {
    let h = host.trim().trim_matches(['[', ']']).to_ascii_lowercase();
    if h.is_empty() {
        return false;
    }
    for raw_entry in override_raw.split([';', ',']) {
        let entry = raw_entry.trim().to_ascii_lowercase();
        if entry.is_empty() {
            continue;
        }
        if entry == "<local>" {
            if !h.contains('.') || h == "localhost" || h == "::1" || h.starts_with("127.") {
                return true;
            }
            continue;
        }
        if let Some(suffix) = entry.strip_prefix("*.") {
            if h == suffix || h.ends_with(&format!(".{suffix}")) {
                return true;
            }
        } else if let Some(prefix) = entry.strip_suffix(".*") {
            if h.starts_with(&format!("{prefix}.")) {
                return true;
            }
        } else if h == entry {
            return true;
        }
    }
    false
}

#[cfg_attr(not(windows), allow(dead_code))]
fn parse_windows_registry_gee_proxy(raw: &str, target_host: &str) -> Option<String> {
    let mut enabled = false;
    let mut server = String::new();
    let mut override_raw = String::new();
    for line in raw.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 3 {
            continue;
        }
        let val = parts[2..].join(" ");
        match parts[0] {
            "ProxyEnable" => {
                let clean = val.trim();
                enabled = clean == "0x1" || clean == "1";
            }
            "ProxyServer" => server = val.trim().to_owned(),
            "ProxyOverride" => override_raw = val.trim().to_owned(),
            _ => {}
        }
    }
    if !enabled || server.is_empty() {
        return None;
    }
    if !override_raw.trim().is_empty() && matches_gee_win_proxy_override(&override_raw, target_host)
    {
        return None;
    }
    if !server.contains('=') {
        let lower = server.to_ascii_lowercase();
        if is_supported_http_proxy_url(&lower) {
            return Some(server);
        }
        if !lower.contains("://") {
            return Some(format!("http://{server}"));
        }
        return None;
    }
    let mut https_addr: Option<String> = None;
    let mut http_addr: Option<String> = None;
    let mut socks_addr: Option<String> = None;
    for seg in server.split(';') {
        if let Some((proto, addr)) = seg.split_once('=') {
            let p = proto.trim().to_ascii_lowercase();
            let a = addr.trim();
            if a.is_empty() {
                continue;
            }
            if p == "https" {
                https_addr = Some(a.to_owned());
            } else if p == "http" {
                http_addr = Some(a.to_owned());
            } else if p == "socks" || p == "socks5" || p == "socks5h" {
                socks_addr = Some(a.to_owned());
            }
        }
    }
    if let Some(chosen) = https_addr.or(http_addr) {
        let lower = chosen.to_ascii_lowercase();
        return if is_supported_http_proxy_url(&lower) {
            Some(chosen)
        } else if !lower.contains("://") {
            Some(format!("http://{chosen}"))
        } else {
            None
        };
    }
    if let Some(chosen) = socks_addr {
        let lower = chosen.to_ascii_lowercase();
        return if is_supported_http_proxy_url(&lower) {
            Some(chosen)
        } else if !lower.contains("://") {
            Some(format!("socks5h://{chosen}"))
        } else {
            None
        };
    }
    None
}

fn resolve_effective_gee_proxy(app_data_dir: &Path) -> EffectiveGeeProxy {
    // 1. Resolve per-channel policy for GEE from `network-settings.json`
    //    (defaults to System proxy even when global mode is Direct).
    let parsed = insar_core::ParsedNetworkProxyFile::load_from_app_data_dir(app_data_dir);
    if parsed.test_loopback {
        return EffectiveGeeProxy::Direct;
    }
    match insar_core::resolve_channel_proxy(&parsed, insar_core::NetworkSourceChannel::Gee) {
        insar_core::ResolvedProxyPolicy::Direct => return EffectiveGeeProxy::Direct,
        insar_core::ResolvedProxyPolicy::Manual(url) => {
            if is_supported_http_proxy_url(&url) {
                return EffectiveGeeProxy::ProxyUrl(url);
            }
        }
        insar_core::ResolvedProxyPolicy::System => {}
    }

    // 2. Check process environment variables (supports HTTP/HTTPS and SOCKS5/SOCKS5H)
    for key in [
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
        "ALL_PROXY",
        "all_proxy",
    ] {
        if let Ok(val) = std::env::var(key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() && is_supported_http_proxy_url(trimmed) {
                return EffectiveGeeProxy::ProxyUrl(trimmed.to_owned());
            }
        }
    }

    // 3. On macOS, inspect `scutil --proxy` and pick HTTP/HTTPS proxy explicitly so reqwest's
    //    `system-proxy` never collides with a dual HTTP+SOCKS system configuration.
    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = std::process::Command::new("/usr/sbin/scutil")
            .arg("--proxy")
            .output()
        {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout);
                let mut https_enable = false;
                let mut https_host = String::new();
                let mut https_port = String::new();
                let mut http_enable = false;
                let mut http_host = String::new();
                let mut http_port = String::new();
                for line in text.lines() {
                    let parts: Vec<&str> = line.split(':').map(str::trim).collect();
                    if parts.len() == 2 {
                        match parts[0] {
                            "HTTPSEnable" => https_enable = parts[1] == "1",
                            "HTTPSProxy" => https_host = parts[1].to_owned(),
                            "HTTPSPort" => https_port = parts[1].to_owned(),
                            "HTTPEnable" => http_enable = parts[1] == "1",
                            "HTTPProxy" => http_host = parts[1].to_owned(),
                            "HTTPPort" => http_port = parts[1].to_owned(),
                            _ => {}
                        }
                    }
                }
                if https_enable && !https_host.is_empty() && !https_port.is_empty() {
                    return EffectiveGeeProxy::ProxyUrl(format!(
                        "http://{https_host}:{https_port}"
                    ));
                }
                if http_enable && !http_host.is_empty() && !http_port.is_empty() {
                    return EffectiveGeeProxy::ProxyUrl(format!("http://{http_host}:{http_port}"));
                }
            }
        }
    }

    // 4. On Windows, inspect HKCU Internet Settings so the active Windows system proxy
    //    is honored reliably even when env vars are unset.
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        if let Ok(out) = std::process::Command::new("reg")
            .args([
                "query",
                r"HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
        {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout);
                if let Some(url) = parse_windows_registry_gee_proxy(&text, "oauth2.googleapis.com")
                {
                    return EffectiveGeeProxy::ProxyUrl(url);
                }
            }
        }
    }

    EffectiveGeeProxy::SystemDefault
}

/// Read configured proxy URL from EOStage `network-settings.json`, environment variables,
/// or macOS active system proxy (`scutil --proxy`).
pub fn detect_effective_proxy_url(app_data_dir: &Path) -> Option<String> {
    match resolve_effective_gee_proxy(app_data_dir) {
        EffectiveGeeProxy::ProxyUrl(url) => Some(url),
        EffectiveGeeProxy::Direct | EffectiveGeeProxy::SystemDefault => None,
    }
}

pub(super) fn is_gee_proxy_explicitly_direct(app_data_dir: &Path) -> bool {
    matches!(
        resolve_effective_gee_proxy(app_data_dir),
        EffectiveGeeProxy::Direct
    )
}

pub fn build_gee_http_client(
    app_data_dir: &Path,
    timeout_secs: u64,
) -> Result<reqwest::blocking::Client, String> {
    let mut builder = reqwest::blocking::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(timeout_secs.clamp(10, 180)))
        .user_agent("EOStage-GeeCloudSuite/1.0");

    match resolve_effective_gee_proxy(app_data_dir) {
        EffectiveGeeProxy::Direct => {
            builder = builder.no_proxy();
        }
        EffectiveGeeProxy::ProxyUrl(proxy_url) => {
            builder = builder.no_proxy();
            if let Ok(px) = reqwest::Proxy::all(&proxy_url) {
                let px = px.no_proxy(reqwest::NoProxy::from_string("127.0.0.1,localhost,::1"));
                builder = builder.proxy(px);
            }
        }
        EffectiveGeeProxy::SystemDefault => {}
    }

    builder
        .build()
        .map_err(|e| format!("GEE_HTTP_CLIENT_INIT_FAILED: {e}"))
}

// ============================================================================
// Credential Vault Resolution + Pure-Rust RS256 OAuth2 Token Minting
// ============================================================================

pub fn invalidate_gee_runtime_caches() {
    if let Ok(mut cache) = TOKEN_CACHE.lock() {
        cache.clear();
    }
    invalidate_quota_cache();
}

fn parse_credential_payload(
    raw_secret: &str,
    fallback_project_id: Option<&str>,
) -> Result<SavedGeeCredentialMaterial, String> {
    let trimmed = raw_secret.trim();
    if trimmed.is_empty() {
        return Err("GEE_CREDENTIAL_EMPTY: 凭据内容为空".to_owned());
    }

    if let Ok(doc) = serde_json::from_str::<Value>(trimmed) {
        // Case A: Envelope JSON {"project_id", "auth_mode", "secret", "client_email"}
        if let Some(inner_secret) = doc.get("secret").and_then(Value::as_str) {
            let env_proj = doc
                .get("project_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or(fallback_project_id);
            let auth_mode = doc
                .get("auth_mode")
                .and_then(Value::as_str)
                .unwrap_or("service_account");
            if auth_mode == "oauth_token" && !inner_secret.trim_start().starts_with('{') {
                let pid = env_proj.ok_or_else(|| {
                    "GEE_PROJECT_ID_MISSING: 使用 OAuth 访问令牌时必须填写 Google Cloud Project ID"
                        .to_owned()
                })?;
                return Ok(SavedGeeCredentialMaterial {
                    project_id: pid.to_owned(),
                    auth_mode: "oauth_token".to_owned(),
                    client_email: None,
                    private_key_pem: None,
                    token_uri: DEFAULT_TOKEN_URI.to_owned(),
                    oauth_token: Some(inner_secret.trim().to_owned()),
                });
            }
            return parse_credential_payload(inner_secret, env_proj);
        }

        let resolved_json_pid = fallback_project_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                doc.get("project_id")
                    .or_else(|| doc.get("quota_project_id"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            });
        let raw_token_uri = doc
            .get("token_uri")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let token_uri = match raw_token_uri {
            Some(tu) => crate::geodata_tools::validate_gee_token_uri(tu)?,
            None => DEFAULT_TOKEN_URI.to_owned(),
        };

        // Case B1: Direct access_token JSON
        if let Some(tok) = doc
            .get("access_token")
            .or_else(|| doc.get("token"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let pid = resolved_json_pid.ok_or_else(|| {
                "GEE_PROJECT_ID_MISSING: 未找到 Google Cloud Project ID".to_owned()
            })?;
            return Ok(SavedGeeCredentialMaterial {
                project_id: pid.to_owned(),
                auth_mode: "oauth_token".to_owned(),
                client_email: None,
                private_key_pem: None,
                token_uri: token_uri.to_owned(),
                oauth_token: Some(tok.to_owned()),
            });
        }

        // Case B2: Google ADC / Earth Engine CLI `authorized_user` OAuth JSON (`refresh_token`)
        if doc
            .get("refresh_token")
            .and_then(Value::as_str)
            .map(str::trim)
            .is_some_and(|s| !s.is_empty())
        {
            let pid = resolved_json_pid.ok_or_else(|| {
                "GEE_PROJECT_ID_MISSING: 未找到 Google Cloud Project ID".to_owned()
            })?;
            return Ok(SavedGeeCredentialMaterial {
                project_id: pid.to_owned(),
                auth_mode: "authorized_user".to_owned(),
                client_email: None,
                private_key_pem: None,
                token_uri: token_uri.to_owned(),
                oauth_token: Some(trimmed.to_owned()),
            });
        }

        // Case B3: Direct Google Cloud Service Account JSON
        let private_key = doc
            .get("private_key")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| s.contains("PRIVATE KEY"))
            .ok_or_else(|| {
                "GEE_SA_PRIVATE_KEY_MISSING: Service Account JSON 缺少有效的 private_key 字段"
                    .to_owned()
            })?;
        let client_email = doc
            .get("client_email")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| s.contains('@'))
            .ok_or_else(|| {
                "GEE_SA_CLIENT_EMAIL_MISSING: Service Account JSON 缺少有效的 client_email 字段"
                    .to_owned()
            })?;
        let project_id = resolved_json_pid
            .ok_or_else(|| "GEE_PROJECT_ID_MISSING: 未找到 Google Cloud Project ID".to_owned())?;

        return Ok(SavedGeeCredentialMaterial {
            project_id: project_id.to_owned(),
            auth_mode: "service_account".to_owned(),
            client_email: Some(client_email.to_owned()),
            private_key_pem: Some(private_key.to_owned()),
            token_uri: token_uri.to_owned(),
            oauth_token: None,
        });
    }

    // Case C: Bare OAuth2 access token (e.g. ya29....)
    let pid = fallback_project_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            "GEE_PROJECT_ID_MISSING: 使用 OAuth 访问令牌时必须填写 Google Cloud Project ID"
                .to_owned()
        })?;
    Ok(SavedGeeCredentialMaterial {
        project_id: pid.to_owned(),
        auth_mode: "oauth_token".to_owned(),
        client_email: None,
        private_key_pem: None,
        token_uri: DEFAULT_TOKEN_URI.to_owned(),
        oauth_token: Some(trimmed.trim_start_matches("Bearer ").trim().to_owned()),
    })
}

pub fn load_saved_gee_credentials(
    app_data_dir: &Path,
) -> Result<Option<SavedGeeCredentialMaterial>, String> {
    if crate::geodata_tools::is_isolated_empty_keychain_mode() {
        return Ok(None);
    }

    let meta_path = app_data_dir.join("gee_credentials.json");
    let meta_doc: Option<Value> = fs::read_to_string(&meta_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok());
    let fallback_pid = meta_doc
        .as_ref()
        .and_then(|d| d.get("project_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    // 1. Scoped keyring lookup (`gee-proj-{project_id}`) when metadata specifies `project_id`
    if let Some(pid) = fallback_pid {
        if let Some(sec) = crate::geodata_tools::resolve_gee_keyring_secret_for_project(pid) {
            if !sec.trim().is_empty() {
                return parse_credential_payload(&sec, Some(pid)).map(Some);
            }
        }
    }

    // 2. Primary bundle in system credential store (`gee-credentials`).
    // Under `#[cfg(test)]`, never read ambient host Keychain/vault unless explicitly copied into `app_data_dir`.
    #[cfg(not(test))]
    {
        if let Some((k_proj, _k_mode, k_sec, _k_email)) =
            crate::geodata_tools::resolve_gee_keyring_bundle()
        {
            if !k_sec.trim().is_empty() {
                let eff_pid = fallback_pid.or(Some(k_proj.as_str()));
                return parse_credential_payload(&k_sec, eff_pid).map(Some);
            }
        }
        if let Ok(Some(raw_secret)) =
            insar_download::with_desktop_agent_model_key(GEE_CREDENTIAL_CHANNEL, |s| s.to_owned())
        {
            if !raw_secret.trim().is_empty() {
                return parse_credential_payload(&raw_secret, fallback_pid).map(Some);
            }
        }
        if let Ok(Some((ee_pid, raw_secret))) =
            insar_download::read_active_legacy_earthengine_entry()
        {
            if !raw_secret.trim().is_empty() {
                let eff_pid = fallback_pid.or(ee_pid.as_deref());
                return parse_credential_payload(&raw_secret, eff_pid).map(Some);
            }
        }
    }

    // 3. Fallback when vault file sits directly inside `app_data_dir`
    //    (transparently reads both legacy plaintext and encrypted macOS vaults).
    let local_vault = app_data_dir.join("credentials-vault.v1.json");
    if local_vault.is_file() {
        if let Ok(Some(vdoc)) = insar_download::read_local_vault_map_readonly(&local_vault) {
            if let Some(raw_secret) = fallback_pid
                .and_then(|pid| {
                    vdoc.get(format!("eostage:agent-model:gee-proj-{pid}"))
                        .and_then(|m| m.get(format!("gee-proj-{pid}")))
                        .and_then(Value::as_str)
                })
                .or_else(|| {
                    vdoc.get("eostage:agent-model:gee-credentials")
                        .and_then(|m| m.get("gee-credentials"))
                        .and_then(Value::as_str)
                })
                .or_else(|| {
                    vdoc.get("eostage:earthengine")
                        .and_then(|m| m.get("secret"))
                        .and_then(Value::as_str)
                })
            {
                let v_pid = fallback_pid.or_else(|| {
                    vdoc.get("eostage:earthengine")
                        .and_then(|m| m.get("project_id"))
                        .and_then(Value::as_str)
                });
                return parse_credential_payload(raw_secret, v_pid).map(Some);
            }
        }
    }

    Ok(None)
}

pub fn save_gee_credentials(
    app_data_dir: &Path,
    project_id_input: Option<&str>,
    raw_secret_input: &str,
) -> Result<Value, String> {
    if crate::geodata_tools::is_isolated_empty_keychain_mode() {
        return Err(
            "GEE_ISOLATED_EMPTY_KEYCHAIN_READONLY: 当前处于空钥匙串隔离测试模式，禁止修改或覆盖本机凭据"
                .to_owned(),
        );
    }
    let parsed = parse_credential_payload(raw_secret_input, project_id_input)?;
    let envelope = json!({
        "project_id": parsed.project_id,
        "auth_mode": parsed.auth_mode,
        "client_email": parsed.client_email,
        "secret": raw_secret_input.trim(),
    });
    let envelope_str =
        serde_json::to_string(&envelope).map_err(|e| format!("GEE_SERIALIZE_ERR: {e}"))?;

    insar_download::store_desktop_agent_model_key(GEE_CREDENTIAL_CHANNEL, &envelope_str)
        .map_err(|e| format!("GEE_CREDENTIAL_STORE_ERR: {}", e.code()))?;
    let _ = insar_download::store_desktop_agent_model_key(
        &format!("gee-proj-{}", parsed.project_id),
        raw_secret_input.trim(),
    );

    // Save secret-free metadata file in app_data_dir atomically (symlink-safe)
    let meta = json!({
        "configured": true,
        "project_id": parsed.project_id,
        "auth_mode": parsed.auth_mode,
        "client_email": parsed.client_email,
        "updated_at": now_epoch_secs(),
    });
    let meta_path = app_data_dir.join("gee_credentials.json");
    let _ = crate::geodata_tools::atomic_write_bytes_exclusive(
        &meta_path,
        &serde_json::to_vec_pretty(&meta).unwrap_or_default(),
        "GEE_CRED_META",
    );

    // Invalidate token and quota caches so new key takes effect immediately
    invalidate_gee_runtime_caches();

    Ok(json!({
        "ok": true,
        "configured": true,
        "gee_ready": true,
        "project_id": parsed.project_id,
        "auth_mode": parsed.auth_mode,
        "client_email": parsed.client_email,
    }))
}

pub fn clear_gee_credentials(app_data_dir: &Path) -> Result<Value, String> {
    if crate::geodata_tools::is_isolated_empty_keychain_mode() {
        return Err(
            "GEE_ISOLATED_EMPTY_KEYCHAIN_READONLY: 当前处于空钥匙串隔离测试模式，禁止清除本机凭据"
                .to_owned(),
        );
    }
    if let Ok(Some(existing)) = load_saved_gee_credentials(app_data_dir) {
        let _ = insar_download::delete_desktop_agent_model_key(&format!(
            "gee-proj-{}",
            existing.project_id
        ));
    }
    let _ = insar_download::delete_desktop_agent_model_key(GEE_CREDENTIAL_CHANNEL);
    let _ = insar_download::clear_active_legacy_earthengine_entry();
    let _ = fs::remove_file(app_data_dir.join("gee_credentials.json"));
    crate::geodata_tools::scrub_gee_entries_from_local_vault(app_data_dir);
    invalidate_gee_runtime_caches();
    Ok(json!({
        "ok": true,
        "configured": false,
        "gee_ready": false,
    }))
}

pub fn gee_account_status(app_data_dir: &Path) -> Value {
    match load_saved_gee_credentials(app_data_dir) {
        Ok(Some(mat)) => json!({
            "ok": true,
            "configured": true,
            "gee_ready": true,
            "project_id": mat.project_id,
            "auth_mode": mat.auth_mode,
            "client_email": mat.client_email,
        }),
        Ok(None) => json!({
            "ok": true,
            "configured": false,
            "gee_ready": false,
            "project_id": null,
            "auth_mode": null,
            "client_email": null,
        }),
        Err(err) => json!({
            "ok": false,
            "configured": false,
            "gee_ready": false,
            "error": err,
        }),
    }
}

fn parse_pkcs8_pem_der(pem: &str) -> Result<Vec<u8>, String> {
    let mut b64 = String::with_capacity(pem.len());
    for line in pem.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with("-----BEGIN") || t.starts_with("-----END") {
            continue;
        }
        b64.push_str(t);
    }
    B64_STD
        .decode(b64.as_bytes())
        .map_err(|e| format!("GEE_PEM_BASE64_INVALID: Service Account 私钥解码失败: {e}"))
}

fn sign_service_account_jwt(
    client_email: &str,
    private_key_pem: &str,
    token_uri: &str,
) -> Result<String, String> {
    let pkcs8_der = parse_pkcs8_pem_der(private_key_pem)?;
    let key_pair = RsaKeyPair::from_pkcs8(&pkcs8_der)
        .map_err(|_| "GEE_RSA_PKCS8_INVALID: 无法解析 PKCS#8 RSA 私钥".to_owned())?;

    let now = now_epoch_secs();
    let header_b64 = B64_URL.encode(br#"{"alg":"RS256","typ":"JWT"}"#);
    let claims = json!({
        "iss": client_email,
        "scope": GEE_SCOPE,
        "aud": token_uri,
        "iat": now,
        "exp": now + 3600,
    });
    let claims_bytes =
        serde_json::to_vec(&claims).map_err(|e| format!("GEE_JWT_CLAIMS_ERR: {e}"))?;
    let claims_b64 = B64_URL.encode(&claims_bytes);
    let signing_input = format!("{header_b64}.{claims_b64}");

    let rng = SystemRandom::new();
    let mut sig = vec![0u8; key_pair.public().modulus_len()];
    key_pair
        .sign(&RSA_PKCS1_SHA256, &rng, signing_input.as_bytes(), &mut sig)
        .map_err(|_| "GEE_RSA_SIGN_FAILED: Service Account JWT 签名失败".to_owned())?;
    let sig_b64 = B64_URL.encode(&sig);

    Ok(format!("{signing_input}.{sig_b64}"))
}

pub fn resolve_gee_access_token(
    app_data_dir: &Path,
    client: &reqwest::blocking::Client,
    override_mat: Option<&SavedGeeCredentialMaterial>,
) -> Result<(String, String), String> {
    let owned_mat;
    let mat = if let Some(m) = override_mat {
        m
    } else {
        owned_mat = load_saved_gee_credentials(app_data_dir)?.ok_or_else(|| {
            "GEE_ACCOUNT_NOT_CONFIGURED: 尚未配置 Google Earth Engine 账号，请在「偏好设置 → 数据服务账号 → Google Earth Engine」中填入 Service Account JSON 密钥".to_owned()
        })?;
        &owned_mat
    };

    if mat.auth_mode == "oauth_token" {
        let tok = mat
            .oauth_token
            .as_deref()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "GEE_OAUTH_TOKEN_EMPTY: OAuth 访问令牌为空".to_owned())?;
        return Ok((mat.project_id.clone(), tok.to_owned()));
    }

    if mat.auth_mode == "authorized_user" {
        let raw_json = mat
            .oauth_token
            .as_deref()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "GEE_OAUTH_TOKEN_EMPTY: authorized_user JSON 为空".to_owned())?;
        let cache_key = format!("authorized_user:{}", mat.project_id);
        let now = now_epoch_secs();
        if let Ok(guard) = TOKEN_CACHE.lock() {
            if let Some(cached) = guard.get(&cache_key) {
                if cached.expires_at_epoch > now + 120 {
                    return Ok((mat.project_id.clone(), cached.access_token.clone()));
                }
            }
        }
        let tok = crate::geodata_tools::resolve_gee_bearer_token(app_data_dir, client, raw_json)?;
        if let Ok(mut guard) = TOKEN_CACHE.lock() {
            guard.insert(
                cache_key,
                CachedBearerToken {
                    access_token: tok.clone(),
                    expires_at_epoch: now + 3000,
                },
            );
        }
        return Ok((mat.project_id.clone(), tok));
    }

    let email = mat
        .client_email
        .as_deref()
        .ok_or_else(|| "GEE_CLIENT_EMAIL_MISSING".to_owned())?;
    let pem = mat
        .private_key_pem
        .as_deref()
        .ok_or_else(|| "GEE_PRIVATE_KEY_MISSING".to_owned())?;
    let cache_key = format!("{}:{email}", mat.project_id);
    let now = now_epoch_secs();

    if let Ok(guard) = TOKEN_CACHE.lock() {
        if let Some(cached) = guard.get(&cache_key) {
            if cached.expires_at_epoch > now + 120 {
                return Ok((mat.project_id.clone(), cached.access_token.clone()));
            }
        }
    }

    let safe_token_uri =
        crate::geodata_tools::validate_gee_token_uri_for_dir(app_data_dir, &mat.token_uri)?;
    let jwt = sign_service_account_jwt(email, pem, &safe_token_uri)?;
    let retry_delays_ms: [Option<u64>; 3] = [Some(250), Some(600), None];
    let mut status_code = 0_u16;
    let mut raw_bytes = Vec::new();
    let mut last_net_err: Option<String> = None;

    for retry_delay in retry_delays_ms {
        // Send OAuth2 token exchange directly through `client` (`build_gee_http_client`)
        // so proxied requests issue `CONNECT oauth2.googleapis.com:443` with remote DNS
        // resolution instead of local DNS pre-resolution / IP-pinning.
        match client
            .post(&safe_token_uri)
            .form(&[
                ("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"),
                ("assertion", jwt.as_str()),
            ])
            .send()
            .map_err(|e| format!("GEE_OAUTH_TOKEN_EXCHANGE_REQUEST_FAILED ({safe_token_uri}): {e}"))
        {
            Ok(resp) => {
                let st = resp.status().as_u16();
                match crate::geodata_tools::read_text_response_bounded(
                    resp,
                    16 * 1024 * 1024,
                    "GEE_OAUTH_RESPONSE",
                ) {
                    Ok(text) => {
                        status_code = st;
                        raw_bytes = text.into_bytes();
                        last_net_err = None;
                        if let (502..=504, Some(delay_ms)) = (st, retry_delay) {
                            std::thread::sleep(Duration::from_millis(delay_ms));
                            continue;
                        }
                        break;
                    }
                    Err(e) => {
                        last_net_err = Some(format!("GEE_OAUTH_RESPONSE_READ_ERROR: {e}"));
                        if let Some(delay_ms) = retry_delay {
                            std::thread::sleep(Duration::from_millis(delay_ms));
                            continue;
                        }
                    }
                }
            }
            Err(e) => {
                last_net_err = Some(format!(
                    "GEE_OAUTH_TOKEN_EXCHANGE_NETWORK_ERROR: 无法连接 Google OAuth2 服务（请检查网络或代理设置）: {e}"
                ));
                if let Some(delay_ms) = retry_delay {
                    std::thread::sleep(Duration::from_millis(delay_ms));
                    continue;
                }
            }
        }
    }

    if let Some(err_msg) = last_net_err {
        return Err(err_msg);
    }

    if !(200..300).contains(&status_code) {
        let desc = serde_json::from_slice::<Value>(&raw_bytes)
            .ok()
            .and_then(|body| {
                body["error_description"]
                    .as_str()
                    .or_else(|| body["error"].as_str())
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| {
                let txt = String::from_utf8_lossy(&raw_bytes);
                let trimmed = txt.trim();
                if trimmed.is_empty() {
                    "未知鉴权错误".to_owned()
                } else {
                    trimmed.chars().take(240).collect()
                }
            });
        return Err(format!(
            "GEE_OAUTH_EXCHANGE_REJECTED (HTTP {status_code}): {desc}"
        ));
    }

    let body: Value = serde_json::from_slice(&raw_bytes)
        .map_err(|e| format!("GEE_OAUTH_RESPONSE_PARSE_ERROR: {e}"))?;

    let access_token = body["access_token"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "GEE_OAUTH_NO_ACCESS_TOKEN: Google 未返回 access_token".to_owned())?
        .to_owned();
    let expires_in = body["expires_in"].as_u64().unwrap_or(3600);

    if let Ok(mut guard) = TOKEN_CACHE.lock() {
        guard.insert(
            cache_key,
            CachedBearerToken {
                access_token: access_token.clone(),
                expires_at_epoch: now + expires_in,
            },
        );
    }

    Ok((mat.project_id.clone(), access_token))
}

// ============================================================================
// Google Earth Engine REST API v1 Expression DAG Builder & Callers
// ============================================================================

#[derive(Default, Clone, Debug)]
struct ExprBuilder {
    next_id: usize,
    values: serde_json::Map<String, Value>,
}

const CLOUD_SCORE_PLUS_ASSET_ID: &str = "GOOGLE/CLOUD_SCORE_PLUS/V1/S2_HARMONIZED";
const CLOUD_SCORE_PLUS_MIN_CDF: f64 = 0.60;
const CLOUD_SCORE_PLUS_AUTO_START_DATE: &str = "2018-01-01";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CloudMaskStrategy {
    S2CloudScorePlus,
    S2Scl,
    LandsatQaPixel { has_cirrus_bit: bool },
    None,
}

fn is_s2_sr_asset(asset_id: &str) -> bool {
    let upper = asset_id.trim().to_ascii_uppercase();
    upper == "COPERNICUS/S2_SR"
        || upper == "COPERNICUS/S2_SR_HARMONIZED"
        || upper.starts_with("COPERNICUS/S2_SR/")
        || upper.starts_with("COPERNICUS/S2_SR_HARMONIZED/")
}

fn is_landsat_c2_l2_asset(asset_id: &str) -> bool {
    let upper = asset_id.trim().to_ascii_uppercase();
    upper.starts_with("LANDSAT/") && upper.contains("/C02/") && upper.contains("_L2")
}

fn is_landsat_l8_l9_c2_l2(asset_id: &str) -> bool {
    let upper = asset_id.trim().to_ascii_uppercase();
    is_landsat_c2_l2_asset(asset_id) && (upper.contains("LC08") || upper.contains("LC09"))
}

fn is_landsat_l5_l7_c2_l2(asset_id: &str) -> bool {
    let upper = asset_id.trim().to_ascii_uppercase();
    is_landsat_c2_l2_asset(asset_id) && (upper.contains("LT05") || upper.contains("LE07"))
}

fn is_s1_grd_asset(asset_id: &str) -> bool {
    let upper = asset_id.trim().to_ascii_uppercase();
    upper == "COPERNICUS/S1_GRD" || upper.starts_with("COPERNICUS/S1_GRD/")
}

fn is_modis_veg_asset(asset_id: &str) -> bool {
    let upper = asset_id.trim().to_ascii_uppercase();
    upper.contains("MOD13Q1") || upper.contains("MYD13Q1")
}

fn is_modis_lst_asset(asset_id: &str) -> bool {
    let upper = asset_id.trim().to_ascii_uppercase();
    upper.contains("MOD11A1") || upper.contains("MYD11A1")
}

fn is_hls_asset(asset_id: &str) -> bool {
    let upper = asset_id.trim().to_ascii_uppercase();
    upper.starts_with("NASA/HLS/")
}

fn is_pre_cs_plus_date(start_date: Option<&str>) -> bool {
    let Some(raw) = start_date.map(str::trim).filter(|s| s.len() >= 10) else {
        return false;
    };
    let date_prefix = &raw[..10];
    date_prefix < CLOUD_SCORE_PLUS_AUTO_START_DATE
}

pub(crate) fn resolve_cloud_mask_strategy(
    asset_id: &str,
    requested_mode: Option<&str>,
    start_date: Option<&str>,
) -> Result<(CloudMaskStrategy, &'static str), String> {
    let mode = requested_mode
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("auto")
        .to_ascii_lowercase();

    match mode.as_str() {
        "none" => Ok((CloudMaskStrategy::None, "none")),
        "cs_plus" => {
            if !is_s2_sr_asset(asset_id) {
                return Err(format!(
                    "INCOMPATIBLE_CLOUD_MASK_MODE: cloud_mask_mode=cs_plus 仅适用于 Sentinel-2 SR 数据集，当前为 {asset_id}"
                ));
            }
            Ok((CloudMaskStrategy::S2CloudScorePlus, "cs_plus_cdf>=0.60"))
        }
        "scl" => {
            if !is_s2_sr_asset(asset_id) {
                return Err(format!(
                    "INCOMPATIBLE_CLOUD_MASK_MODE: cloud_mask_mode=scl 仅适用于 Sentinel-2 SR 数据集，当前为 {asset_id}"
                ));
            }
            Ok((CloudMaskStrategy::S2Scl, "s2_scl"))
        }
        "qa_pixel" => {
            if !is_landsat_c2_l2_asset(asset_id) {
                return Err(format!(
                    "INCOMPATIBLE_CLOUD_MASK_MODE: cloud_mask_mode=qa_pixel 仅适用于 Landsat C2 L2 数据集，当前为 {asset_id}"
                ));
            }
            Ok((
                CloudMaskStrategy::LandsatQaPixel {
                    has_cirrus_bit: is_landsat_l8_l9_c2_l2(asset_id),
                },
                "landsat_qa_pixel",
            ))
        }
        "auto" => {
            if is_s2_sr_asset(asset_id) {
                if is_pre_cs_plus_date(start_date) {
                    Ok((CloudMaskStrategy::S2Scl, "s2_scl"))
                } else {
                    Ok((CloudMaskStrategy::S2CloudScorePlus, "cs_plus_cdf>=0.60"))
                }
            } else if is_landsat_c2_l2_asset(asset_id) {
                Ok((
                    CloudMaskStrategy::LandsatQaPixel {
                        has_cirrus_bit: is_landsat_l8_l9_c2_l2(asset_id),
                    },
                    "landsat_qa_pixel",
                ))
            } else {
                Ok((CloudMaskStrategy::None, "none"))
            }
        }
        other => Err(format!(
            "INVALID_CLOUD_MASK_MODE: 不支持的去云模式 `{other}`（支持 auto, cs_plus, scl, qa_pixel, none）"
        )),
    }
}

fn resolve_sar_linear_power(asset_id: &str, requested: Option<bool>) -> bool {
    is_s1_grd_asset(asset_id) && requested.unwrap_or(true)
}

fn is_two_period_only_index(index_name: &str) -> bool {
    matches!(index_name, "dNBR" | "RdNBR" | "S1_FLOOD")
}

impl ExprBuilder {
    fn new() -> Self {
        Self::default()
    }

    fn alloc(&mut self, node_val: Value) -> String {
        let id = self.next_id.to_string();
        self.next_id += 1;
        self.values.insert(id.clone(), node_val);
        id
    }

    fn constant(&mut self, v: Value) -> String {
        self.alloc(json!({ "constantValue": v }))
    }

    fn arg_ref(&mut self, name: &str) -> String {
        self.alloc(json!({ "argumentReference": name }))
    }

    fn call(&mut self, func_name: &str, args: &[(&str, &str)]) -> String {
        let mut arg_map = serde_json::Map::new();
        for (k, ref_id) in args {
            arg_map.insert((*k).to_owned(), json!({ "valueReference": *ref_id }));
        }
        self.alloc(json!({
            "functionInvocationValue": {
                "functionName": func_name,
                "arguments": arg_map,
            }
        }))
    }

    fn map_collection<F>(&mut self, col_node: &str, build_body: F) -> String
    where
        F: FnOnce(&mut Self, &str) -> String,
    {
        let var_name = format!("_MAPPING_VAR_{}", self.next_id);
        let arg_node = self.arg_ref(&var_name);
        let body_id = build_body(self, &arg_node);
        let fn_def = self.alloc(json!({
            "functionDefinitionValue": {
                "argumentNames": [var_name],
                "body": body_id,
            }
        }));
        self.call(
            "Collection.map",
            &[("collection", col_node), ("baseAlgorithm", &fn_def)],
        )
    }

    fn apply_cloud_mask(&mut self, col_node: &str, strategy: CloudMaskStrategy) -> String {
        match strategy {
            CloudMaskStrategy::S2CloudScorePlus => {
                let cs_id = self.constant(json!(CLOUD_SCORE_PLUS_ASSET_ID));
                let cs_col = self.call("ImageCollection.load", &[("id", &cs_id)]);
                let linked_bands = self.constant(json!(["cs_cdf"]));
                let match_prop = self.constant(json!("system:index"));
                self.map_collection(col_node, |eb, img| {
                    let linked_img = eb.call(
                        "Image.linkCollection",
                        &[
                            ("input", img),
                            ("imageCollection", &cs_col),
                            ("linkedBands", &linked_bands),
                            ("matchPropertyName", &match_prop),
                        ],
                    );
                    let cs_band = eb.select_single_band(&linked_img, "cs_cdf");
                    let thr_v = eb.constant(json!(CLOUD_SCORE_PLUS_MIN_CDF));
                    let thr_img = eb.call("Image.constant", &[("value", &thr_v)]);
                    let mask = eb.call("Image.gte", &[("image1", &cs_band), ("image2", &thr_img)]);
                    eb.call(
                        "Image.updateMask",
                        &[("image", &linked_img), ("mask", &mask)],
                    )
                })
            }
            CloudMaskStrategy::S2Scl => self.map_collection(col_node, |eb, img| {
                let scl = eb.select_single_band(img, "SCL");
                // Exclude SCL classes: 1 (saturated/defective), 3 (cloud shadow),
                // 8 (cloud medium prob), 9 (cloud high prob), 10 (thin cirrus).
                let mut combined_mask: Option<String> = None;
                for bad_class in [1_i64, 3, 8, 9, 10] {
                    let cls_v = eb.constant(json!(bad_class));
                    let cls_img = eb.call("Image.constant", &[("value", &cls_v)]);
                    let neq = eb.call("Image.neq", &[("image1", &scl), ("image2", &cls_img)]);
                    combined_mask = Some(match combined_mask {
                        Some(prev) => eb.call("Image.and", &[("image1", &prev), ("image2", &neq)]),
                        None => neq,
                    });
                }
                let mask = combined_mask.unwrap_or_else(|| {
                    let one = eb.constant(json!(1));
                    eb.call("Image.constant", &[("value", &one)])
                });
                eb.call("Image.updateMask", &[("image", img), ("mask", &mask)])
            }),
            CloudMaskStrategy::LandsatQaPixel { has_cirrus_bit } => {
                // Bit 1: dilated cloud (2), Bit 2: cirrus for L8/L9 (4),
                // Bit 3: cloud (8), Bit 4: cloud shadow (16).
                let mask_bits: i64 =
                    (1 << 1) | if has_cirrus_bit { 1 << 2 } else { 0 } | (1 << 3) | (1 << 4);
                self.map_collection(col_node, |eb, img| {
                    let qa = eb.select_single_band(img, "QA_PIXEL");
                    let bits_v = eb.constant(json!(mask_bits));
                    let bits_img = eb.call("Image.constant", &[("value", &bits_v)]);
                    let anded = eb.call(
                        "Image.bitwiseAnd",
                        &[("image1", &qa), ("image2", &bits_img)],
                    );
                    let zero_v = eb.constant(json!(0_i64));
                    let zero_img = eb.call("Image.constant", &[("value", &zero_v)]);
                    let clear = eb.call("Image.eq", &[("image1", &anded), ("image2", &zero_img)]);
                    eb.call("Image.updateMask", &[("image", img), ("mask", &clear)])
                })
            }
            CloudMaskStrategy::None => col_node.to_owned(),
        }
    }

    fn composite_s1_linear_power(
        &mut self,
        col_node: &str,
        reducer_mode: &str,
        raw_bands: &[String],
    ) -> String {
        let mode = reducer_mode.trim().to_ascii_lowercase();
        if mode == "mosaic" {
            return self.composite_and_select_bands(col_node, reducer_mode, raw_bands);
        }
        let bands_owned = raw_bands.to_vec();
        let lin_col = self.map_collection(col_node, |eb, img| {
            let src = if bands_owned.is_empty() {
                img.to_owned()
            } else {
                let sel = eb.constant(json!(bands_owned));
                eb.call("Image.select", &[("input", img), ("bandSelectors", &sel)])
            };
            let ten_v = eb.constant(json!(10.0_f64));
            let ten_img = eb.call("Image.constant", &[("value", &ten_v)]);
            let db_div_10 = eb.call("Image.divide", &[("image1", &src), ("image2", &ten_img)]);
            let lin = eb.call("Image.pow", &[("image1", &ten_img), ("image2", &db_div_10)]);
            // GEE Image.pow(10, img) names a 1-band output "constant"; rename back to preserve VV/VH.
            if bands_owned.len() == 1 {
                let names = eb.constant(json!(bands_owned));
                eb.call("Image.rename", &[("input", &lin), ("names", &names)])
            } else {
                lin
            }
        });
        let comp_lin = self.composite_and_select_bands(&lin_col, reducer_mode, raw_bands);
        let log_p = self.call("Image.log10", &[("value", &comp_lin)]);
        let ten_v = self.constant(json!(10.0_f64));
        let ten_img = self.call("Image.constant", &[("value", &ten_v)]);
        self.call(
            "Image.multiply",
            &[("image1", &log_p), ("image2", &ten_img)],
        )
    }

    fn build(self, root_id: &str) -> Value {
        json!({
            "result": root_id,
            "values": self.values,
        })
    }

    fn rectangle(&mut self, bbox: [f64; 4]) -> String {
        let min_lon = bbox[0].min(bbox[2]);
        let min_lat = bbox[1].min(bbox[3]);
        let max_lon = bbox[0].max(bbox[2]);
        let max_lat = bbox[1].max(bbox[3]);
        let coords = self.constant(json!([min_lon, min_lat, max_lon, max_lat]));
        // Explicit planar CRS + `geodesic: false` avoids northward bowing on wide E-W extents (e.g. Tibet)
        let epsg = self.constant(json!("EPSG:4326"));
        let crs = self.call("Projection", &[("crs", &epsg)]);
        let geodesic = self.constant(json!(false));
        let even_odd = self.constant(json!(true));
        self.call(
            "GeometryConstructors.Rectangle",
            &[
                ("coordinates", &coords),
                ("crs", &crs),
                ("geodesic", &geodesic),
                ("evenOdd", &even_odd),
            ],
        )
    }

    fn filtered_collection(
        &mut self,
        asset_id: &str,
        geom_node: &str,
        start_date: Option<&str>,
        end_date: Option<&str>,
        cloud_prop: Option<&str>,
        max_cloud: Option<f64>,
    ) -> String {
        let cid = self.constant(json!(asset_id));
        let mut col = self.call("ImageCollection.load", &[("id", &cid)]);

        // Spatial filter
        let all_field = self.constant(json!(".all"));
        let feat = self.call("Feature", &[("geometry", geom_node)]);
        let spatial_filter = self.call(
            "Filter.intersects",
            &[("leftField", &all_field), ("rightValue", &feat)],
        );
        col = self.call(
            "Collection.filter",
            &[("collection", &col), ("filter", &spatial_filter)],
        );

        // Temporal filter (skip for static spatial-tile DEM / landcover collections)
        let is_static_spatial_collection = matches!(
            asset_id.trim(),
            "COPERNICUS/DEM/GLO30"
                | "COPERNICUS/DEM/GLO90"
                | "ESA/WorldCover/v100"
                | "ESA/WorldCover/v200"
                | "JRC/GSW1_4/GlobalSurfaceWater"
                | "JAXA/ALOS/AW3D30/V3_2"
                | "projects/climate-and-sustainability/assets/gem-15_v1"
                | "projects/sat-io/open-datasets/FABDEM"
                | "projects/sat-io/open-datasets/GHSL/GHSL_BUILT_H_AGBH_2018_100M"
                | "UMD/hansen/global_forest_change_2023_v1_11"
        );
        if !is_static_spatial_collection {
            if let (Some(s), Some(e)) = (
                start_date.map(str::trim).filter(|x| !x.is_empty()),
                end_date.map(str::trim).filter(|x| !x.is_empty()),
            ) {
                // Note: GEE DateRange end is exclusive when given YYYY-MM-DD; if s == e, append T23:59:59Z
                let end_adj = if s == e && !e.contains('T') {
                    format!("{e}T23:59:59Z")
                } else {
                    e.to_owned()
                };
                let s_node = self.constant(json!(s));
                let e_node = self.constant(json!(end_adj));
                let dr = self.call("DateRange", &[("start", &s_node), ("end", &e_node)]);
                let ts_field = self.constant(json!("system:time_start"));
                let date_filter = self.call(
                    "Filter.dateRangeContains",
                    &[("leftValue", &dr), ("rightField", &ts_field)],
                );
                col = self.call(
                    "Collection.filter",
                    &[("collection", &col), ("filter", &date_filter)],
                );
            }
        }

        // Cloud cover filter
        if let (Some(prop), Some(cloud_lim)) = (
            cloud_prop.map(str::trim).filter(|x| !x.is_empty()),
            max_cloud.filter(|c| c.is_finite() && *c >= 0.0 && *c < 100.0),
        ) {
            let prop_node = self.constant(json!(prop));
            let lim_node = self.constant(json!(cloud_lim));
            let cloud_filter = self.call(
                "Filter.lessThan",
                &[("leftField", &prop_node), ("rightValue", &lim_node)],
            );
            col = self.call(
                "Collection.filter",
                &[("collection", &col), ("filter", &cloud_filter)],
            );
        }

        col
    }

    fn apply_sar_filters(
        &mut self,
        mut col: String,
        asset_id: &str,
        sar_polarization: Option<&str>,
        orbit_direction: Option<&str>,
    ) -> String {
        if asset_id.trim().eq_ignore_ascii_case("COPERNICUS/S1_GRD") {
            if let Some(pol) = sar_polarization
                .map(str::trim)
                .filter(|p| !p.is_empty() && !p.eq_ignore_ascii_case("ALL"))
            {
                let upper_pol = pol.to_ascii_uppercase();
                let pol_field = self.constant(json!("transmitterReceiverPolarisation"));
                let pol_val = self.constant(json!(upper_pol));
                let pol_filter = self.call(
                    "Filter.listContains",
                    &[("leftField", &pol_field), ("rightValue", &pol_val)],
                );
                col = self.call(
                    "Collection.filter",
                    &[("collection", &col), ("filter", &pol_filter)],
                );
            }
            if let Some(orb) = orbit_direction
                .map(str::trim)
                .filter(|o| !o.is_empty() && !o.eq_ignore_ascii_case("ALL"))
            {
                let norm_orb = if orb.eq_ignore_ascii_case("ascending")
                    || orb.eq_ignore_ascii_case("asc")
                {
                    Some("ASCENDING")
                } else if orb.eq_ignore_ascii_case("descending") || orb.eq_ignore_ascii_case("desc")
                {
                    Some("DESCENDING")
                } else {
                    None
                };
                if let Some(pass) = norm_orb {
                    let orb_field = self.constant(json!("orbitProperties_pass"));
                    let orb_val = self.constant(json!(pass));
                    let orb_filter = self.call(
                        "Filter.equals",
                        &[("leftField", &orb_field), ("rightValue", &orb_val)],
                    );
                    col = self.call(
                        "Collection.filter",
                        &[("collection", &col), ("filter", &orb_filter)],
                    );
                }
            }
        }
        col
    }

    /// Composite a filtered collection using `median` (default), `mean`, `min`, `max`, or `mosaic`,
    /// and select `raw_bands` while stripping the reducer suffix (`_median` etc.) back to `raw_bands`!
    fn composite_and_select_bands(
        &mut self,
        col_node: &str,
        reducer_mode: &str,
        raw_bands: &[String],
    ) -> String {
        let mode = reducer_mode.trim().to_ascii_lowercase();
        if mode == "mosaic" {
            let mos = self.call("ImageCollection.mosaic", &[("collection", col_node)]);
            if raw_bands.is_empty() {
                return mos;
            }
            let sel = self.constant(json!(raw_bands));
            return self.call("Image.select", &[("input", &mos), ("bandSelectors", &sel)]);
        }

        let (reducer_fn, suffix) = match mode.as_str() {
            "mean" => ("Reducer.mean", "_mean"),
            "min" => ("Reducer.min", "_min"),
            "max" => ("Reducer.max", "_max"),
            _ => ("Reducer.median", "_median"),
        };
        let red = self.call(reducer_fn, &[]);
        let reduced = self.call(
            "ImageCollection.reduce",
            &[("collection", col_node), ("reducer", &red)],
        );
        if raw_bands.is_empty() {
            return reduced;
        }
        let suffixed: Vec<String> = raw_bands.iter().map(|b| format!("{b}{suffix}")).collect();
        let sel = self.constant(json!(suffixed));
        let clean_names = self.constant(json!(raw_bands));
        self.call(
            "Image.select",
            &[
                ("input", &reduced),
                ("bandSelectors", &sel),
                ("newNames", &clean_names),
            ],
        )
    }

    fn select_single_band(&mut self, img_node: &str, band: &str) -> String {
        let sel = self.constant(json!([band]));
        self.call(
            "Image.select",
            &[("input", img_node), ("bandSelectors", &sel)],
        )
    }

    fn calibrate_optical_band(
        &mut self,
        asset_id: &str,
        band_img_node: &str,
        band_name: &str,
    ) -> String {
        let upper_id = asset_id.to_ascii_uppercase();
        if upper_id.contains("S2_SR") || is_hls_asset(asset_id) {
            let factor = self.constant(json!(0.0001_f64));
            let c_img = self.call("Image.constant", &[("value", &factor)]);
            return self.call(
                "Image.multiply",
                &[("image1", band_img_node), ("image2", &c_img)],
            );
        }
        if is_landsat_c2_l2_asset(asset_id) && band_name.starts_with("SR_B") {
            let mult_v = self.constant(json!(0.0000275_f64));
            let off_v = self.constant(json!(-0.2_f64));
            let mult_img = self.call("Image.constant", &[("value", &mult_v)]);
            let off_img = self.call("Image.constant", &[("value", &off_v)]);
            let scaled = self.call(
                "Image.multiply",
                &[("image1", band_img_node), ("image2", &mult_img)],
            );
            return self.call("Image.add", &[("image1", &scaled), ("image2", &off_img)]);
        }
        if is_modis_veg_asset(asset_id) && matches!(band_name, "NDVI" | "EVI") {
            let factor = self.constant(json!(0.0001_f64));
            let c_img = self.call("Image.constant", &[("value", &factor)]);
            return self.call(
                "Image.multiply",
                &[("image1", band_img_node), ("image2", &c_img)],
            );
        }
        band_img_node.to_owned()
    }

    fn calibrate_thermal_to_celsius(
        &mut self,
        asset_id: &str,
        band_img_node: &str,
        band_name: &str,
    ) -> String {
        if is_landsat_c2_l2_asset(asset_id) && matches!(band_name, "ST_B10" | "ST_B6") {
            // Official USGS Collection 2 Level-2 surface temperature:
            // T(K) = DN * 0.00341802 + 149.0; T(°C) = T(K) - 273.15
            let mult_v = self.constant(json!(0.00341802_f64));
            let add_v = self.constant(json!(149.0_f64));
            let k_to_c_v = self.constant(json!(273.15_f64));
            let mult_img = self.call("Image.constant", &[("value", &mult_v)]);
            let add_img = self.call("Image.constant", &[("value", &add_v)]);
            let k_to_c_img = self.call("Image.constant", &[("value", &k_to_c_v)]);
            let scaled = self.call(
                "Image.multiply",
                &[("image1", band_img_node), ("image2", &mult_img)],
            );
            let kelvin = self.call("Image.add", &[("image1", &scaled), ("image2", &add_img)]);
            return self.call(
                "Image.subtract",
                &[("image1", &kelvin), ("image2", &k_to_c_img)],
            );
        }
        if is_modis_lst_asset(asset_id) && matches!(band_name, "LST_Day_1km" | "LST_Night_1km") {
            // Official MODIS MOD11A1/MYD11A1 LST scale factor:
            // T(K) = DN * 0.02; T(°C) = T(K) - 273.15
            let mult_v = self.constant(json!(0.02_f64));
            let k_to_c_v = self.constant(json!(273.15_f64));
            let mult_img = self.call("Image.constant", &[("value", &mult_v)]);
            let k_to_c_img = self.call("Image.constant", &[("value", &k_to_c_v)]);
            let kelvin = self.call(
                "Image.multiply",
                &[("image1", band_img_node), ("image2", &mult_img)],
            );
            return self.call(
                "Image.subtract",
                &[("image1", &kelvin), ("image2", &k_to_c_img)],
            );
        }
        band_img_node.to_owned()
    }

    fn calibrate_modis_composite_node(
        &mut self,
        asset_id: &str,
        comp_node: &str,
        bands: &[String],
    ) -> (String, Option<(f64, f64, &'static str)>) {
        if is_modis_veg_asset(asset_id)
            && !bands.is_empty()
            && bands.iter().all(|b| b == "NDVI" || b == "EVI")
        {
            let factor = self.constant(json!(0.0001_f64));
            let c_img = self.call("Image.constant", &[("value", &factor)]);
            let scaled = self.call(
                "Image.multiply",
                &[("image1", comp_node), ("image2", &c_img)],
            );
            let unit = if bands.len() == 1 && bands[0] == "EVI" {
                "EVI"
            } else if bands.iter().any(|b| b == "EVI") && bands.iter().any(|b| b == "NDVI") {
                "NDVI / EVI"
            } else {
                "NDVI"
            };
            return (scaled, Some((-0.2, 0.85, unit)));
        }
        if is_modis_lst_asset(asset_id)
            && !bands.is_empty()
            && bands
                .iter()
                .all(|b| b == "LST_Day_1km" || b == "LST_Night_1km")
        {
            let mult_v = self.constant(json!(0.02_f64));
            let k_to_c_v = self.constant(json!(273.15_f64));
            let mult_img = self.call("Image.constant", &[("value", &mult_v)]);
            let k_to_c_img = self.call("Image.constant", &[("value", &k_to_c_v)]);
            let kelvin = self.call(
                "Image.multiply",
                &[("image1", comp_node), ("image2", &mult_img)],
            );
            let celsius = self.call(
                "Image.subtract",
                &[("image1", &kelvin), ("image2", &k_to_c_img)],
            );
            return (celsius, Some((5.0, 45.0, "°C")));
        }
        (comp_node.to_owned(), None)
    }

    fn normalized_diff_calibrated(
        &mut self,
        asset_id: &str,
        composite_node: &str,
        band_a: &str,
        band_b: &str,
        out_name: &str,
    ) -> String {
        let a_raw = self.select_single_band(composite_node, band_a);
        let b_raw = self.select_single_band(composite_node, band_b);
        let a = self.calibrate_optical_band(asset_id, &a_raw, band_a);
        let b = self.calibrate_optical_band(asset_id, &b_raw, band_b);
        let num = self.call("Image.subtract", &[("image1", &a), ("image2", &b)]);
        let den = self.call("Image.add", &[("image1", &a), ("image2", &b)]);
        let ratio = self.call("Image.divide", &[("image1", &num), ("image2", &den)]);
        let names = self.constant(json!([out_name]));
        self.call("Image.rename", &[("input", &ratio), ("names", &names)])
    }
}

fn extract_gee_http_error_message(bytes: &[u8], default_msg: &str) -> String {
    if let Ok(doc) = serde_json::from_slice::<Value>(bytes) {
        if let Some(msg) = doc["error"]["message"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return msg.to_owned();
        }
    }
    let raw_txt = String::from_utf8_lossy(bytes);
    let trimmed = raw_txt.trim();
    if trimmed.is_empty() {
        default_msg.to_owned()
    } else {
        trimmed.chars().take(300).collect()
    }
}

fn gee_post_json(
    client: &reqwest::blocking::Client,
    project_id: &str,
    access_token: &str,
    url: &str,
    body: &Value,
    tracker: &mut GeeCallTracker,
) -> Result<Value, String> {
    let retry_delays_ms: [Option<u64>; 3] = [Some(250), Some(600), None];
    let mut last_err = String::new();

    for retry_delay in retry_delays_ms {
        let call_t0 = std::time::Instant::now();
        let resp = match client
            .post(url)
            .bearer_auth(access_token)
            .header("X-Goog-User-Project", project_id)
            .header("X-Earth-Engine-Computation-Profiling", "1")
            .json(body)
            .send()
        {
            Ok(r) => r,
            Err(e) => {
                last_err = format!("GEE_API_NETWORK_ERROR: 请求 Google Earth Engine 失败: {e}");
                if let Some(delay_ms) = retry_delay {
                    std::thread::sleep(Duration::from_millis(delay_ms));
                    continue;
                }
                return Err(last_err);
            }
        };

        let status = resp.status();
        let status_u16 = status.as_u16();
        let resp_headers = resp.headers().clone();
        let bytes = match crate::geodata_tools::read_bytes_response_bounded(
            resp,
            16 * 1024 * 1024,
            "GEE_API_JSON",
            status.is_success(),
            false,
        ) {
            Ok(b) => b,
            Err(e) => {
                let wall_secs = call_t0.elapsed().as_secs_f64();
                tracker.observe_http_response(status_u16, &resp_headers, wall_secs);
                last_err = format!("GEE_API_READ_ERROR (HTTP {status_u16}): {e}");
                if let Some(delay_ms) = retry_delay {
                    std::thread::sleep(Duration::from_millis(delay_ms));
                    continue;
                }
                return Err(last_err);
            }
        };
        let wall_secs = call_t0.elapsed().as_secs_f64();
        // Always record HTTP status & headers BEFORE checking success or decoding JSON so non-JSON 429/502 are never lost!
        tracker.observe_http_response(status_u16, &resp_headers, wall_secs);

        if let (502..=504, Some(delay_ms)) = (status_u16, retry_delay) {
            std::thread::sleep(Duration::from_millis(delay_ms));
            continue;
        }

        if !status.is_success() {
            let msg = extract_gee_http_error_message(&bytes, "未知 Earth Engine API 错误");
            return Err(format!("GEE_API_ERROR (HTTP {status_u16}): {msg}"));
        }

        return serde_json::from_slice::<Value>(&bytes)
            .map_err(|e| format!("GEE_API_PARSE_ERROR (HTTP {status_u16}): {e}"));
    }

    Err(last_err)
}

fn gee_post_bytes(
    client: &reqwest::blocking::Client,
    project_id: &str,
    access_token: &str,
    url: &str,
    body: &Value,
    tracker: &mut GeeCallTracker,
) -> Result<Vec<u8>, String> {
    let retry_delays_ms: [Option<u64>; 3] = [Some(250), Some(600), None];
    let mut last_err = String::new();

    for retry_delay in retry_delays_ms {
        let call_t0 = std::time::Instant::now();
        let resp = match client
            .post(url)
            .bearer_auth(access_token)
            .header("X-Goog-User-Project", project_id)
            .header("X-Earth-Engine-Computation-Profiling", "1")
            .json(body)
            .send()
        {
            Ok(r) => r,
            Err(e) => {
                last_err = format!("GEE_PIXELS_NETWORK_ERROR: 请求栅格计算失败: {e}");
                if let Some(delay_ms) = retry_delay {
                    std::thread::sleep(Duration::from_millis(delay_ms));
                    continue;
                }
                return Err(last_err);
            }
        };

        let status = resp.status();
        let status_u16 = status.as_u16();
        let resp_headers = resp.headers().clone();
        let bytes = match crate::geodata_tools::read_bytes_response_bounded(
            resp,
            128 * 1024 * 1024,
            "GEE_PIXELS",
            status.is_success(),
            false,
        ) {
            Ok(b) => b,
            Err(e) => {
                let wall_secs = call_t0.elapsed().as_secs_f64();
                tracker.observe_http_response(status_u16, &resp_headers, wall_secs);
                last_err = format!("GEE_PIXELS_READ_ERROR: {e}");
                if let Some(delay_ms) = retry_delay {
                    std::thread::sleep(Duration::from_millis(delay_ms));
                    continue;
                }
                return Err(last_err);
            }
        };
        let wall_secs = call_t0.elapsed().as_secs_f64();
        tracker.observe_http_response(status_u16, &resp_headers, wall_secs);

        if let (502..=504, Some(delay_ms)) = (status_u16, retry_delay) {
            std::thread::sleep(Duration::from_millis(delay_ms));
            continue;
        }

        if !status.is_success() {
            let msg = extract_gee_http_error_message(&bytes, "未知栅格计算错误");
            return Err(format!(
                "GEE_COMPUTE_PIXELS_ERROR (HTTP {status_u16}): {msg}"
            ));
        }

        return Ok(bytes.to_vec());
    }

    Err(last_err)
}

fn compute_value(
    client: &reqwest::blocking::Client,
    project_id: &str,
    access_token: &str,
    expression: Value,
    tracker: &mut GeeCallTracker,
) -> Result<Value, String> {
    let url = format!(
        "{}/v1/projects/{project_id}/value:compute",
        active_gee_rest_api_base()
    );
    let res = gee_post_json(
        client,
        project_id,
        access_token,
        &url,
        &json!({ "expression": expression }),
        tracker,
    )?;
    Ok(res.get("result").cloned().unwrap_or(Value::Null))
}

#[allow(clippy::too_many_arguments)]
fn try_create_map_tile_url(
    client: &reqwest::blocking::Client,
    project_id: &str,
    access_token: &str,
    expression: &Value,
    vis_min: f64,
    vis_max: f64,
    palette: &[String],
    tracker: &mut GeeCallTracker,
) -> Result<String, String> {
    let url = format!(
        "{}/v1/projects/{project_id}/maps",
        active_gee_rest_api_base()
    );
    let mut vis = json!({
        "ranges": [{ "min": vis_min, "max": vis_max }],
    });
    if !palette.is_empty() {
        vis["paletteColors"] = json!(palette);
    }
    let body = json!({
        "expression": expression,
        "fileFormat": "PNG",
        "visualizationOptions": vis,
    });
    let res = gee_post_json(client, project_id, access_token, &url, &body, tracker)?;
    let map_name = res["name"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "GEE_MAP_TILE_NAME_MISSING: Earth Engine 未返回地图图层名称".to_owned())?;
    Ok(format!(
        "https://earthengine.googleapis.com/v1/{map_name}/tiles/{{z}}/{{x}}/{{y}}"
    ))
}

#[allow(clippy::too_many_arguments)]
fn create_map_tile_url(
    client: &reqwest::blocking::Client,
    project_id: &str,
    access_token: &str,
    expression: &Value,
    vis_min: f64,
    vis_max: f64,
    palette: &[String],
    tracker: &mut GeeCallTracker,
) -> Option<String> {
    try_create_map_tile_url(
        client,
        project_id,
        access_token,
        expression,
        vis_min,
        vis_max,
        palette,
        tracker,
    )
    .ok()
}

const WEB_MERCATOR_RADIUS_M: f64 = 6_378_137.0;
const WEB_MERCATOR_MAX_LAT: f64 = 85.051_128_779_806_6;

pub(crate) fn lon_lat_to_epsg3857(lon: f64, lat: f64) -> (f64, f64) {
    let clamped_lat = lat.clamp(-WEB_MERCATOR_MAX_LAT, WEB_MERCATOR_MAX_LAT);
    let x = WEB_MERCATOR_RADIUS_M * lon.to_radians();
    let y = WEB_MERCATOR_RADIUS_M
        * (std::f64::consts::FRAC_PI_4 + clamped_lat.to_radians() * 0.5)
            .tan()
            .ln();
    (x, y)
}

pub(crate) fn compute_epsg3857_preview_grid(bbox: [f64; 4]) -> (u32, u32, f64, f64, f64, f64) {
    let min_lon = bbox[0].min(bbox[2]);
    let max_lon = bbox[0].max(bbox[2]);
    let min_lat = bbox[1].min(bbox[3]);
    let max_lat = bbox[1].max(bbox[3]);
    let (xmin, ymin) = lon_lat_to_epsg3857(min_lon, min_lat);
    let (xmax, ymax) = lon_lat_to_epsg3857(max_lon, max_lat);
    let dx = (xmax - xmin).abs().max(1.0);
    let dy = (ymax - ymin).abs().max(1.0);
    let aspect = (dx / dy).clamp(0.35, 2.8);
    let (w, h) = if aspect >= 1.0 {
        (480u32, ((480.0 / aspect).round() as u32).clamp(120, 480))
    } else {
        (((480.0 * aspect).round() as u32).clamp(120, 480), 480u32)
    };
    let sx = dx / (w as f64);
    let sy = -(dy / (h as f64));
    (w, h, sx, sy, xmin, ymax)
}

pub(crate) fn build_compute_pixels_png_body(
    expression: &Value,
    bbox: [f64; 4],
    vis_min: f64,
    vis_max: f64,
    palette: &[String],
) -> Value {
    let (w, h, sx, sy, translate_x, translate_y) = compute_epsg3857_preview_grid(bbox);
    let mut vis = json!({
        "ranges": [{ "min": vis_min, "max": vis_max }],
    });
    if !palette.is_empty() {
        vis["paletteColors"] = json!(palette);
    }
    // Render PNG in EPSG:3857 so pixel Y scales match Leaflet's Web Mercator imageOverlay viewport
    json!({
        "expression": expression,
        "fileFormat": "PNG",
        "visualizationOptions": vis,
        "grid": {
            "dimensions": { "width": w, "height": h },
            "affineTransform": {
                "scaleX": sx,
                "shearX": 0.0,
                "translateX": translate_x,
                "shearY": 0.0,
                "scaleY": sy,
                "translateY": translate_y,
            },
            "crsCode": "EPSG:3857",
        }
    })
}

#[allow(clippy::too_many_arguments)]
fn try_render_png_preview_data_url(
    client: &reqwest::blocking::Client,
    project_id: &str,
    access_token: &str,
    expression: &Value,
    bbox: [f64; 4],
    vis_min: f64,
    vis_max: f64,
    palette: &[String],
    tracker: &mut GeeCallTracker,
) -> Result<String, String> {
    let url = format!(
        "{}/v1/projects/{project_id}/image:computePixels",
        active_gee_rest_api_base()
    );
    let body = build_compute_pixels_png_body(expression, bbox, vis_min, vis_max, palette);
    let png_bytes = gee_post_bytes(client, project_id, access_token, &url, &body, tracker)?;
    if png_bytes.len() < 8 || &png_bytes[..8] != b"\x89PNG\r\n\x1a\n" {
        return Err("GEE_PREVIEW_PNG_INVALID: Earth Engine 返回的预览图不是有效 PNG".to_owned());
    }
    Ok(format!(
        "data:image/png;base64,{}",
        B64_STD.encode(&png_bytes)
    ))
}

#[allow(clippy::too_many_arguments)]
fn render_png_preview_data_url(
    client: &reqwest::blocking::Client,
    project_id: &str,
    access_token: &str,
    expression: &Value,
    bbox: [f64; 4],
    vis_min: f64,
    vis_max: f64,
    palette: &[String],
    tracker: &mut GeeCallTracker,
) -> Option<String> {
    try_render_png_preview_data_url(
        client,
        project_id,
        access_token,
        expression,
        bbox,
        vis_min,
        vis_max,
        palette,
        tracker,
    )
    .ok()
}

// ============================================================================
// Spectral & Radar Index Specification
// ============================================================================

struct IndexSpec {
    index_name: String,
    required_bands: Vec<String>,
    vis_min: f64,
    vis_max: f64,
    palette: Vec<String>,
    unit: String,
}

fn resolve_index_spec(asset_id: &str, index_raw: &str) -> Result<IndexSpec, String> {
    let idx = index_raw.trim().to_ascii_uppercase();
    let is_landsat_l89 = is_landsat_l8_l9_c2_l2(asset_id);
    let is_landsat_57 = is_landsat_l5_l7_c2_l2(asset_id);
    let is_optical_multispec =
        is_s2_sr_asset(asset_id) || is_landsat_l89 || is_landsat_57 || is_hls_asset(asset_id);

    let (blue, green, red, nir, swir1, swir2) = if is_landsat_l89 {
        ("SR_B2", "SR_B3", "SR_B4", "SR_B5", "SR_B6", "SR_B7")
    } else if is_landsat_57 {
        ("SR_B1", "SR_B2", "SR_B3", "SR_B4", "SR_B5", "SR_B7")
    } else {
        // Default Sentinel-2 / HLS MSI band naming
        ("B2", "B3", "B4", "B8", "B11", "B12")
    };

    let veg_pal: Vec<String> = [
        "#d73027", "#fdae61", "#ffffbf", "#a6d96a", "#1a9850", "#006837",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    let water_pal: Vec<String> = [
        "#f7fbff", "#deebf7", "#9ecae1", "#4292c6", "#08519c", "#08306b",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    let urban_pal: Vec<String> = ["#2b83ba", "#abdda4", "#ffffbf", "#fdae61", "#d7191c"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    let thermal_pal: Vec<String> = [
        "#313695", "#4575b4", "#74add1", "#fee090", "#f46d43", "#a50026",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    let burn_pal: Vec<String> = [
        "#1a9850", "#91cf60", "#ffffbf", "#fdae61", "#d73027", "#67001f",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    let flood_pal: Vec<String> = [
        "#08306b", "#2171b5", "#c6dbef", "#f7f7f7", "#fc9272", "#cb181d",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();

    match idx.as_str() {
        "NDVI" => {
            if is_modis_veg_asset(asset_id) {
                Ok(IndexSpec {
                    index_name: "NDVI".into(),
                    required_bands: vec!["NDVI".into()],
                    vis_min: -0.2,
                    vis_max: 0.85,
                    palette: veg_pal,
                    unit: "NDVI".into(),
                })
            } else if is_s1_grd_asset(asset_id) || is_modis_lst_asset(asset_id) {
                Err(format!(
                    "UNSUPPORTED_GEE_INDEX_FOR_SENSOR: NDVI 不支持传感器 {asset_id}"
                ))
            } else {
                Ok(IndexSpec {
                    index_name: "NDVI".into(),
                    required_bands: vec![nir.into(), red.into()],
                    vis_min: -0.2,
                    vis_max: 0.85,
                    palette: veg_pal,
                    unit: "NDVI".into(),
                })
            }
        }
        "EVI" => {
            if is_modis_veg_asset(asset_id) {
                Ok(IndexSpec {
                    index_name: "EVI".into(),
                    required_bands: vec!["EVI".into()],
                    vis_min: -0.1,
                    vis_max: 0.8,
                    palette: veg_pal,
                    unit: "EVI".into(),
                })
            } else if is_s1_grd_asset(asset_id) || is_modis_lst_asset(asset_id) {
                Err(format!(
                    "UNSUPPORTED_GEE_INDEX_FOR_SENSOR: EVI 不支持传感器 {asset_id}"
                ))
            } else {
                Ok(IndexSpec {
                    index_name: "EVI".into(),
                    required_bands: vec![nir.into(), red.into(), blue.into()],
                    vis_min: -0.1,
                    vis_max: 0.8,
                    palette: veg_pal,
                    unit: "EVI".into(),
                })
            }
        }
        "NDWI" => Ok(IndexSpec {
            index_name: "NDWI".into(),
            required_bands: vec![green.into(), nir.into()],
            vis_min: -0.5,
            vis_max: 0.6,
            palette: water_pal,
            unit: "NDWI".into(),
        }),
        "MNDWI" => Ok(IndexSpec {
            index_name: "MNDWI".into(),
            required_bands: vec![green.into(), swir1.into()],
            vis_min: -0.5,
            vis_max: 0.65,
            palette: water_pal,
            unit: "MNDWI".into(),
        }),
        "NDBI" => Ok(IndexSpec {
            index_name: "NDBI".into(),
            required_bands: vec![swir1.into(), nir.into()],
            vis_min: -0.4,
            vis_max: 0.5,
            palette: urban_pal,
            unit: "NDBI".into(),
        }),
        "NBR" => Ok(IndexSpec {
            index_name: "NBR".into(),
            required_bands: vec![nir.into(), swir2.into()],
            vis_min: -0.5,
            vis_max: 0.8,
            palette: veg_pal,
            unit: "NBR".into(),
        }),
        "BSI" => Ok(IndexSpec {
            index_name: "BSI".into(),
            required_bands: vec![swir1.into(), red.into(), nir.into(), blue.into()],
            vis_min: -0.4,
            vis_max: 0.5,
            palette: urban_pal,
            unit: "BSI".into(),
        }),
        "SAR_DIFF" | "VV_VH_DIFF" => Ok(IndexSpec {
            index_name: "SAR_DIFF".into(),
            required_bands: vec!["VV".into(), "VH".into()],
            vis_min: 0.0,
            vis_max: 15.0,
            palette: ["#08306b", "#4292c6", "#ffffbf", "#fdae61", "#d73027"]
                .into_iter()
                .map(str::to_owned)
                .collect(),
            unit: "dB".into(),
        }),
        "LST_C" => {
            if is_landsat_l89 {
                Ok(IndexSpec {
                    index_name: "LST_C".into(),
                    required_bands: vec!["ST_B10".into()],
                    vis_min: 5.0,
                    vis_max: 45.0,
                    palette: thermal_pal,
                    unit: "°C".into(),
                })
            } else if is_landsat_57 {
                Ok(IndexSpec {
                    index_name: "LST_C".into(),
                    required_bands: vec!["ST_B6".into()],
                    vis_min: 5.0,
                    vis_max: 45.0,
                    palette: thermal_pal,
                    unit: "°C".into(),
                })
            } else if is_modis_lst_asset(asset_id) {
                Ok(IndexSpec {
                    index_name: "LST_C".into(),
                    required_bands: vec!["LST_Day_1km".into()],
                    vis_min: 5.0,
                    vis_max: 45.0,
                    palette: thermal_pal,
                    unit: "°C".into(),
                })
            } else {
                Err(format!(
                    "UNSUPPORTED_GEE_INDEX_FOR_SENSOR: LST_C 仅支持 Landsat C2 L2 (ST_B10/ST_B6) 或 MODIS MOD11A1/MYD11A1 (LST_Day_1km)，当前为 {asset_id}"
                ))
            }
        }
        "DNBR" => {
            if !is_optical_multispec {
                return Err(format!(
                    "UNSUPPORTED_GEE_INDEX_FOR_SENSOR: dNBR 仅支持含 NIR/SWIR2 的光学传感器（Sentinel-2 / Landsat C2 L2 / HLS），当前为 {asset_id}"
                ));
            }
            Ok(IndexSpec {
                index_name: "dNBR".into(),
                required_bands: vec![nir.into(), swir2.into()],
                vis_min: -0.25,
                vis_max: 0.90,
                palette: burn_pal,
                unit: "dNBR".into(),
            })
        }
        "RDNBR" => {
            if !is_optical_multispec {
                return Err(format!(
                    "UNSUPPORTED_GEE_INDEX_FOR_SENSOR: RdNBR 仅支持含 NIR/SWIR2 的光学传感器（Sentinel-2 / Landsat C2 L2 / HLS），当前为 {asset_id}"
                ));
            }
            Ok(IndexSpec {
                index_name: "RdNBR".into(),
                required_bands: vec![nir.into(), swir2.into()],
                vis_min: -0.5,
                vis_max: 1.35,
                palette: burn_pal,
                unit: "RdNBR".into(),
            })
        }
        "FVC" => {
            if is_modis_veg_asset(asset_id) {
                Ok(IndexSpec {
                    index_name: "FVC".into(),
                    required_bands: vec!["NDVI".into()],
                    vis_min: 0.0,
                    vis_max: 1.0,
                    palette: veg_pal,
                    unit: "fraction".into(),
                })
            } else if is_optical_multispec {
                Ok(IndexSpec {
                    index_name: "FVC".into(),
                    required_bands: vec![nir.into(), red.into()],
                    vis_min: 0.0,
                    vis_max: 1.0,
                    palette: veg_pal,
                    unit: "fraction".into(),
                })
            } else {
                Err(format!(
                    "UNSUPPORTED_GEE_INDEX_FOR_SENSOR: FVC 仅支持光学传感器（Sentinel-2 / Landsat C2 L2 / HLS）或 MODIS MOD13Q1，当前为 {asset_id}"
                ))
            }
        }
        "S1_FLOOD" => {
            if !is_s1_grd_asset(asset_id) {
                return Err(format!(
                    "UNSUPPORTED_GEE_INDEX_FOR_SENSOR: S1_FLOOD 仅支持 COPERNICUS/S1_GRD，当前为 {asset_id}"
                ));
            }
            Ok(IndexSpec {
                index_name: "S1_FLOOD".into(),
                required_bands: vec!["VV".into(), "VH".into()],
                vis_min: -8.0,
                vis_max: 8.0,
                palette: flood_pal,
                unit: "dB".into(),
            })
        }
        _ => Err(format!(
            "UNSUPPORTED_GEE_INDEX: 不支持的内置指数 `{index_raw}`（支持 NDVI, EVI, NDWI, MNDWI, NDBI, NBR, BSI, SAR_DIFF, LST_C, dNBR, RdNBR, FVC, S1_FLOOD）"
        )),
    }
}

fn build_index_node(
    eb: &mut ExprBuilder,
    asset_id: &str,
    comp_node: &str,
    spec: &IndexSpec,
) -> String {
    let b = &spec.required_bands;
    match spec.index_name.as_str() {
        "NDVI" if is_modis_veg_asset(asset_id) => {
            let raw = eb.select_single_band(comp_node, &b[0]);
            let cal = eb.calibrate_optical_band(asset_id, &raw, &b[0]);
            let names = eb.constant(json!(["NDVI"]));
            eb.call("Image.rename", &[("input", &cal), ("names", &names)])
        }
        "EVI" if is_modis_veg_asset(asset_id) => {
            let raw = eb.select_single_band(comp_node, &b[0]);
            let cal = eb.calibrate_optical_band(asset_id, &raw, &b[0]);
            let names = eb.constant(json!(["EVI"]));
            eb.call("Image.rename", &[("input", &cal), ("names", &names)])
        }
        "NDVI" | "NDWI" | "MNDWI" | "NDBI" | "NBR" => {
            eb.normalized_diff_calibrated(asset_id, comp_node, &b[0], &b[1], &spec.index_name)
        }
        "FVC" => {
            // Dimidiate pixel model: FVC = clamp((NDVI - 0.05) / (0.85 - 0.05), 0.0, 1.0)
            let ndvi_node = if is_modis_veg_asset(asset_id) {
                let raw = eb.select_single_band(comp_node, &b[0]);
                eb.calibrate_optical_band(asset_id, &raw, &b[0])
            } else {
                eb.normalized_diff_calibrated(asset_id, comp_node, &b[0], &b[1], "NDVI")
            };
            let soil_v = eb.constant(json!(0.05_f64));
            let span_v = eb.constant(json!(0.80_f64));
            let low_v = eb.constant(json!(0.0_f64));
            let high_v = eb.constant(json!(1.0_f64));
            let soil_img = eb.call("Image.constant", &[("value", &soil_v)]);
            let span_img = eb.call("Image.constant", &[("value", &span_v)]);
            let num = eb.call(
                "Image.subtract",
                &[("image1", &ndvi_node), ("image2", &soil_img)],
            );
            let frac = eb.call("Image.divide", &[("image1", &num), ("image2", &span_img)]);
            let clamped = eb.call(
                "Image.clamp",
                &[("input", &frac), ("low", &low_v), ("high", &high_v)],
            );
            let names = eb.constant(json!(["FVC"]));
            eb.call("Image.rename", &[("input", &clamped), ("names", &names)])
        }
        "LST_C" => {
            let raw = eb.select_single_band(comp_node, &b[0]);
            let celsius = eb.calibrate_thermal_to_celsius(asset_id, &raw, &b[0]);
            let names = eb.constant(json!(["LST_C"]));
            eb.call("Image.rename", &[("input", &celsius), ("names", &names)])
        }
        "EVI" => {
            // 2.5 * (NIR - RED) / (NIR + 6*RED - 7.5*BLUE + 1.0)
            let nir_r = eb.select_single_band(comp_node, &b[0]);
            let red_r = eb.select_single_band(comp_node, &b[1]);
            let blu_r = eb.select_single_band(comp_node, &b[2]);
            let nir = eb.calibrate_optical_band(asset_id, &nir_r, &b[0]);
            let red = eb.calibrate_optical_band(asset_id, &red_r, &b[1]);
            let blu = eb.calibrate_optical_band(asset_id, &blu_r, &b[2]);

            let c25_v = eb.constant(json!(2.5_f64));
            let c6_v = eb.constant(json!(6.0_f64));
            let c75_v = eb.constant(json!(7.5_f64));
            let c1_v = eb.constant(json!(1.0_f64));
            let c25 = eb.call("Image.constant", &[("value", &c25_v)]);
            let c6 = eb.call("Image.constant", &[("value", &c6_v)]);
            let c75 = eb.call("Image.constant", &[("value", &c75_v)]);
            let c1 = eb.call("Image.constant", &[("value", &c1_v)]);

            let diff = eb.call("Image.subtract", &[("image1", &nir), ("image2", &red)]);
            let num = eb.call("Image.multiply", &[("image1", &c25), ("image2", &diff)]);

            let r6 = eb.call("Image.multiply", &[("image1", &c6), ("image2", &red)]);
            let b75 = eb.call("Image.multiply", &[("image1", &c75), ("image2", &blu)]);
            let d1 = eb.call("Image.add", &[("image1", &nir), ("image2", &r6)]);
            let d2 = eb.call("Image.subtract", &[("image1", &d1), ("image2", &b75)]);
            let den = eb.call("Image.add", &[("image1", &d2), ("image2", &c1)]);
            let evi = eb.call("Image.divide", &[("image1", &num), ("image2", &den)]);
            let names = eb.constant(json!(["EVI"]));
            eb.call("Image.rename", &[("input", &evi), ("names", &names)])
        }
        "BSI" => {
            // ((SWIR1 + RED) - (NIR + BLUE)) / ((SWIR1 + RED) + (NIR + BLUE))
            let sw_r = eb.select_single_band(comp_node, &b[0]);
            let rd_r = eb.select_single_band(comp_node, &b[1]);
            let nr_r = eb.select_single_band(comp_node, &b[2]);
            let bl_r = eb.select_single_band(comp_node, &b[3]);
            let sw = eb.calibrate_optical_band(asset_id, &sw_r, &b[0]);
            let rd = eb.calibrate_optical_band(asset_id, &rd_r, &b[1]);
            let nr = eb.calibrate_optical_band(asset_id, &nr_r, &b[2]);
            let bl = eb.calibrate_optical_band(asset_id, &bl_r, &b[3]);

            let left = eb.call("Image.add", &[("image1", &sw), ("image2", &rd)]);
            let right = eb.call("Image.add", &[("image1", &nr), ("image2", &bl)]);
            let num = eb.call("Image.subtract", &[("image1", &left), ("image2", &right)]);
            let den = eb.call("Image.add", &[("image1", &left), ("image2", &right)]);
            let bsi = eb.call("Image.divide", &[("image1", &num), ("image2", &den)]);
            let names = eb.constant(json!(["BSI"]));
            eb.call("Image.rename", &[("input", &bsi), ("names", &names)])
        }
        _ => {
            // SAR_DIFF: VV - VH (dB polarization difference)
            let vv = eb.select_single_band(comp_node, "VV");
            let vh = eb.select_single_band(comp_node, "VH");
            let diff = eb.call("Image.subtract", &[("image1", &vv), ("image2", &vh)]);
            let names = eb.constant(json!(["SAR_DIFF"]));
            eb.call("Image.rename", &[("input", &diff), ("names", &names)])
        }
    }
}

struct ChangeDetectGraph {
    before_node: String,
    after_node: String,
    diff_node: String,
    period_band_name: String,
    diff_band_name: String,
    period_vis_min: f64,
    period_vis_max: f64,
    period_palette: Vec<String>,
    diff_vis_min: f64,
    diff_vis_max: f64,
    diff_palette: Vec<String>,
    default_threshold: (f64, &'static str),
}

fn build_change_detect_image_nodes(
    eb: &mut ExprBuilder,
    asset_id: &str,
    comp_before: &str,
    comp_after: &str,
    spec: &IndexSpec,
) -> ChangeDetectGraph {
    let b = &spec.required_bands;
    let default_diff_pal: Vec<String> = ["#b2182b", "#ef8a62", "#f7f7f7", "#67a9cf", "#2166ac"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    let nbr_pal: Vec<String> = [
        "#d73027", "#fdae61", "#ffffbf", "#a6d96a", "#1a9850", "#006837",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    let sar_pal: Vec<String> = ["#000000", "#404040", "#808080", "#bfbfbf", "#ffffff"]
        .into_iter()
        .map(str::to_owned)
        .collect();

    match spec.index_name.as_str() {
        "dNBR" => {
            let nbr_before =
                eb.normalized_diff_calibrated(asset_id, comp_before, &b[0], &b[1], "NBR");
            let nbr_after =
                eb.normalized_diff_calibrated(asset_id, comp_after, &b[0], &b[1], "NBR");
            // Standard USGS burn severity convention: dNBR = NBR_pre - NBR_post (positive = burned)
            let raw_dnbr = eb.call(
                "Image.subtract",
                &[("image1", &nbr_before), ("image2", &nbr_after)],
            );
            let names = eb.constant(json!(["dNBR"]));
            let dnbr = eb.call("Image.rename", &[("input", &raw_dnbr), ("names", &names)]);
            ChangeDetectGraph {
                before_node: nbr_before,
                after_node: nbr_after,
                diff_node: dnbr,
                period_band_name: "NBR".into(),
                diff_band_name: "dNBR".into(),
                period_vis_min: -0.5,
                period_vis_max: 0.8,
                period_palette: nbr_pal,
                diff_vis_min: spec.vis_min,
                diff_vis_max: spec.vis_max,
                diff_palette: spec.palette.clone(),
                default_threshold: (0.27, "gt"),
            }
        }
        "RdNBR" => {
            let nbr_before =
                eb.normalized_diff_calibrated(asset_id, comp_before, &b[0], &b[1], "NBR");
            let nbr_after =
                eb.normalized_diff_calibrated(asset_id, comp_after, &b[0], &b[1], "NBR");
            // Miller & Thode (2007): RdNBR = (NBR_pre - NBR_post) / sqrt(max(|NBR_pre|, 0.001))
            let dnbr = eb.call(
                "Image.subtract",
                &[("image1", &nbr_before), ("image2", &nbr_after)],
            );
            let abs_pre = eb.call("Image.abs", &[("value", &nbr_before)]);
            let eps_v = eb.constant(json!(0.001_f64));
            let cap_v = eb.constant(json!(10.0_f64));
            let safe_pre = eb.call(
                "Image.clamp",
                &[("input", &abs_pre), ("low", &eps_v), ("high", &cap_v)],
            );
            let denom = eb.call("Image.sqrt", &[("value", &safe_pre)]);
            let raw_rdnbr = eb.call("Image.divide", &[("image1", &dnbr), ("image2", &denom)]);
            let names = eb.constant(json!(["RdNBR"]));
            let rdnbr = eb.call("Image.rename", &[("input", &raw_rdnbr), ("names", &names)]);
            ChangeDetectGraph {
                before_node: nbr_before,
                after_node: nbr_after,
                diff_node: rdnbr,
                period_band_name: "NBR".into(),
                diff_band_name: "RdNBR".into(),
                period_vis_min: -0.5,
                period_vis_max: 0.8,
                period_palette: nbr_pal,
                diff_vis_min: spec.vis_min,
                diff_vis_max: spec.vis_max,
                diff_palette: spec.palette.clone(),
                default_threshold: (0.316, "gt"),
            }
        }
        "S1_FLOOD" => {
            // Post - Pre VV dB difference (after linear-power temporal compositing).
            // Negative drop (e.g. < -3.0 dB) highlights smooth water / potential flooding.
            let pre_vv = eb.select_single_band(comp_before, "VV");
            let post_vv = eb.select_single_band(comp_after, "VV");
            let raw_diff = eb.call(
                "Image.subtract",
                &[("image1", &post_vv), ("image2", &pre_vv)],
            );
            let names = eb.constant(json!(["S1_FLOOD"]));
            let diff_node = eb.call("Image.rename", &[("input", &raw_diff), ("names", &names)]);
            ChangeDetectGraph {
                before_node: pre_vv,
                after_node: post_vv,
                diff_node,
                period_band_name: "VV".into(),
                diff_band_name: "S1_FLOOD".into(),
                period_vis_min: -25.0,
                period_vis_max: 0.0,
                period_palette: sar_pal,
                diff_vis_min: spec.vis_min,
                diff_vis_max: spec.vis_max,
                diff_palette: spec.palette.clone(),
                default_threshold: (-3.0, "lt"),
            }
        }
        _ => {
            let idx_before = build_index_node(eb, asset_id, comp_before, spec);
            let idx_after = build_index_node(eb, asset_id, comp_after, spec);
            let diff_raw = eb.call(
                "Image.subtract",
                &[("image1", &idx_after), ("image2", &idx_before)],
            );
            let diff_names = eb.constant(json!(["DIFF"]));
            let idx_diff = eb.call(
                "Image.rename",
                &[("input", &diff_raw), ("names", &diff_names)],
            );
            let diff_range = match spec.index_name.as_str() {
                "SAR_DIFF" => 6.0,
                "LST_C" => 10.0,
                _ => 0.35,
            };
            ChangeDetectGraph {
                before_node: idx_before,
                after_node: idx_after,
                diff_node: idx_diff,
                period_band_name: spec.index_name.clone(),
                diff_band_name: "DIFF".into(),
                period_vis_min: spec.vis_min,
                period_vis_max: spec.vis_max,
                period_palette: spec.palette.clone(),
                diff_vis_min: -diff_range,
                diff_vis_max: diff_range,
                diff_palette: default_diff_pal,
                default_threshold: (0.1, "gt"),
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn build_source_image_node(
    eb: &mut ExprBuilder,
    profile: Option<&GeeDatasetProfile>,
    asset_id: &str,
    geom_node: &str,
    start_date: Option<&str>,
    end_date: Option<&str>,
    max_cloud: Option<f64>,
    reducer_mode: &str,
    bands_to_keep: &[String],
    cloud_mask_strategy: CloudMaskStrategy,
    sar_linear_power: bool,
) -> String {
    let asset_type = profile
        .map(|p| p.asset_type.as_str())
        .unwrap_or("image_collection");
    let cloud_prop = profile.and_then(|p| p.cloud_property.as_deref());

    if asset_type == "image" {
        let id_node = eb.constant(json!(asset_id));
        let img = eb.call("Image.load", &[("id", &id_node)]);
        if bands_to_keep.is_empty() {
            img
        } else {
            let sel = eb.constant(json!(bands_to_keep));
            eb.call("Image.select", &[("input", &img), ("bandSelectors", &sel)])
        }
    } else {
        let col = eb.filtered_collection(
            asset_id, geom_node, start_date, end_date, cloud_prop, max_cloud,
        );
        let masked_col = eb.apply_cloud_mask(&col, cloud_mask_strategy);
        if is_s1_grd_asset(asset_id) && sar_linear_power {
            eb.composite_s1_linear_power(&masked_col, reducer_mode, bands_to_keep)
        } else {
            eb.composite_and_select_bands(&masked_col, reducer_mode, bands_to_keep)
        }
    }
}

// ============================================================================
// Artifact Persistence Registry (bridges Safe Agent Traces <-> Rich UI Overlays)
// ============================================================================

/// Strict path-segment validation for session IDs and artifact IDs to prevent
/// path traversal (`..`, `/`, `\`, NUL) and non-ASCII filesystem quirks.
pub fn is_safe_artifact_segment(raw: &str) -> bool {
    let trimmed = raw.trim();
    !trimmed.is_empty()
        && trimmed.len() <= 128
        && trimmed == raw
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn session_artifacts_dir(app_data_dir: &Path, session_id: &str) -> Result<PathBuf, String> {
    if !is_safe_artifact_segment(session_id) {
        return Err("GEE_ARTIFACT_INVALID_SESSION_ID".to_owned());
    }
    Ok(app_data_dir
        .join("sessions")
        .join(session_id)
        .join("artifacts"))
}

fn ensure_safe_artifact_subdir(
    parent: &Path,
    segment: &str,
    create_if_missing: bool,
) -> Result<Option<PathBuf>, String> {
    let dir = parent.join(segment);
    match fs::symlink_metadata(&dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
                return Err("GEE_SESSION_ARTIFACT_UNSAFE_PATH".to_owned());
            }
            Ok(Some(dir))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            if create_if_missing {
                fs::create_dir(&dir).map_err(|e| format!("GEE_SESSION_ARTIFACT_MKDIR_ERR: {e}"))?;
                Ok(Some(dir))
            } else {
                Ok(None)
            }
        }
        Err(err) => Err(format!("GEE_SESSION_ARTIFACT_STAT_ERR: {err}")),
    }
}

pub fn store_session_gee_artifact(
    app_data_dir: &Path,
    session_id: &str,
    record: GeeArtifactRecord,
) -> Result<String, String> {
    if !is_safe_artifact_segment(session_id) {
        return Err("GEE_ARTIFACT_INVALID_SESSION_ID".to_owned());
    }
    if !is_safe_artifact_segment(&record.artifact_id) {
        return Err("GEE_ARTIFACT_INVALID_ID".to_owned());
    }
    let id = record.artifact_id.clone();
    let sessions_dir = ensure_safe_artifact_subdir(app_data_dir, "sessions", true)?
        .ok_or_else(|| "GEE_SESSION_ARTIFACT_MKDIR_ERR".to_owned())?;
    let session_dir = ensure_safe_artifact_subdir(&sessions_dir, session_id, true)?
        .ok_or_else(|| "GEE_SESSION_ARTIFACT_MKDIR_ERR".to_owned())?;
    let artifacts_dir = ensure_safe_artifact_subdir(&session_dir, "artifacts", true)?
        .ok_or_else(|| "GEE_SESSION_ARTIFACT_MKDIR_ERR".to_owned())?;

    let path = artifacts_dir.join(format!("{id}.json"));
    if let Ok(meta) = fs::symlink_metadata(&path) {
        if meta.file_type().is_symlink() || meta.file_type().is_dir() {
            return Err("GEE_SESSION_ARTIFACT_UNSAFE_PATH".to_owned());
        }
    }
    let bytes = serde_json::to_vec_pretty(&record)
        .map_err(|e| format!("GEE_ARTIFACT_SERIALIZE_ERR: {e}"))?;
    let tmp_path = artifacts_dir.join(format!("{id}.json.tmp.{}", std::process::id()));
    if let Ok(meta) = fs::symlink_metadata(&tmp_path) {
        if meta.file_type().is_symlink() || meta.file_type().is_dir() {
            return Err("GEE_SESSION_ARTIFACT_UNSAFE_PATH".to_owned());
        }
        let _ = fs::remove_file(&tmp_path);
    }
    fs::write(&tmp_path, &bytes).map_err(|e| format!("GEE_SESSION_ARTIFACT_WRITE_ERR: {e}"))?;
    fs::rename(&tmp_path, &path).map_err(|e| {
        let _ = fs::remove_file(&tmp_path);
        format!("GEE_SESSION_ARTIFACT_RENAME_ERR: {e}")
    })?;
    // Session-scoped artifacts are always loaded directly from disk (`load_session_gee_artifact`)
    // to enforce strict session isolation; never keep dead write-only copies in ARTIFACT_CACHE.
    Ok(id)
}

/// Reads an artifact strictly from `sessions/{session_id}/artifacts/{artifact_id}.json`.
///
/// There is deliberately no fallback to the global `gee_artifacts/` store or the
/// global `ARTIFACT_CACHE[artifact_id]` bucket: it would break per-session isolation
/// (cross-session reads) and keep returning artifacts after session delete / turn
/// truncation cleaned only the session directory.
pub fn load_session_gee_artifact(
    app_data_dir: &Path,
    session_id: &str,
    artifact_id: &str,
) -> Result<GeeArtifactRecord, String> {
    if !is_safe_artifact_segment(session_id) {
        return Err("GEE_ARTIFACT_INVALID_SESSION_ID".to_owned());
    }
    if !is_safe_artifact_segment(artifact_id) {
        return Err("GEE_ARTIFACT_INVALID_ID".to_owned());
    }
    if let Some(sessions_dir) = ensure_safe_artifact_subdir(app_data_dir, "sessions", false)? {
        if let Some(session_dir) = ensure_safe_artifact_subdir(&sessions_dir, session_id, false)? {
            if let Some(artifacts_dir) =
                ensure_safe_artifact_subdir(&session_dir, "artifacts", false)?
            {
                let session_path = artifacts_dir.join(format!("{artifact_id}.json"));
                match fs::symlink_metadata(&session_path) {
                    Ok(meta) => {
                        if meta.file_type().is_symlink() || !meta.file_type().is_file() {
                            return Err("GEE_SESSION_ARTIFACT_UNSAFE_PATH".to_owned());
                        }
                        let raw = fs::read_to_string(&session_path)
                            .map_err(|e| format!("GEE_ARTIFACT_READ_ERR: {e}"))?;
                        return serde_json::from_str(&raw)
                            .map_err(|e| format!("GEE_ARTIFACT_PARSE_ERR: {e}"));
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                    Err(err) => return Err(format!("GEE_ARTIFACT_STAT_ERR: {err}")),
                }
            }
        }
    }
    Err(format!(
        "GEE_ARTIFACT_NOT_FOUND: 未找到编号为 {artifact_id} 的分析图层"
    ))
}

/// Drops every cached session-scoped artifact entry for `session_id`.
///
/// Called by the desktop host after session delete / turn truncation so the
/// in-memory cache cannot outlive the session artifacts removed on disk.
pub fn clear_session_artifact_cache(session_id: &str) {
    let _lifecycle = SESSION_ARTIFACT_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Ok(mut guard) = ARTIFACT_CACHE.lock() {
        let prefix = format!("{session_id}::");
        guard.retain_not_prefixed(&prefix);
    }
}

/// Removes one session-scoped artifact file and its cache entry, used when a
/// late card execution completes for a turn that was reverted while in flight.
pub fn remove_session_gee_artifact(
    app_data_dir: &Path,
    session_id: &str,
    artifact_id: &str,
) -> bool {
    if !is_safe_artifact_segment(session_id) || !is_safe_artifact_segment(artifact_id) {
        return false;
    }
    let _lifecycle = SESSION_ARTIFACT_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Ok(mut guard) = ARTIFACT_CACHE.lock() {
        guard.remove(&format!("{session_id}::{artifact_id}"));
    }
    let Ok(artifacts_dir) = session_artifacts_dir(app_data_dir, session_id) else {
        return false;
    };
    let path = artifacts_dir.join(format!("{artifact_id}.json"));
    match fs::symlink_metadata(&path) {
        Ok(meta) if meta.file_type().is_file() && !meta.file_type().is_symlink() => {
            fs::remove_file(&path).is_ok()
        }
        _ => false,
    }
}

/// Updates an existing artifact file in place without ever creating missing
/// session/artifact directories or resurrecting a deleted/rolled-back artifact.
fn update_existing_artifact_for_scope(
    app_data_dir: &Path,
    session_scope: Option<&str>,
    record: GeeArtifactRecord,
    can_persist: Option<&dyn Fn() -> bool>,
) -> Result<(), String> {
    let _lifecycle = SESSION_ARTIFACT_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(guard) = can_persist {
        if !guard() {
            return Err(
                "GEE_RESTYLE_SESSION_CHANGED: 会话已回滚或删除，已取消写回样式更新".to_owned(),
            );
        }
    }
    let id = record.artifact_id.clone();
    if !is_safe_artifact_segment(&id) {
        return Err("GEE_ARTIFACT_INVALID_ID".to_owned());
    }
    if let Some(session_id) = session_scope {
        if !is_safe_artifact_segment(session_id) {
            return Err("GEE_ARTIFACT_INVALID_SESSION_ID".to_owned());
        }
        let sessions_dir = ensure_safe_artifact_subdir(app_data_dir, "sessions", false)?
            .ok_or_else(|| format!("GEE_ARTIFACT_NOT_FOUND: 未找到编号为 {id} 的分析图层"))?;
        let session_dir = ensure_safe_artifact_subdir(&sessions_dir, session_id, false)?
            .ok_or_else(|| format!("GEE_ARTIFACT_NOT_FOUND: 未找到编号为 {id} 的分析图层"))?;
        let artifacts_dir = ensure_safe_artifact_subdir(&session_dir, "artifacts", false)?
            .ok_or_else(|| format!("GEE_ARTIFACT_NOT_FOUND: 未找到编号为 {id} 的分析图层"))?;
        let path = artifacts_dir.join(format!("{id}.json"));
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_file() && !meta.file_type().is_symlink() => {}
            Ok(_) => return Err("GEE_SESSION_ARTIFACT_UNSAFE_PATH".to_owned()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(format!(
                    "GEE_ARTIFACT_NOT_FOUND: 未找到编号为 {id} 的分析图层"
                ));
            }
            Err(err) => return Err(format!("GEE_ARTIFACT_STAT_ERR: {err}")),
        }
        let bytes = serde_json::to_vec_pretty(&record)
            .map_err(|e| format!("GEE_ARTIFACT_SERIALIZE_ERR: {e}"))?;
        let tmp_path = artifacts_dir.join(format!("{id}.json.tmp.{}", std::process::id()));
        if let Ok(meta) = fs::symlink_metadata(&tmp_path) {
            if meta.file_type().is_symlink() || meta.file_type().is_dir() {
                return Err("GEE_SESSION_ARTIFACT_UNSAFE_PATH".to_owned());
            }
            let _ = fs::remove_file(&tmp_path);
        }
        fs::write(&tmp_path, &bytes).map_err(|e| format!("GEE_SESSION_ARTIFACT_WRITE_ERR: {e}"))?;
        fs::rename(&tmp_path, &path).map_err(|e| {
            let _ = fs::remove_file(&tmp_path);
            format!("GEE_SESSION_ARTIFACT_RENAME_ERR: {e}")
        })?;
        return Ok(());
    }

    let artifacts_dir = app_data_dir.join("gee_artifacts");
    let path = artifacts_dir.join(format!("{id}.json"));
    match fs::symlink_metadata(&path) {
        Ok(meta) if meta.file_type().is_file() && !meta.file_type().is_symlink() => {}
        Ok(_) => return Err("GEE_ARTIFACT_UNSAFE_PATH".to_owned()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            if let Ok(mut guard) = ARTIFACT_CACHE.lock() {
                guard.remove(&id);
            }
            return Err(format!(
                "GEE_ARTIFACT_NOT_FOUND: 未找到编号为 {id} 的分析图层"
            ));
        }
        Err(err) => return Err(format!("GEE_ARTIFACT_STAT_ERR: {err}")),
    }
    let bytes = serde_json::to_vec_pretty(&record)
        .map_err(|e| format!("GEE_ARTIFACT_SERIALIZE_ERR: {e}"))?;
    crate::geodata_tools::atomic_write_bytes_exclusive(&path, &bytes, "GEE_ARTIFACT")?;
    if let Ok(mut guard) = ARTIFACT_CACHE.lock() {
        guard.insert(id, record);
    }
    Ok(())
}

/// Stores an artifact under the active agent session directory when `session_id`
/// is set, otherwise in the legacy global `gee_artifacts/` store (manual flows).
///
/// Agent sessions never write the global copy, so cross-session fallback and
/// session cleanup cannot leave a shared artifact behind.
fn store_artifact_for_scope(
    app_data_dir: &Path,
    session_id: Option<&str>,
    record: GeeArtifactRecord,
) -> String {
    if let Some(sid) = session_id {
        let id = record.artifact_id.clone();
        if is_safe_artifact_segment(sid) {
            let _ = store_session_gee_artifact(app_data_dir, sid, record);
        }
        // Never fall back to the global store for an agent-session write: an
        // invalid or unwritable session store must not leak artifacts across sessions.
        return id;
    }
    store_gee_artifact(app_data_dir, record)
}

pub fn store_gee_artifact(app_data_dir: &Path, record: GeeArtifactRecord) -> String {
    let id = record.artifact_id.clone();
    if let Ok(mut guard) = ARTIFACT_CACHE.lock() {
        guard.insert(id.clone(), record.clone());
    }
    let dir = app_data_dir.join("gee_artifacts");
    let path = dir.join(format!("{id}.json"));
    if let Ok(bytes) = serde_json::to_vec_pretty(&record) {
        let _ = crate::geodata_tools::atomic_write_bytes_exclusive(&path, &bytes, "GEE_ARTIFACT");
    }
    id
}

pub fn load_gee_artifact(
    app_data_dir: &Path,
    artifact_id: &str,
) -> Result<GeeArtifactRecord, String> {
    let clean_id: String = artifact_id
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    if clean_id.is_empty() {
        return Err("GEE_ARTIFACT_ID_EMPTY".to_owned());
    }
    if let Ok(mut guard) = ARTIFACT_CACHE.lock() {
        if let Some(rec) = guard.get(&clean_id) {
            return Ok(rec.clone());
        }
    }
    let path = app_data_dir
        .join("gee_artifacts")
        .join(format!("{clean_id}.json"));
    let raw = fs::read_to_string(&path)
        .map_err(|_| format!("GEE_ARTIFACT_NOT_FOUND: 未找到编号为 {clean_id} 的分析图层"))?;
    serde_json::from_str(&raw).map_err(|e| format!("GEE_ARTIFACT_PARSE_ERR: {e}"))
}

fn new_artifact_id(seed: &str) -> String {
    let h = sha256_hex(&format!(
        "{seed}:{}:{}",
        now_epoch_secs(),
        std::process::id()
    ));
    format!("gee-art-{}", &h[..10])
}

// ============================================================================
// High-Level Operations: Verify, Pre-Flight Check, Cloud Analyze, Chunked GeoTIFF
// ============================================================================

pub fn verify_gee_account(
    app_data_dir: &Path,
    override_project_id: Option<&str>,
    override_secret: Option<&str>,
) -> Result<Value, String> {
    let client = build_gee_http_client(app_data_dir, 25)?;
    let override_mat = if let Some(sec) = override_secret.map(str::trim).filter(|s| !s.is_empty()) {
        Some(parse_credential_payload(sec, override_project_id)?)
    } else {
        None
    };

    let t0 = std::time::Instant::now();
    let (project_id, access_token) =
        resolve_gee_access_token(app_data_dir, &client, override_mat.as_ref())?;

    let mut tracker = GeeCallTracker::new();
    let mut eb = ExprBuilder::new();
    let one = eb.constant(json!(1));
    let res = compute_value(
        &client,
        &project_id,
        &access_token,
        eb.build(&one),
        &mut tracker,
    );
    let latency_ms = t0.elapsed().as_millis() as u64;
    finalize_gee_tracker(
        app_data_dir,
        Some((&client, &project_id, &access_token)),
        GeeLedgerOpKind::GeneralRequest,
        res.as_ref().is_ok_and(|v| v.as_i64() == Some(1)),
        tracker,
    );
    let res = res?;

    if res.as_i64() != Some(1) {
        return Err(format!("GEE_VERIFY_UNEXPECTED_RESULT: {res}"));
    }

    Ok(json!({
        "ok": true,
        "verified": true,
        "project_id": project_id,
        "latency_ms": latency_ms,
        "message_zh": format!("Google Earth Engine 云端计算与下载接口连通正常（项目 {}，耗时 {} ms）", project_id, latency_ms),
    }))
}

const LOCAL_PROXY_CANDIDATE_PORTS: &[u16] = &[7890, 7897, 10808, 10809];

/// Redacts embedded `user:pass@` credentials across ALL `scheme://` URLs in a
/// string (including multi-URL transport errors) before exposing them in
/// diagnostic payloads or logs.
pub fn redact_proxy_url_credentials(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut cursor = 0usize;
    while cursor < raw.len() {
        let rem = &raw[cursor..];
        let Some(rel_sep) = rem.find("://") else {
            out.push_str(rem);
            break;
        };
        let auth_start = cursor + rel_sep + 3;
        out.push_str(&raw[cursor..auth_start]);
        let rest = &raw[auth_start..];
        let authority_end = rest
            .find([
                '/', '?', '#', ' ', '\t', '\n', '\r', '"', '\'', ')', ']', '>', ',', ';',
            ])
            .unwrap_or(rest.len());
        let authority = &rest[..authority_end];
        if let Some(at_pos) = authority.rfind('@') {
            out.push_str("<redacted>@");
            out.push_str(&authority[at_pos + 1..]);
        } else {
            out.push_str(authority);
        }
        cursor = auth_start + authority_end;
    }
    out
}

fn sanitize_gee_diag_detail(raw: &str) -> String {
    let redacted_urls = redact_proxy_url_credentials(raw);
    crate::diagnostics::sanitize_diagnostic_text(&redacted_urls, 500)
}

fn is_valid_gee_project_id(project_id: &str) -> bool {
    let trimmed = project_id.trim();
    if trimmed.is_empty()
        || trimmed.len() > 128
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains("..")
    {
        return false;
    }
    trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b':' | b'_' | b'-'))
}

/// Runs bounded loopback TCP checks against common local proxy ports (only invoked
/// when Step 1 network reachability fails).
pub fn probe_local_proxy_candidates(timeout_ms: u64) -> Vec<u16> {
    use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};

    let timeout = Duration::from_millis(timeout_ms.clamp(50, 500));
    let mut open_ports = Vec::new();
    for &port in LOCAL_PROXY_CANDIDATE_PORTS {
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
        if TcpStream::connect_timeout(&addr, timeout).is_ok() {
            open_ports.push(port);
        }
    }
    open_ports
}

fn classify_gee_rpc_diag_error(err: &str) -> &'static str {
    let lower = err.to_ascii_lowercase();
    if lower.contains("http 429")
        || lower.contains("too many requests")
        || lower.contains("quota")
        || lower.contains("rate limit")
    {
        "QUOTA_EXCEEDED"
    } else if lower.contains("not registered")
        || lower.contains("not enabled")
        || lower.contains("project not found")
        || lower.contains("http 404")
    {
        "PROJECT_NOT_REGISTERED"
    } else if lower.contains("http 403")
        || lower.contains("permission")
        || lower.contains("forbidden")
        || lower.contains("iam")
    {
        "IAM_PERMISSION_DENIED"
    } else {
        "GEE_RPC_FAILED"
    }
}

/// 3-step short-circuit GEE connection diagnostic:
/// 1. `network_proxy`: probes GEE endpoint reachability via effective proxy (redacting any proxy credentials);
///    on failure checks loopback proxy candidates (200 ms timeout) and short-circuits.
/// 2. `credentials`: loads/validates credentials and resolves OAuth2 access token; short-circuits on failure.
/// 3. `gee_rpc`: invokes `computeValue(1)` to verify project registration, IAM permissions, and quota.
pub fn diagnose_gee_connection(
    app_data_dir: &Path,
    override_project_id: Option<&str>,
    override_secret: Option<&str>,
) -> Value {
    diagnose_gee_connection_with_base(
        app_data_dir,
        "https://earthengine.googleapis.com",
        override_project_id,
        override_secret,
        true,
    )
}

fn diagnose_gee_connection_with_base(
    app_data_dir: &Path,
    api_base: &str,
    override_project_id: Option<&str>,
    override_secret: Option<&str>,
    scan_local_proxies: bool,
) -> Value {
    let effective_proxy_redacted =
        detect_effective_proxy_url(app_data_dir).map(|u| redact_proxy_url_credentials(&u));
    let mut steps: Vec<Value> = Vec::with_capacity(3);

    // Step 1: network_proxy
    let t1 = std::time::Instant::now();
    let client = match build_gee_http_client(app_data_dir, 12) {
        Ok(c) => c,
        Err(err) => {
            steps.push(json!({
                "step": "network_proxy",
                "ok": false,
                "latency_ms": t1.elapsed().as_millis() as u64,
                "error_code": "HTTP_CLIENT_INIT_FAILED",
                "detail": sanitize_gee_diag_detail(&err),
            }));
            return json!({
                "ok": false,
                "failed_step": "network_proxy",
                "error_code": "HTTP_CLIENT_INIT_FAILED",
                "effective_proxy_redacted": effective_proxy_redacted,
                "candidate_local_proxy_ports": [],
                "steps": steps,
                "message_zh": "初始化 GEE 网络客户端失败，请检查代理配置。",
            });
        }
    };

    let probe_url = format!("{}/", api_base.trim_end_matches('/'));
    match client
        .head(&probe_url)
        .timeout(Duration::from_secs(12))
        .send()
    {
        Ok(resp) => {
            steps.push(json!({
                "step": "network_proxy",
                "ok": true,
                "latency_ms": t1.elapsed().as_millis() as u64,
                "http_status": resp.status().as_u16(),
                "error_code": Value::Null,
            }));
        }
        Err(err) => {
            let err_str = err.to_string();
            let lower = err_str.to_ascii_lowercase();
            let code = if err.is_timeout() {
                "NETWORK_TIMEOUT"
            } else if lower.contains("tls")
                || lower.contains("ssl")
                || lower.contains("certificate")
                || lower.contains("cert")
            {
                "TLS_CERTIFICATE_ERROR"
            } else {
                "NETWORK_UNREACHABLE"
            };
            let candidate_ports = if scan_local_proxies {
                probe_local_proxy_candidates(200)
            } else {
                Vec::new()
            };
            let redacted_detail = sanitize_gee_diag_detail(&err_str);
            steps.push(json!({
                "step": "network_proxy",
                "ok": false,
                "latency_ms": t1.elapsed().as_millis() as u64,
                "error_code": code,
                "detail": redacted_detail,
            }));
            let hint_zh = if !candidate_ports.is_empty() {
                format!(
                    "无法直连 Google Earth Engine（{code}）；检测到本机代理候选端口 {:?}，可在网络设置中启用对应代理后重试。",
                    candidate_ports
                )
            } else {
                format!("无法连接 Google Earth Engine（{code}），请检查网络或代理设置。")
            };
            return json!({
                "ok": false,
                "failed_step": "network_proxy",
                "error_code": code,
                "effective_proxy_redacted": effective_proxy_redacted,
                "candidate_local_proxy_ports": candidate_ports,
                "steps": steps,
                "message_zh": hint_zh,
            });
        }
    }

    // Step 2: credentials
    let t2 = std::time::Instant::now();
    let override_mat = match override_secret.map(str::trim).filter(|s| !s.is_empty()) {
        Some(sec) => match parse_credential_payload(sec, override_project_id) {
            Ok(mat) => Some(mat),
            Err(err) => {
                steps.push(json!({
                    "step": "credentials",
                    "ok": false,
                    "latency_ms": t2.elapsed().as_millis() as u64,
                    "error_code": "INVALID_CREDENTIAL_PAYLOAD",
                    "detail": sanitize_gee_diag_detail(&err),
                }));
                return json!({
                    "ok": false,
                    "failed_step": "credentials",
                    "error_code": "INVALID_CREDENTIAL_PAYLOAD",
                    "effective_proxy_redacted": effective_proxy_redacted,
                    "candidate_local_proxy_ports": [],
                    "steps": steps,
                    "message_zh": "GEE 凭据格式无效，请检查 Service Account JSON 或 OAuth 凭据内容。",
                });
            }
        },
        None => match load_saved_gee_credentials(app_data_dir) {
            Ok(Some(mat)) => Some(mat),
            Ok(None) => {
                steps.push(json!({
                    "step": "credentials",
                    "ok": false,
                    "latency_ms": t2.elapsed().as_millis() as u64,
                    "error_code": "CREDENTIAL_MISSING",
                    "detail": "GEE_ACCOUNT_NOT_CONFIGURED",
                }));
                return json!({
                    "ok": false,
                    "failed_step": "credentials",
                    "error_code": "CREDENTIAL_MISSING",
                    "effective_proxy_redacted": effective_proxy_redacted,
                    "candidate_local_proxy_ports": [],
                    "steps": steps,
                    "message_zh": "尚未配置 Google Earth Engine 账号凭据。",
                });
            }
            Err(err) => {
                steps.push(json!({
                    "step": "credentials",
                    "ok": false,
                    "latency_ms": t2.elapsed().as_millis() as u64,
                    "error_code": "INVALID_CREDENTIAL_PAYLOAD",
                    "detail": sanitize_gee_diag_detail(&err),
                }));
                return json!({
                    "ok": false,
                    "failed_step": "credentials",
                    "error_code": "INVALID_CREDENTIAL_PAYLOAD",
                    "effective_proxy_redacted": effective_proxy_redacted,
                    "candidate_local_proxy_ports": [],
                    "steps": steps,
                    "message_zh": "已保存的 GEE 凭据解析失败，请重新配置。",
                });
            }
        },
    };

    let (project_id, access_token) = match resolve_gee_access_token(
        app_data_dir,
        &client,
        override_mat.as_ref(),
    ) {
        Ok(pair) => {
            if !is_valid_gee_project_id(&pair.0) {
                steps.push(json!({
                    "step": "credentials",
                    "ok": false,
                    "latency_ms": t2.elapsed().as_millis() as u64,
                    "error_code": "INVALID_PROJECT_ID",
                    "detail": "GEE_INVALID_PROJECT_ID: project_id must match [A-Za-z0-9.:_-]+ without path traversal",
                }));
                return json!({
                    "ok": false,
                    "failed_step": "credentials",
                    "error_code": "INVALID_PROJECT_ID",
                    "effective_proxy_redacted": effective_proxy_redacted,
                    "candidate_local_proxy_ports": [],
                    "steps": steps,
                    "message_zh": "GEE 项目 ID 格式非法（仅允许字母、数字、点、冒号、下划线与连字符，禁止路径穿越字符）。",
                });
            }
            steps.push(json!({
                "step": "credentials",
                "ok": true,
                "latency_ms": t2.elapsed().as_millis() as u64,
                "project_id": pair.0,
                "error_code": Value::Null,
            }));
            pair
        }
        Err(err) => {
            steps.push(json!({
                "step": "credentials",
                "ok": false,
                "latency_ms": t2.elapsed().as_millis() as u64,
                "error_code": "TOKEN_EXCHANGE_FAILED",
                "detail": sanitize_gee_diag_detail(&err),
            }));
            return json!({
                "ok": false,
                "failed_step": "credentials",
                "error_code": "TOKEN_EXCHANGE_FAILED",
                "effective_proxy_redacted": effective_proxy_redacted,
                "candidate_local_proxy_ports": [],
                "steps": steps,
                "message_zh": "GEE 访问令牌签发或刷新失败，请检查密钥有效性与代理连通性。",
            });
        }
    };

    // Step 3: gee_rpc (`computeValue(1)`)
    let t3 = std::time::Instant::now();
    let mut eb = ExprBuilder::new();
    let one = eb.constant(json!(1));
    let rpc_url = format!(
        "{}/v1/projects/{}/value:compute",
        api_base.trim_end_matches('/'),
        project_id
    );
    let rpc_res = client
        .post(&rpc_url)
        .bearer_auth(&access_token)
        .header("x-goog-user-project", &project_id)
        .json(&json!({ "expression": eb.build(&one) }))
        .timeout(Duration::from_secs(15))
        .send()
        .map_err(|e| format!("GEE_RPC_TRANSPORT_ERROR: {e}"))
        .and_then(|resp| {
            let status = resp.status().as_u16();
            let text = resp.text().unwrap_or_default();
            if !(200..300).contains(&status) {
                return Err(format!("GEE_API_ERROR (HTTP {status}): {text}"));
            }
            let parsed: Value = serde_json::from_str(&text)
                .map_err(|e| format!("GEE_RPC_JSON_PARSE_FAILED: {e}"))?;
            let val = parsed.get("result").unwrap_or(&parsed);
            if val.as_i64() != Some(1) {
                return Err(format!("GEE_VERIFY_UNEXPECTED_RESULT: {val}"));
            }
            Ok(())
        });

    match rpc_res {
        Ok(()) => {
            let rpc_ms = t3.elapsed().as_millis() as u64;
            steps.push(json!({
                "step": "gee_rpc",
                "ok": true,
                "latency_ms": rpc_ms,
                "error_code": Value::Null,
            }));
            json!({
                "ok": true,
                "failed_step": Value::Null,
                "error_code": Value::Null,
                "project_id": project_id,
                "effective_proxy_redacted": effective_proxy_redacted,
                "candidate_local_proxy_ports": [],
                "steps": steps,
                "message_zh": format!(
                    "GEE 三步连接诊断全部通过（项目 {}，computeValue 耗时 {} ms）。",
                    project_id, rpc_ms
                ),
            })
        }
        Err(err) => {
            let code = classify_gee_rpc_diag_error(&err);
            steps.push(json!({
                "step": "gee_rpc",
                "ok": false,
                "latency_ms": t3.elapsed().as_millis() as u64,
                "error_code": code,
                "detail": sanitize_gee_diag_detail(&err),
            }));
            let msg = match code {
                "PROJECT_NOT_REGISTERED" => {
                    format!("GEE 项目 {project_id} 尚未注册或未启用 Earth Engine API。")
                }
                "IAM_PERMISSION_DENIED" => {
                    format!("当前凭据缺少项目 {project_id} 的 Earth Engine IAM 权限。")
                }
                "QUOTA_EXCEEDED" => "GEE 项目配额或并发已达上限，请稍后重试。".to_owned(),
                _ => format!("GEE computeValue RPC 探测失败（{code}）。"),
            };
            json!({
                "ok": false,
                "failed_step": "gee_rpc",
                "error_code": code,
                "project_id": project_id,
                "effective_proxy_redacted": effective_proxy_redacted,
                "candidate_local_proxy_ports": [],
                "steps": steps,
                "message_zh": msg,
            })
        }
    }
}

pub(crate) fn is_static_dem_or_timeless_asset(
    asset_id: &str,
    profile: Option<&GeeDatasetProfile>,
) -> bool {
    if let Some(p) = profile {
        if p.asset_type == "image"
            || p.tags
                .split(|c: char| !c.is_ascii_alphanumeric())
                .any(|tok| tok.eq_ignore_ascii_case("dem") || tok.eq_ignore_ascii_case("elevation"))
        {
            return true;
        }
    }
    let upper = asset_id.trim().to_ascii_uppercase();
    upper.contains("/DEM/")
        || upper.contains("COPERNICUS/DEM")
        || upper.contains("FABDEM")
        || upper.contains("AW3D30")
        || upper.contains("NASADEM")
        || upper.contains("SRTM")
        || upper.contains("MERIT/DEM")
        || upper.contains("ESA/WORLDCOVER")
        || upper.contains("JRC/GSW1_4/GLOBALSURFACEWATER")
        || upper.contains("JRC/GHSL")
        || upper.contains("GHSL_BUILT")
        || upper.contains("GLOBAL_FOREST_CHANGE")
        || upper.contains("GEM-15")
}

/// Checks whether two WGS-84 bounding boxes `[west, south, east, north]` intersect.
pub fn bbox_intersects(a: [f64; 4], b: [f64; 4]) -> bool {
    let a_min_x = a[0].min(a[2]);
    let a_max_x = a[0].max(a[2]);
    let a_min_y = a[1].min(a[3]);
    let a_max_y = a[1].max(a[3]);
    let b_min_x = b[0].min(b[2]);
    let b_max_x = b[0].max(b[2]);
    let b_min_y = b[1].min(b[3]);
    let b_max_y = b[1].max(b[3]);
    a_min_x <= b_max_x && a_max_x >= b_min_x && a_min_y <= b_max_y && a_max_y >= b_min_y
}

fn format_gee_epoch_ms_iso(ms: i64) -> String {
    let total_secs = ms.div_euclid(1000);
    let days = total_secs.div_euclid(86_400);
    let secs_of_day = total_secs.rem_euclid(86_400);
    let hh = secs_of_day / 3600;
    let mm = (secs_of_day % 3600) / 60;
    let ss = secs_of_day % 60;
    let z = days + 719_468;
    let era = (if z >= 0 { z } else { z - 146_096 }) / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y_final = if m <= 2 { y + 1 } else { y };
    format!("{y_final:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}Z")
}

#[allow(clippy::too_many_arguments)]
fn build_collection_scenes_expr(
    asset_id: &str,
    bbox: [f64; 4],
    start_date: Option<&str>,
    end_date: Option<&str>,
    cloud_prop: Option<&str>,
    max_cloud: Option<f64>,
    sar_polarization: Option<&str>,
    orbit_direction: Option<&str>,
) -> Value {
    let mut eb_s = ExprBuilder::new();
    let geom_s = eb_s.rectangle(bbox);
    let col_raw = eb_s.filtered_collection(
        asset_id, &geom_s, start_date, end_date, cloud_prop, max_cloud,
    );
    let col_s = eb_s.apply_sar_filters(col_raw, asset_id, sar_polarization, orbit_direction);
    let lim_n = eb_s.constant(json!(50));
    let sort_k = eb_s.constant(json!("system:time_start"));
    let asc_n = eb_s.constant(json!(false));
    let limited = eb_s.call(
        "Collection.limit",
        &[
            ("collection", &col_s),
            ("limit", &lim_n),
            ("key", &sort_k),
            ("ascending", &asc_n),
        ],
    );
    let p_idx = eb_s.constant(json!("system:index"));
    let ids_node = eb_s.call(
        "AggregateFeatureCollection.array",
        &[("collection", &limited), ("property", &p_idx)],
    );
    let p_time = eb_s.constant(json!("system:time_start"));
    let times_node = eb_s.call(
        "AggregateFeatureCollection.array",
        &[("collection", &limited), ("property", &p_time)],
    );
    let clouds_node = cloud_prop.map(|cp| {
        let p_cp = eb_s.constant(json!(cp));
        eb_s.call(
            "AggregateFeatureCollection.array",
            &[("collection", &limited), ("property", &p_cp)],
        )
    });
    let mut dict_vals = serde_json::Map::new();
    dict_vals.insert("ids".into(), json!({ "valueReference": ids_node }));
    dict_vals.insert("times".into(), json!({ "valueReference": times_node }));
    if let Some(cn) = clouds_node {
        dict_vals.insert("clouds".into(), json!({ "valueReference": cn }));
    }
    let dict_root = eb_s.alloc(json!({ "dictionaryValue": { "values": dict_vals } }));
    eb_s.build(&dict_root)
}

#[allow(clippy::too_many_arguments)]
fn compute_collection_scenes(
    client: &reqwest::blocking::Client,
    project_id: &str,
    access_token: &str,
    asset_id: &str,
    bbox: [f64; 4],
    start_date: Option<&str>,
    end_date: Option<&str>,
    cloud_prop: Option<&str>,
    max_cloud: Option<f64>,
    sar_polarization: Option<&str>,
    orbit_direction: Option<&str>,
    tracker: &mut GeeCallTracker,
) -> Vec<Value> {
    let expr = build_collection_scenes_expr(
        asset_id,
        bbox,
        start_date,
        end_date,
        cloud_prop,
        max_cloud,
        sar_polarization,
        orbit_direction,
    );
    let Ok(res) = compute_value(client, project_id, access_token, expr, tracker) else {
        return Vec::new();
    };
    let Some(ids) = res.get("ids").and_then(Value::as_array) else {
        return Vec::new();
    };
    let times = res.get("times").and_then(Value::as_array);
    let clouds = res.get("clouds").and_then(Value::as_array);
    let trimmed_base = asset_id.trim_end_matches('/');

    let mut out = Vec::with_capacity(ids.len().min(50));
    for (idx, id_val) in ids.iter().take(50).enumerate() {
        let Some(sys_idx) = id_val.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let image_id = if sys_idx.contains('/') {
            sys_idx.to_owned()
        } else {
            format!("{trimmed_base}/{sys_idx}")
        };
        let acq_date = times
            .and_then(|arr| arr.get(idx))
            .and_then(Value::as_f64)
            .filter(|t| t.is_finite())
            .map(|ms| format_gee_epoch_ms_iso(ms.round() as i64));
        let cloud_cover = clouds.and_then(|arr| arr.get(idx)).and_then(Value::as_f64);
        out.push(json!({
            "id": sys_idx,
            "image_id": image_id,
            "acquisition_date": acq_date,
            "cloud_cover": cloud_cover,
        }));
    }
    out
}

pub fn check_gee_availability(
    app_data_dir: &Path,
    asset_id: &str,
    bbox: [f64; 4],
    start_date: Option<&str>,
    end_date: Option<&str>,
    max_cloud: Option<f64>,
    requested_scale_m: Option<f64>,
) -> Result<Value, String> {
    check_gee_availability_with_filters(
        app_data_dir,
        asset_id,
        bbox,
        start_date,
        end_date,
        max_cloud,
        requested_scale_m,
        None,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn check_gee_availability_with_filters(
    app_data_dir: &Path,
    asset_id: &str,
    bbox: [f64; 4],
    start_date: Option<&str>,
    end_date: Option<&str>,
    max_cloud: Option<f64>,
    requested_scale_m: Option<f64>,
    sar_polarization: Option<&str>,
    orbit_direction: Option<&str>,
) -> Result<Value, String> {
    let trimmed_id = asset_id.trim();
    if trimmed_id.is_empty() {
        return Err("GEE_ASSET_ID_EMPTY: 数据集 ID 不能为空".to_owned());
    }
    let profile = lookup_dataset_profile(trimmed_id);
    let native_scale = requested_scale_m
        .or_else(|| profile.as_ref().map(|p| p.native_scale_m))
        .unwrap_or(30.0);
    let bands_est = profile
        .as_ref()
        .map(|p| p.default_bands.len().max(1))
        .unwrap_or(1);

    let grid_plan: ChunkGridPlan = plan_chunk_grid(bbox, native_scale, bands_est, false, false)?;
    let quota_note_zh = if grid_plan.total_chunks <= AUTO_CHUNK_CONFIRM_THRESHOLD {
        format!(
            "当前研究区按原生 {} 米分辨率共 {} 个分块（<= {} 块），可直接按原生全分辨率下载。",
            grid_plan.requested_scale_m, grid_plan.total_chunks, AUTO_CHUNK_CONFIRM_THRESHOLD
        )
    } else if grid_plan.total_chunks <= HARD_MAX_CHUNKS {
        format!(
            "当前研究区按原生 {} 米分辨率共需 {} 个分块（处于 10–{} 块区间），下载时需确认按原生全分辨率拼接或改用推荐 {} 米轻量分辨率。",
            grid_plan.requested_scale_m,
            grid_plan.total_chunks,
            HARD_MAX_CHUNKS,
            grid_plan.suggested_preview_scale_m
        )
    } else {
        format!(
            "当前研究区按原生 {} 米分辨率共需 {} 个分块（已超过单次在线拼接硬上限 {} 块），不支持静默降采样，请缩小研究区范围（AOI）或改用推荐 {} 米轻量预览分辨率（use_preview_scale: true）。",
            grid_plan.requested_scale_m,
            grid_plan.total_chunks,
            HARD_MAX_CHUNKS,
            grid_plan.suggested_preview_scale_m
        )
    };

    let asset_type = profile
        .as_ref()
        .map(|p| p.asset_type.as_str())
        .unwrap_or("image_collection");

    let default_bands = profile
        .as_ref()
        .map(|p| p.default_bands.clone())
        .unwrap_or_default();

    if let Some(bounds) = known_asset_spatial_bounds(trimmed_id) {
        if !bbox_intersects(bbox, bounds) {
            return Ok(json!({
                "ok": true,
                "dataset": "gee_check_availability",
                "asset_id": trimmed_id,
                "title_zh": profile.as_ref().map(|p| p.title_zh.as_str()).unwrap_or(trimmed_id),
                "asset_type": asset_type,
                "start_date": start_date,
                "end_date": end_date,
                "max_cloud": max_cloud,
                "bands": default_bands,
                "total_scenes": 0,
                "cloud_filtered_scenes": 0,
                "scenes": [],
                "native_scale_m": native_scale,
                "grid_plan": grid_plan,
                "quota_note_zh": quota_note_zh,
                "empty_reason_zh": "当前研究区不在该区域性数据集的空间覆盖范围内（0 景）",
            }));
        }
    }

    let client = build_gee_http_client(app_data_dir, 30)?;
    let (project_id, access_token) = resolve_gee_access_token(app_data_dir, &client, None)?;

    if asset_type == "image" {
        return Ok(json!({
            "ok": true,
            "dataset": "gee_check_availability",
            "asset_id": trimmed_id,
            "title_zh": profile.as_ref().map(|p| p.title_zh.as_str()).unwrap_or(trimmed_id),
            "asset_type": "image",
            "start_date": profile.as_ref().map(|p| p.start_date.as_str()).unwrap_or(""),
            "end_date": profile.as_ref().map(|p| p.end_date.as_str()).unwrap_or(""),
            "bands": default_bands,
            "total_scenes": 1,
            "cloud_filtered_scenes": 1,
            "scenes": [{
                "id": trimmed_id,
                "image_id": trimmed_id,
                "acquisition_date": profile.as_ref().map(|p| p.start_date.as_str()),
                "cloud_cover": Value::Null,
            }],
            "native_scale_m": native_scale,
            "grid_plan": grid_plan,
            "quota_note_zh": quota_note_zh,
        }));
    }

    let cloud_prop = profile.as_ref().and_then(|p| p.cloud_property.as_deref());
    let is_timeless = is_static_dem_or_timeless_asset(trimmed_id, profile.as_ref());
    let eff_start = if is_timeless { None } else { start_date };
    let eff_end = if is_timeless { None } else { end_date };
    let eff_cloud = if is_timeless { None } else { max_cloud };
    let mut tracker = GeeCallTracker::new();
    let outcome: Result<(u64, u64, Vec<Value>), String> = (|| {
        // Compute total scenes (no cloud filter, but with AOI & SAR filters if applicable) and cloud-filtered scenes
        let mut eb_total = ExprBuilder::new();
        let geom_t = eb_total.rectangle(bbox);
        let col_t_raw =
            eb_total.filtered_collection(trimmed_id, &geom_t, eff_start, eff_end, None, None);
        let col_t =
            eb_total.apply_sar_filters(col_t_raw, trimmed_id, sar_polarization, orbit_direction);
        let sz_t = eb_total.call("Collection.size", &[("collection", &col_t)]);
        let total_scenes = compute_value(
            &client,
            &project_id,
            &access_token,
            eb_total.build(&sz_t),
            &mut tracker,
        )?
        .as_u64()
        .unwrap_or(0);

        let cloud_filtered_scenes = if !is_timeless && cloud_prop.is_some() && eff_cloud.is_some() {
            let mut eb_c = ExprBuilder::new();
            let geom_c = eb_c.rectangle(bbox);
            let col_c_raw = eb_c.filtered_collection(
                trimmed_id, &geom_c, eff_start, eff_end, cloud_prop, eff_cloud,
            );
            let col_c =
                eb_c.apply_sar_filters(col_c_raw, trimmed_id, sar_polarization, orbit_direction);
            let sz_c = eb_c.call("Collection.size", &[("collection", &col_c)]);
            compute_value(
                &client,
                &project_id,
                &access_token,
                eb_c.build(&sz_c),
                &mut tracker,
            )?
            .as_u64()
            .unwrap_or(0)
        } else {
            total_scenes
        };
        let scenes = if cloud_filtered_scenes > 0 {
            compute_collection_scenes(
                &client,
                &project_id,
                &access_token,
                trimmed_id,
                bbox,
                eff_start,
                eff_end,
                cloud_prop,
                eff_cloud,
                sar_polarization,
                orbit_direction,
                &mut tracker,
            )
        } else {
            Vec::new()
        };
        Ok((total_scenes, cloud_filtered_scenes, scenes))
    })();
    finalize_gee_tracker(
        app_data_dir,
        Some((&client, &project_id, &access_token)),
        GeeLedgerOpKind::GeneralRequest,
        outcome.is_ok(),
        tracker,
    );
    let (total_scenes, cloud_filtered_scenes, scenes) = outcome?;

    let empty_reason_zh = if cloud_filtered_scenes == 0 {
        if trimmed_id.to_ascii_lowercase().contains("gem-15") {
            Some("当前研究区不在 Google GEM-15 官方覆盖范围内（v1 不含中国大陆、俄罗斯、蒙古、朝鲜及南北极，0 景）".to_owned())
        } else if total_scenes > 0 {
            Some(format!(
                "当前时间窗内共有 {total_scenes} 景影像，但满足当前云量上限（<= {}%）的影像为 0 景，可放宽云量上限或扩大时间范围",
                max_cloud.unwrap_or(100.0)
            ))
        } else {
            Some("当前研究区与筛选条件下暂无可用 GEE 影像（0 景）".to_owned())
        }
    } else {
        None
    };

    Ok(json!({
        "ok": true,
        "dataset": "gee_check_availability",
        "asset_id": trimmed_id,
        "title_zh": profile.as_ref().map(|p| p.title_zh.as_str()).unwrap_or(trimmed_id),
        "asset_type": "image_collection",
        "start_date": start_date,
        "end_date": end_date,
        "max_cloud": max_cloud,
        "bands": default_bands,
        "total_scenes": total_scenes,
        "cloud_filtered_scenes": cloud_filtered_scenes,
        "scenes": scenes,
        "native_scale_m": native_scale,
        "grid_plan": grid_plan,
        "quota_note_zh": quota_note_zh,
        "empty_reason_zh": empty_reason_zh,
    }))
}

#[derive(Clone, Debug, Deserialize, Default)]
pub struct GeeCloudAnalyzeParams {
    pub asset_id: Option<String>,
    /// `"composite"` | `"index"` | `"zonal_stats"` | `"change_detect"` | `"time_series"`
    pub operation: Option<String>,
    pub index_name: Option<String>,
    pub reducer: Option<String>,
    pub bands: Option<Vec<String>>,
    pub bbox: Option<[f64; 4]>,
    pub start_date: Option<String>,
    pub end_date: Option<String>,
    pub before_start_date: Option<String>,
    pub before_end_date: Option<String>,
    pub after_start_date: Option<String>,
    pub after_end_date: Option<String>,
    pub max_cloud: Option<f64>,
    pub scale_m: Option<f64>,
    /// Optional threshold for area calculation in `km²` (e.g. `NDVI > 0.3`, `MNDWI > 0.0`)
    pub threshold: Option<f64>,
    /// `"gt"` (default) or `"lt"`
    pub threshold_op: Option<String>,
    /// Number of stepped intervals for `time_series` (2..=24)
    pub step_count: Option<usize>,
    /// Step size in days for `time_series` (aligned with Agent tool schema)
    pub step_days: Option<u32>,
    /// Pixel-level cloud masking mode: `"auto"` (default) | `"cs_plus"` | `"scl"` | `"qa_pixel"` | `"none"`
    pub cloud_mask_mode: Option<String>,
    /// For Sentinel-1 GRD temporal compositing: convert dB -> linear power (`10^(dB/10)`)
    /// before reducing and convert back (`10*log10(power)`). Defaults to `true`.
    pub sar_linear_power: Option<bool>,
    /// Internal only: when set, produced artifacts are stored exclusively under
    /// `sessions/{session_id}/artifacts` instead of the global `gee_artifacts/` store.
    #[serde(skip)]
    pub(crate) session_scope: Option<String>,
}

fn non_empty_trimmed(opt: Option<&str>) -> Option<&str> {
    opt.map(str::trim).filter(|s| !s.is_empty())
}

pub(crate) fn resolve_change_detect_dates(
    params: &GeeCloudAnalyzeParams,
) -> (String, String, String, String) {
    let before_s = non_empty_trimmed(params.before_start_date.as_deref());
    let before_e = non_empty_trimmed(params.before_end_date.as_deref());
    let after_s = non_empty_trimmed(params.after_start_date.as_deref());
    let after_e = non_empty_trimmed(params.after_end_date.as_deref());
    let main_s = non_empty_trimmed(params.start_date.as_deref());
    let main_e = non_empty_trimmed(params.end_date.as_deref());

    if before_s.is_none() && (after_s.is_some() || after_e.is_some()) {
        let b_start = main_s.unwrap_or("2024-06-01").to_owned();
        let b_end = before_e.or(main_e).unwrap_or("2024-09-01").to_owned();
        let a_start = after_s.unwrap_or("2025-06-01").to_owned();
        let a_end = after_e.unwrap_or("2025-09-01").to_owned();
        (b_start, b_end, a_start, a_end)
    } else {
        let b_start = before_s.unwrap_or("2024-06-01").to_owned();
        let b_end = before_e.unwrap_or("2024-09-01").to_owned();
        let a_start = after_s.or(main_s).unwrap_or("2025-06-01").to_owned();
        let a_end = after_e.or(main_e).unwrap_or("2025-09-01").to_owned();
        (b_start, b_end, a_start, a_end)
    }
}

pub(crate) fn resolve_time_series_steps(
    s_dt: chrono::NaiveDate,
    e_dt: chrono::NaiveDate,
    step_days: Option<u32>,
    step_count: Option<usize>,
) -> usize {
    if let Some(sd) = step_days.filter(|&d| d > 0) {
        let span_days = (e_dt - s_dt).num_days().max(1) as f64;
        ((span_days / (sd as f64)).ceil() as usize).clamp(2, 24)
    } else {
        step_count.unwrap_or(6).clamp(2, 24)
    }
}

pub(crate) fn build_time_series_windows(
    s_dt: chrono::NaiveDate,
    e_dt: chrono::NaiveDate,
    step_days: Option<u32>,
    step_count: Option<usize>,
) -> Vec<(String, String)> {
    let steps = resolve_time_series_steps(s_dt, e_dt, step_days, step_count);
    let raw_span_days = (e_dt - s_dt).num_days();
    let use_exact_step_days = step_days
        .filter(|&d| d > 0)
        .map(|d| (d as i64) * ((steps as i64) - 1) < raw_span_days)
        .unwrap_or(false);
    let total_days = raw_span_days.max(steps as i64);
    let stride_days = if use_exact_step_days {
        step_days.unwrap_or(30) as i64
    } else {
        (total_days / (steps as i64)).max(1)
    };

    let mut windows = Vec::with_capacity(steps);
    for i in 0..steps {
        let ws = s_dt + chrono::Duration::days((i as i64) * stride_days);
        let we = if i + 1 == steps {
            if e_dt > ws {
                e_dt
            } else {
                ws + chrono::Duration::days(1)
            }
        } else {
            s_dt + chrono::Duration::days(((i + 1) as i64) * stride_days)
        };
        windows.push((
            ws.format("%Y-%m-%d").to_string(),
            we.format("%Y-%m-%d").to_string(),
        ));
    }
    windows
}

#[allow(clippy::too_many_arguments)]
fn verify_non_empty_collection_with_healing(
    client: &reqwest::blocking::Client,
    project_id: &str,
    access_token: &str,
    asset_id: &str,
    is_static_asset: bool,
    bbox: [f64; 4],
    start_date: Option<&str>,
    end_date: Option<&str>,
    cloud_prop: Option<&str>,
    max_cloud: Option<f64>,
    tracker: &mut GeeCallTracker,
) -> Result<resilience::EmptyCollectionResolution, String> {
    let resolution = resilience::resolve_empty_collection_with_healing(
        asset_id,
        is_static_asset,
        cloud_prop.is_some(),
        max_cloud,
        start_date,
        end_date,
        |s, e, mc| {
            let mut eb = ExprBuilder::new();
            let geom = eb.rectangle(bbox);
            let col = eb.filtered_collection(asset_id, &geom, s, e, cloud_prop, mc);
            let sz = eb.call("Collection.size", &[("collection", &col)]);
            let val = compute_value(client, project_id, access_token, eb.build(&sz), tracker)?;
            val.as_u64().ok_or_else(|| {
                format!("GEE_INVALID_COLLECTION_SIZE: Earth Engine 未返回有效景数 ({val})")
            })
        },
    )?;
    if !resolution.found {
        let msg = resolution
            .message_zh
            .clone()
            .unwrap_or_else(|| "当前研究区与时间窗内未检索到可用影像（0 景）。".to_owned());
        return Err(format!("GEE_EMPTY_COLLECTION: {msg}"));
    }
    Ok(resolution)
}

#[allow(clippy::too_many_arguments)]
fn compute_single_band_stats_once(
    client: &reqwest::blocking::Client,
    project_id: &str,
    access_token: &str,
    eb_base: &ExprBuilder,
    img_node: &str,
    band_name: &str,
    geom_node: &str,
    scale_m: f64,
    tile_scale: i64,
    tracker: &mut GeeCallTracker,
) -> Result<resilience::QuadrantReduceResult, String> {
    let mut eb = eb_base.clone();
    let r_mean = eb.call("Reducer.mean", &[]);
    let r_mm = eb.call("Reducer.minMax", &[]);
    let r_cnt = eb.call("Reducer.count", &[]);
    let shared_true = eb.constant(json!(true));
    let r_mm_cnt = eb.call(
        "Reducer.combine",
        &[
            ("reducer1", &r_mm),
            ("reducer2", &r_cnt),
            ("sharedInputs", &shared_true),
        ],
    );
    let r_comb = eb.call(
        "Reducer.combine",
        &[
            ("reducer1", &r_mean),
            ("reducer2", &r_mm_cnt),
            ("sharedInputs", &shared_true),
        ],
    );
    let sc_node = eb.constant(json!(scale_m));
    let best_effort = eb.constant(json!(false));
    let max_px = eb.constant(json!(50_000_000_i64));
    let ts_node = eb.constant(json!(tile_scale));
    let stats_node = eb.call(
        "Image.reduceRegion",
        &[
            ("image", img_node),
            ("reducer", &r_comb),
            ("geometry", geom_node),
            ("scale", &sc_node),
            ("bestEffort", &best_effort),
            ("maxPixels", &max_px),
            ("tileScale", &ts_node),
        ],
    );
    let raw_stats = compute_value(
        client,
        project_id,
        access_token,
        eb.build(&stats_node),
        tracker,
    )?;

    let mean_key = format!("{band_name}_mean");
    let min_key = format!("{band_name}_min");
    let max_key = format!("{band_name}_max");
    let count_key = format!("{band_name}_count");
    let mean_v = raw_stats.get(&mean_key).and_then(Value::as_f64);
    let min_v = raw_stats.get(&min_key).and_then(Value::as_f64);
    let max_v = raw_stats.get(&max_key).and_then(Value::as_f64);
    let count_v = raw_stats
        .get(&count_key)
        .and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_f64().map(|f| f.max(0.0).round() as u64))
        })
        .unwrap_or(0);

    Ok(resilience::QuadrantReduceResult {
        mean: mean_v,
        min: min_v,
        max: max_v,
        count: count_v,
    })
}

#[allow(clippy::too_many_arguments)]
fn compute_single_band_stats_and_area(
    client: &reqwest::blocking::Client,
    project_id: &str,
    access_token: &str,
    eb_base: &ExprBuilder,
    img_node: &str,
    band_name: &str,
    geom_node: &str,
    bbox: [f64; 4],
    scale_m: f64,
    threshold: Option<(f64, &str)>,
    tracker: &mut GeeCallTracker,
) -> Result<(Value, Vec<resilience::HealingEvent>), String> {
    let (merged, mut healing_log) =
        resilience::run_reduce_with_tile_scale_and_quadtree(bbox, |sub_bbox, ts| {
            if let Some(q_bbox) = sub_bbox {
                let mut eb_q = eb_base.clone();
                let sub_geom = eb_q.rectangle(q_bbox);
                compute_single_band_stats_once(
                    client,
                    project_id,
                    access_token,
                    &eb_q,
                    img_node,
                    band_name,
                    &sub_geom,
                    scale_m,
                    ts,
                    tracker,
                )
            } else {
                compute_single_band_stats_once(
                    client,
                    project_id,
                    access_token,
                    eb_base,
                    img_node,
                    band_name,
                    geom_node,
                    scale_m,
                    ts,
                    tracker,
                )
            }
        })?;

    let mut area_km2_val: Option<f64> = None;
    if let Some((thresh, op)) = threshold {
        let (area_res, area_log) =
            resilience::run_reduce_with_tile_scale_and_quadtree(bbox, |sub_bbox, ts| {
                let mut eb_a = eb_base.clone();
                let target_geom = if let Some(q_bbox) = sub_bbox {
                    eb_a.rectangle(q_bbox)
                } else {
                    geom_node.to_owned()
                };
                let th_const = eb_a.constant(json!(thresh));
                let th_img = eb_a.call("Image.constant", &[("value", &th_const)]);
                let cmp_fn = if op.eq_ignore_ascii_case("lt") {
                    "Image.lt"
                } else {
                    "Image.gt"
                };
                let mask = eb_a.call(cmp_fn, &[("image1", img_node), ("image2", &th_img)]);
                let px_area = eb_a.call("Image.pixelArea", &[]);
                let masked_area =
                    eb_a.call("Image.updateMask", &[("image", &px_area), ("mask", &mask)]);
                let r_sum = eb_a.call("Reducer.sum", &[]);
                let sc_a = eb_a.constant(json!(scale_m));
                let be_a = eb_a.constant(json!(false));
                let mp_a = eb_a.constant(json!(50_000_000_i64));
                let ts_a = eb_a.constant(json!(ts));
                let sum_node = eb_a.call(
                    "Image.reduceRegion",
                    &[
                        ("image", &masked_area),
                        ("reducer", &r_sum),
                        ("geometry", &target_geom),
                        ("scale", &sc_a),
                        ("bestEffort", &be_a),
                        ("maxPixels", &mp_a),
                        ("tileScale", &ts_a),
                    ],
                );
                let out = compute_value(
                    client,
                    project_id,
                    access_token,
                    eb_a.build(&sum_node),
                    tracker,
                )?;
                let area_m2 = out.get("area").and_then(Value::as_f64).unwrap_or(0.0);
                Ok(resilience::QuadrantReduceResult {
                    mean: Some(area_m2),
                    min: None,
                    max: None,
                    count: 1,
                })
            })?;
        healing_log.extend(area_log);
        // For quadtree area sum: `mean` * `count` reconstructs exact total sum across the 4 quadrants!
        if let Some(avg_q_area) = area_res.mean {
            let total_area_m2 = avg_q_area * (area_res.count.max(1) as f64);
            area_km2_val = Some((total_area_m2 / 1_000_000.0 * 1000.0).round() / 1000.0);
        }
    }

    Ok((
        json!({
            "band": band_name,
            "mean": merged.mean.map(|v| (v * 10000.0).round() / 10000.0),
            "min": merged.min.map(|v| (v * 10000.0).round() / 10000.0),
            "max": merged.max.map(|v| (v * 10000.0).round() / 10000.0),
            "valid_pixel_count": merged.count,
            "threshold_area_km2": area_km2_val,
        }),
        healing_log,
    ))
}

fn default_single_band_palette() -> Vec<String> {
    vec![
        "#0c2c84".into(),
        "#41b6c4".into(),
        "#ffffcc".into(),
        "#fd8d3c".into(),
        "#800026".into(),
    ]
}

/// Ensure composite outputs always yield either 1 band (with palette) or 3 bands (RGB)
/// so EE `/maps` and `image:computePixels` PNG never reject 2-band (e.g. S1 VV/VH) or >3-band assets.
fn prepare_composite_vis_node(
    eb: &mut ExprBuilder,
    comp_node: &str,
    selected_bands: &[String],
) -> (String, Option<String>, Vec<String>) {
    match selected_bands.len() {
        0 => {
            let zero = eb.constant(json!([0]));
            let renamed = eb.constant(json!(["BAND0"]));
            let single = eb.call(
                "Image.select",
                &[
                    ("input", comp_node),
                    ("bandSelectors", &zero),
                    ("newNames", &renamed),
                ],
            );
            (
                single,
                Some("BAND0".to_owned()),
                default_single_band_palette(),
            )
        }
        1 => (
            comp_node.to_owned(),
            Some(selected_bands[0].clone()),
            default_single_band_palette(),
        ),
        2 => {
            let sel = eb.constant(json!([
                selected_bands[0],
                selected_bands[1],
                selected_bands[0]
            ]));
            let rgb_names = eb.constant(json!(["vis_r", "vis_g", "vis_b"]));
            let rgb_node = eb.call(
                "Image.select",
                &[
                    ("input", comp_node),
                    ("bandSelectors", &sel),
                    ("newNames", &rgb_names),
                ],
            );
            (rgb_node, Some("vis_r".to_owned()), Vec::new())
        }
        3 => (
            comp_node.to_owned(),
            Some(selected_bands[0].clone()),
            Vec::new(),
        ),
        _ => {
            let top3 = eb.constant(json!(&selected_bands[..3]));
            let rgb_node = eb.call(
                "Image.select",
                &[("input", comp_node), ("bandSelectors", &top3)],
            );
            (rgb_node, Some(selected_bands[0].clone()), Vec::new())
        }
    }
}

#[derive(Clone, Debug, Deserialize, Default)]
pub struct GeeExportPreflightParams {
    pub asset_id: Option<String>,
    pub bbox: Option<[f64; 4]>,
    pub scale_m: Option<f64>,
    pub bands: Option<Vec<String>>,
    pub index_name: Option<String>,
    pub algorithm_kind: Option<String>,
    pub destination: Option<String>,
    pub start_date: Option<String>,
    pub end_date: Option<String>,
    pub max_cloud: Option<f64>,
    pub reducer: Option<String>,
    pub qa_mask: Option<String>,
    pub target_variable: Option<String>,
    pub crs: Option<String>,
}

#[allow(clippy::too_many_arguments)]
pub fn build_data_layer_record(
    asset_id: &str,
    profile: Option<&GeeDatasetProfile>,
    target_variable: Option<&str>,
    start_date: Option<&str>,
    end_date: Option<&str>,
    temporal_reducer: Option<&str>,
    bbox: Option<[f64; 4]>,
    spatial_extent_source: &str,
    analysis_scale_m: Option<f64>,
    crs: Option<&str>,
    bands: &[String],
    qa_mask_override: Option<&str>,
    output_target: &str,
    unit_override: Option<&str>,
) -> Value {
    let clean_id = asset_id.trim();
    let dataset_source = profile.map(|p| p.source.as_str()).unwrap_or_else(|| {
        if clean_id.is_empty() {
            "unknown"
        } else if clean_id.starts_with("projects/") {
            "community"
        } else {
            "official"
        }
    });
    let asset_type = profile
        .map(|p| p.asset_type.as_str())
        .unwrap_or("image_collection");
    let is_timeless = is_static_dem_or_timeless_asset(clean_id, profile);
    let (deprecated, replacement_id) = dataset_deprecation_info(clean_id);
    let (scale_note, qa_default_note) = curated_science_guidance(clean_id);
    let qa_note = qa_mask_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(qa_default_note);
    let native_scale_m = profile.map(|p| p.native_scale_m);
    let eff_bands: Vec<String> = if !bands.is_empty() {
        bands.to_vec()
    } else {
        profile.map(|p| p.default_bands.clone()).unwrap_or_default()
    };
    let verification_status = if deprecated {
        "deprecated"
    } else if profile.is_some() {
        if dataset_source == "community" {
            "community_unverified"
        } else {
            "catalog_curated"
        }
    } else if clean_id.is_empty() {
        "unknown"
    } else {
        "catalog_unverified"
    };
    let target_var = target_variable
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(if clean_id.is_empty() {
            "未指定"
        } else {
            clean_id
        });
    let unit_val = unit_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("参见物理定标说明");

    json!({
        "target_variable": target_var,
        "dataset_source": dataset_source,
        "dataset_id": clean_id,
        "asset_type": asset_type,
        "deprecated": deprecated,
        "replacement_id": replacement_id,
        "time_range": {
            "start_date": start_date.map(str::trim).filter(|s| !s.is_empty()),
            "end_date": end_date.map(str::trim).filter(|s| !s.is_empty()),
            "is_timeless": is_timeless,
        },
        "temporal_reducer": temporal_reducer.map(str::trim).filter(|s| !s.is_empty()),
        "spatial_extent_source": spatial_extent_source,
        "bbox": bbox,
        "native_scale_m": native_scale_m,
        "analysis_scale_m": analysis_scale_m,
        "crs": crs.map(str::trim).filter(|s| !s.is_empty()).unwrap_or("EPSG:4326"),
        "bands": eff_bands,
        "scale_offset_note": scale_note,
        "unit": unit_val,
        "qa_mask_method": qa_note,
        "output_target": output_target,
        "verification_status": verification_status,
    })
}

fn classify_algorithm_tile_safety(algorithm_kind: &str) -> (&'static str, &'static str) {
    let norm = algorithm_kind.trim().to_ascii_lowercase();
    match norm.as_str() {
        "pca_rsei" | "pca" | "rsei" => (
            "tile_unsafe",
            "PCA 或 RSEI 等需全局主成分归一化与方差统计的算法不可独立分块拼接，否则瓦片边界会产生数值跳变。",
        ),
        "global_zonal_stats" | "whole_aoi_stats" => (
            "tile_unsafe",
            "需整区全局统计量的指标不可拆分独立分块导出后直接拼接，应改用服务端全区归约或批量任务导出。",
        ),
        "segmentation" | "connected_components" | "watershed" | "region_growing" => (
            "tile_unsafe",
            "连通域标记、图像分割或分水岭类算法跨块边界易被截断，不适合无重叠独立分块。",
        ),
        "ml_training" | "classification_training" => (
            "tile_unsafe",
            "分类样本采样与训练过程依赖全区样本分布一致性，不宜按网格拆块分别训练。",
        ),
        _ => (
            "tile_safe",
            "逐像元光谱指数、时间合成或固定模型推理支持独立网格分块。",
        ),
    }
}

pub fn plan_gee_export_preflight(_app_data_dir: &Path, params: &GeeExportPreflightParams) -> Value {
    let clean_asset_id = params
        .asset_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("");
    let profile = if clean_asset_id.is_empty() {
        None
    } else {
        lookup_dataset_profile(clean_asset_id)
    };
    let is_timeless = !clean_asset_id.is_empty()
        && is_static_dem_or_timeless_asset(clean_asset_id, profile.as_ref());

    let mut missing_parameters: Vec<String> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();

    if clean_asset_id.is_empty() {
        missing_parameters.push("asset_id".to_owned());
        warnings.push("缺少 GEE 数据集资产 ID（asset_id）。".to_owned());
    } else {
        let (dep, repl) = dataset_deprecation_info(clean_asset_id);
        if dep {
            let suffix = repl.map(|r| format!("，建议改用 {r}")).unwrap_or_default();
            warnings.push(format!("所选数据集 {clean_asset_id} 已标记退役{suffix}。"));
        }
    }

    let valid_bbox = params.bbox.and_then(|b| {
        let min_lon = b[0].min(b[2]);
        let max_lon = b[0].max(b[2]);
        let min_lat = b[1].min(b[3]);
        let max_lat = b[1].max(b[3]);
        if min_lon.is_finite()
            && max_lon.is_finite()
            && min_lat.is_finite()
            && max_lat.is_finite()
            && min_lon >= -180.0
            && max_lon <= 180.0
            && min_lat >= -90.0
            && max_lat <= 90.0
            && (max_lon - min_lon) >= 1e-6
            && (max_lat - min_lat) >= 1e-6
        {
            Some([min_lon, min_lat, max_lon, max_lat])
        } else {
            None
        }
    });
    if valid_bbox.is_none() {
        missing_parameters.push("bbox".to_owned());
        if params.bbox.is_some() {
            warnings.push("传入的研究区 bbox 经纬度范围无效，无法估算像元与分块规模。".to_owned());
        } else {
            warnings.push("未提供研究区范围（bbox）且当前工作区未绑定 AOI。".to_owned());
        }
    }

    let start_clean = params
        .start_date
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let end_clean = params
        .end_date
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if !clean_asset_id.is_empty() && !is_timeless {
        if start_clean.is_none() {
            missing_parameters.push("start_date".to_owned());
        }
        if end_clean.is_none() {
            missing_parameters.push("end_date".to_owned());
        }
        if start_clean.is_none() || end_clean.is_none() {
            warnings.push("时序影像集合建议明确 start_date 与 end_date 时间窗口。".to_owned());
        }
    }

    let invalid_scale = params.scale_m.is_some_and(|s| !s.is_finite() || s <= 0.0);
    if invalid_scale {
        missing_parameters.push("scale_m".to_owned());
        warnings.push("请求分辨率 scale_m 必须为大于 0 的有限数值（单位：米）。".to_owned());
    }
    let eff_scale = params
        .scale_m
        .filter(|s| s.is_finite() && *s > 0.0)
        .or_else(|| profile.as_ref().map(|p| p.native_scale_m))
        .unwrap_or(30.0)
        .clamp(1.0, 50_000.0);

    let band_list: Vec<String> = if let Some(idx) = params
        .index_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        vec![idx.to_owned()]
    } else if let Some(b) = params.bands.as_ref().filter(|v| !v.is_empty()) {
        b.clone()
    } else {
        profile
            .as_ref()
            .map(|p| p.default_bands.clone())
            .unwrap_or_default()
    };
    let bands_est = band_list.len().clamp(1, 16);

    let alg_kind = params
        .algorithm_kind
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if params
                .index_name
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
            {
                "per_pixel_index"
            } else {
                "composite"
            }
        });
    let (tile_safety, tile_safety_reason) = classify_algorithm_tile_safety(alg_kind);
    if tile_safety == "tile_unsafe" {
        warnings.push(tile_safety_reason.to_owned());
    }

    let dest_norm = params
        .destination
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("local")
        .to_ascii_lowercase();

    let (
        raw_width_px,
        raw_height_px,
        raw_total_pixels,
        chunks_x,
        chunks_y,
        raw_total_chunks,
        estimated_mb,
        grid_plan_val,
    ) = if let Some(b) = valid_bbox {
        let mid_lat_rad = ((b[1] + b[3]) * 0.5).to_radians();
        let meters_per_deg_lat = 111_320.0_f64;
        let meters_per_deg_lon = (111_320.0_f64 * mid_lat_rad.cos().abs().max(0.08)).max(1000.0);
        let ground_width_m = (b[2] - b[0]) * meters_per_deg_lon;
        let ground_height_m = (b[3] - b[1]) * meters_per_deg_lat;
        let rw = ((ground_width_m / eff_scale).ceil() as u64).max(4);
        let rh = ((ground_height_m / eff_scale).ceil() as u64).max(4);
        let cx = rw.div_ceil(CHUNK_TILE_MAX_PX as u64).max(1);
        let cy = rh.div_ceil(CHUNK_TILE_MAX_PX as u64).max(1);
        let rt = cx.saturating_mul(cy);
        let rpix = rw.saturating_mul(rh);
        let est_mb = ((rpix as f64) * (bands_est as f64) * 4.0) / (1024.0 * 1024.0);
        let gp = plan_chunk_grid(b, eff_scale, bands_est, false, false).ok();
        (
            rw,
            rh,
            rpix,
            cx,
            cy,
            rt,
            (est_mb * 100.0).round() / 100.0,
            gp.and_then(|g| serde_json::to_value(g).ok()),
        )
    } else {
        (0, 0, 0, 0, 0, 0, 0.0, None)
    };

    let explicit_external_dest = matches!(
        dest_norm.as_str(),
        "drive" | "google_drive" | "cloud_storage" | "gcs" | "ee_asset" | "asset"
    );

    let ready = missing_parameters.is_empty();
    let recommended_route = if !ready {
        "needs_parameters"
    } else if explicit_external_dest
        || raw_total_chunks > HARD_MAX_CHUNKS as u64
        || (tile_safety == "tile_unsafe" && raw_total_chunks > 1)
    {
        "external_batch_export"
    } else if raw_total_chunks > AUTO_CHUNK_CONFIRM_THRESHOLD as u64 {
        "local_chunked_geotiff_confirm"
    } else {
        "local_chunked_geotiff_auto"
    };

    let quota_confirm_required = recommended_route == "local_chunked_geotiff_confirm";
    if recommended_route == "external_batch_export" && raw_total_chunks > HARD_MAX_CHUNKS as u64 {
        warnings.push(format!(
            "当前研究区按 {eff_scale} 米分辨率共需 {raw_total_chunks} 个分块（超过本机单次直拉拼接上限 {HARD_MAX_CHUNKS} 块），系统不会静默降采样；建议改用外部批量导出（Drive 或云存储）或缩小研究区。"
        ));
    }

    let message_zh = match recommended_route {
        "needs_parameters" => format!(
            "导出预演尚未就绪，缺少参数：{}。",
            missing_parameters.join("、")
        ),
        "external_batch_export" => format!(
            "预演完成（{}×{} 像元，{} 分块，约 {:.1} MB）：建议走外部批量导出通道（{}）。",
            raw_width_px, raw_height_px, raw_total_chunks, estimated_mb, tile_safety
        ),
        "local_chunked_geotiff_confirm" => format!(
            "预演完成（{}×{} 像元，{} 分块，约 {:.1} MB）：可走本机分块拼接下载（需确认原生全分辨率或预览分辨率）。",
            raw_width_px, raw_height_px, raw_total_chunks, estimated_mb
        ),
        _ => format!(
            "预演完成（{}×{} 像元，{} 分块，约 {:.1} MB）：满足自动本机全分辨率分块下载条件。",
            raw_width_px, raw_height_px, raw_total_chunks, estimated_mb
        ),
    };

    let data_layer_record = build_data_layer_record(
        clean_asset_id,
        profile.as_ref(),
        params
            .target_variable
            .as_deref()
            .or(params.index_name.as_deref()),
        start_clean,
        end_clean,
        params.reducer.as_deref(),
        valid_bbox,
        if valid_bbox.is_some() {
            "aoi_bbox"
        } else {
            "missing"
        },
        Some(eff_scale),
        params.crs.as_deref(),
        &band_list,
        params.qa_mask.as_deref(),
        recommended_route,
        params.index_name.as_deref(),
    );

    let eecu_estimate = valid_bbox.map(|b| {
        estimate_job_eecu_seconds(
            _app_data_dir,
            b,
            eff_scale,
            bands_est,
            10,
            alg_kind,
            Some(540_000.0),
        )
    });
    if let Some(ref est) = eecu_estimate {
        if let Some(ref w) = est.warning_zh {
            warnings.push(w.clone());
        }
    }

    json!({
        "ok": true,
        "dataset": "gee_export_preflight",
        "ready": ready,
        "asset_id": clean_asset_id,
        "scale_m": eff_scale,
        "algorithm_kind": alg_kind,
        "tile_safety": tile_safety,
        "tile_safety_reason": tile_safety_reason,
        "destination": dest_norm,
        "recommended_route": recommended_route,
        "quota_confirm_required": quota_confirm_required,
        "raw_width_px": raw_width_px,
        "raw_height_px": raw_height_px,
        "raw_total_pixels": raw_total_pixels,
        "chunks_x": chunks_x,
        "chunks_y": chunks_y,
        "raw_total_chunks": raw_total_chunks,
        "estimated_mb": estimated_mb,
        "estimated_eecu_seconds": eecu_estimate.as_ref().map(|e| e.estimated_eecu_seconds),
        "eecu_estimate": eecu_estimate,
        "grid_plan": grid_plan_val,
        "missing_parameters": missing_parameters,
        "warnings": warnings,
        "message_zh": message_zh,
        "data_layer_record": data_layer_record,
    })
}

pub fn execute_gee_cloud_analyze(
    app_data_dir: &Path,
    params: &GeeCloudAnalyzeParams,
) -> Result<Value, String> {
    #[cfg(test)]
    let _api_base_guard = enter_test_gee_api_base(app_data_dir);
    let asset_id = params
        .asset_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("COPERNICUS/S2_SR_HARMONIZED");
    let profile = lookup_dataset_profile(asset_id);
    let bbox = params.bbox.unwrap_or([117.20, 31.78, 117.34, 31.89]);
    let op = params
        .operation
        .as_deref()
        .unwrap_or("index")
        .trim()
        .to_ascii_lowercase();
    let reducer_mode = params.reducer.as_deref().unwrap_or("median");
    let max_cloud = Some(params.max_cloud.unwrap_or(30.0));
    let scale_m = params
        .scale_m
        .or_else(|| profile.as_ref().map(|p| p.native_scale_m))
        .unwrap_or(30.0)
        .clamp(10.0, 10_000.0);
    let sar_linear_power = resolve_sar_linear_power(asset_id, params.sar_linear_power);
    let is_timeless = is_static_dem_or_timeless_asset(asset_id, profile.as_ref());

    // Fail-closed validation of cloud_mask_mode and index compatibility BEFORE any network/token call.
    if op == "change_detect" || op == "change" {
        let idx_name = params.index_name.as_deref().unwrap_or("NDVI");
        let _ = resolve_index_spec(asset_id, idx_name)?;
        let (b_start_check, _, a_start_check, _) = resolve_change_detect_dates(params);
        let _ = resolve_cloud_mask_strategy(
            asset_id,
            params.cloud_mask_mode.as_deref(),
            Some(b_start_check.as_str()),
        )?;
        let _ = resolve_cloud_mask_strategy(
            asset_id,
            params.cloud_mask_mode.as_deref(),
            Some(a_start_check.as_str()),
        )?;
    } else if op == "time_series" {
        let idx_name = params.index_name.as_deref().unwrap_or("NDVI");
        let spec = resolve_index_spec(asset_id, idx_name)?;
        if is_two_period_only_index(&spec.index_name) {
            return Err(format!(
                "INVALID_INDEX_OPERATION: {} 为双期差分指数，请使用 operation=\"change_detect\" 并提供前后两期日期",
                spec.index_name
            ));
        }
        let s_raw = params.start_date.as_deref().unwrap_or("2025-01-01");
        let _ =
            resolve_cloud_mask_strategy(asset_id, params.cloud_mask_mode.as_deref(), Some(s_raw))?;
    } else {
        let start_d = params.start_date.as_deref().unwrap_or("2025-05-01");
        let eff_start = if is_timeless { None } else { Some(start_d) };
        let _ =
            resolve_cloud_mask_strategy(asset_id, params.cloud_mask_mode.as_deref(), eff_start)?;
        if op == "index"
            || params
                .index_name
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
        {
            let idx_name = params.index_name.as_deref().unwrap_or("NDVI");
            let spec = resolve_index_spec(asset_id, idx_name)?;
            if is_two_period_only_index(&spec.index_name) {
                return Err(format!(
                    "INVALID_INDEX_OPERATION: {} 为双期差分指数，请使用 operation=\"change_detect\" 并提供前后两期日期",
                    spec.index_name
                ));
            }
        }
    }

    let client = build_gee_http_client(app_data_dir, 60)?;
    let (project_id, access_token) = resolve_gee_access_token(app_data_dir, &client, None)?;
    let is_collection = profile
        .as_ref()
        .map(|p| p.asset_type.as_str())
        .unwrap_or("image_collection")
        != "image";
    let cloud_prop = profile.as_ref().and_then(|p| p.cloud_property.as_deref());

    let mut tracker = GeeCallTracker::new();
    let analyze_repro = reproduce_script::render_reproducible_script_for_analyze(params).ok();
    let repro_script_opt = analyze_repro.as_ref().map(|r| r.script.clone());
    let repro_sha_opt = analyze_repro.as_ref().map(|r| r.script_sha256.clone());
    let repro_filename_opt = analyze_repro.as_ref().map(|r| r.suggested_filename.clone());
    let outcome: Result<Value, String> = (|| {
        // 1. Two-Period Change Detection (with Before + After + Diff Swipe Layers!)
        if op == "change_detect" || op == "change" {
            let idx_name = params.index_name.as_deref().unwrap_or("NDVI");
            let spec = resolve_index_spec(asset_id, idx_name)?;
            let (b_start_owned, b_end_owned, a_start_owned, a_end_owned) =
                resolve_change_detect_dates(params);
            let b_start = b_start_owned.as_str();
            let b_end = b_end_owned.as_str();
            let a_start = a_start_owned.as_str();
            let a_end = a_end_owned.as_str();
            let (mut b_mask_strategy, mut b_qa_method) = resolve_cloud_mask_strategy(
                asset_id,
                params.cloud_mask_mode.as_deref(),
                Some(b_start),
            )?;
            let (mut a_mask_strategy, mut a_qa_method) = resolve_cloud_mask_strategy(
                asset_id,
                params.cloud_mask_mode.as_deref(),
                Some(a_start),
            )?;

            let mut healing_log: Vec<resilience::HealingEvent> = Vec::new();
            let mut eff_b_start = b_start.to_owned();
            let mut eff_b_end = b_end.to_owned();
            let mut eff_b_cloud = max_cloud;
            let mut eff_a_start = a_start.to_owned();
            let mut eff_a_end = a_end.to_owned();
            let mut eff_a_cloud = max_cloud;
            let mut scene_est = 6usize;

            if is_collection {
                let b_res = verify_non_empty_collection_with_healing(
                    &client,
                    &project_id,
                    &access_token,
                    asset_id,
                    is_timeless,
                    bbox,
                    Some(b_start),
                    Some(b_end),
                    cloud_prop,
                    max_cloud,
                    &mut tracker,
                )?;
                healing_log.extend(b_res.healing_log);
                if let Some(s) = b_res.effective_start_date {
                    eff_b_start = s;
                }
                if let Some(e) = b_res.effective_end_date {
                    eff_b_end = e;
                }
                eff_b_cloud = b_res.effective_max_cloud;

                let a_res = verify_non_empty_collection_with_healing(
                    &client,
                    &project_id,
                    &access_token,
                    asset_id,
                    is_timeless,
                    bbox,
                    Some(a_start),
                    Some(a_end),
                    cloud_prop,
                    max_cloud,
                    &mut tracker,
                )?;
                healing_log.extend(a_res.healing_log);
                if let Some(s) = a_res.effective_start_date {
                    eff_a_start = s;
                }
                if let Some(e) = a_res.effective_end_date {
                    eff_a_end = e;
                }
                eff_a_cloud = a_res.effective_max_cloud;
                scene_est = (b_res.scene_count.saturating_add(a_res.scene_count) as usize).max(2);
            }
            // Re-evaluate auto cloud masking against post-healing dates (e.g. expanded into 2017).
            if eff_b_start != b_start {
                let (s, m) = resolve_cloud_mask_strategy(
                    asset_id,
                    params.cloud_mask_mode.as_deref(),
                    Some(eff_b_start.as_str()),
                )?;
                b_mask_strategy = s;
                b_qa_method = m;
            }
            if eff_a_start != a_start {
                let (s, m) = resolve_cloud_mask_strategy(
                    asset_id,
                    params.cloud_mask_mode.as_deref(),
                    Some(eff_a_start.as_str()),
                )?;
                a_mask_strategy = s;
                a_qa_method = m;
            }
            let qa_mask_method = if b_qa_method == a_qa_method {
                b_qa_method.to_owned()
            } else {
                format!("{b_qa_method}+{a_qa_method}")
            };
            let eecu_estimate = estimate_job_eecu_seconds(
                app_data_dir,
                bbox,
                scale_m,
                spec.required_bands.len(),
                scene_est,
                "change_detect",
                Some(540_000.0),
            );

            let mut eb = ExprBuilder::new();
            let geom = eb.rectangle(bbox);
            let comp_before = build_source_image_node(
                &mut eb,
                profile.as_ref(),
                asset_id,
                &geom,
                Some(eff_b_start.as_str()),
                Some(eff_b_end.as_str()),
                eff_b_cloud,
                reducer_mode,
                &spec.required_bands,
                b_mask_strategy,
                sar_linear_power,
            );
            let comp_after = build_source_image_node(
                &mut eb,
                profile.as_ref(),
                asset_id,
                &geom,
                Some(eff_a_start.as_str()),
                Some(eff_a_end.as_str()),
                eff_a_cloud,
                reducer_mode,
                &spec.required_bands,
                a_mask_strategy,
                sar_linear_power,
            );
            let chg = build_change_detect_image_nodes(
                &mut eb,
                asset_id,
                &comp_before,
                &comp_after,
                &spec,
            );

            let clipped_before = eb.call(
                "Image.clip",
                &[("input", &chg.before_node), ("geometry", &geom)],
            );
            let clipped_after = eb.call(
                "Image.clip",
                &[("input", &chg.after_node), ("geometry", &geom)],
            );
            let clipped_diff = eb.call(
                "Image.clip",
                &[("input", &chg.diff_node), ("geometry", &geom)],
            );

            let thresh = params
                .threshold
                .map(|t| (t, params.threshold_op.as_deref().unwrap_or("gt")));
            let (stats_before, b_heal) = compute_single_band_stats_and_area(
                &client,
                &project_id,
                &access_token,
                &eb,
                &chg.before_node,
                &chg.period_band_name,
                &geom,
                bbox,
                scale_m,
                None,
                &mut tracker,
            )?;
            healing_log.extend(b_heal);
            let (stats_after, a_heal) = compute_single_band_stats_and_area(
                &client,
                &project_id,
                &access_token,
                &eb,
                &chg.after_node,
                &chg.period_band_name,
                &geom,
                bbox,
                scale_m,
                None,
                &mut tracker,
            )?;
            healing_log.extend(a_heal);
            let (stats_diff, d_heal) = compute_single_band_stats_and_area(
                &client,
                &project_id,
                &access_token,
                &eb,
                &chg.diff_node,
                &chg.diff_band_name,
                &geom,
                bbox,
                scale_m,
                thresh.or(Some(chg.default_threshold)),
                &mut tracker,
            )?;
            healing_log.extend(d_heal);

            let expr_before = eb.clone().build(&clipped_before);
            let expr_after = eb.clone().build(&clipped_after);
            let expr_diff = eb.build(&clipped_diff);

            let before_png = try_render_png_preview_data_url(
                &client,
                &project_id,
                &access_token,
                &expr_before,
                bbox,
                chg.period_vis_min,
                chg.period_vis_max,
                &chg.period_palette,
                &mut tracker,
            )
            .ok();
            let after_png = try_render_png_preview_data_url(
                &client,
                &project_id,
                &access_token,
                &expr_after,
                bbox,
                chg.period_vis_min,
                chg.period_vis_max,
                &chg.period_palette,
                &mut tracker,
            )
            .ok();
            let diff_png_res = try_render_png_preview_data_url(
                &client,
                &project_id,
                &access_token,
                &expr_diff,
                bbox,
                chg.diff_vis_min,
                chg.diff_vis_max,
                &chg.diff_palette,
                &mut tracker,
            );
            let before_tiles = try_create_map_tile_url(
                &client,
                &project_id,
                &access_token,
                &expr_before,
                chg.period_vis_min,
                chg.period_vis_max,
                &chg.period_palette,
                &mut tracker,
            )
            .ok();
            let after_tiles = try_create_map_tile_url(
                &client,
                &project_id,
                &access_token,
                &expr_after,
                chg.period_vis_min,
                chg.period_vis_max,
                &chg.period_palette,
                &mut tracker,
            )
            .ok();
            let diff_tiles_res = try_create_map_tile_url(
                &client,
                &project_id,
                &access_token,
                &expr_diff,
                chg.diff_vis_min,
                chg.diff_vis_max,
                &chg.diff_palette,
                &mut tracker,
            );
            if let (Err(preview_err), Err(tile_err)) = (&diff_png_res, &diff_tiles_res) {
                return Err(format!("{preview_err}; {tile_err}"));
            }
            let diff_png = diff_png_res.ok();
            let diff_tiles = diff_tiles_res.ok();

            let combined_stats = json!({
                "before_period": [b_start, b_end],
                "after_period": [a_start, a_end],
                "before": stats_before,
                "after": stats_after,
                "diff": stats_diff,
            });
            let unit_str = if is_two_period_only_index(&spec.index_name) {
                spec.unit.clone()
            } else {
                format!("Δ{}", spec.unit)
            };

            let art_id = new_artifact_id(&format!("chg-{asset_id}-{}", spec.index_name));
            let title = format!(
                "{} 前后两期变化 ({} -> {})",
                spec.index_name, eff_b_start, eff_a_end
            );
            let data_layer_record = build_data_layer_record(
                asset_id,
                profile.as_ref(),
                Some(&spec.index_name),
                Some(eff_b_start.as_str()),
                Some(eff_a_end.as_str()),
                Some(reducer_mode),
                Some(bbox),
                "working_or_request_bbox",
                Some(scale_m),
                Some("EPSG:4326"),
                &spec.required_bands,
                Some(&qa_mask_method),
                "cloud_map_layer",
                Some(&unit_str),
            );
            store_artifact_for_scope(
                app_data_dir,
                params.session_scope.as_deref(),
                GeeArtifactRecord {
                    artifact_id: art_id.clone(),
                    title: title.clone(),
                    dataset_id: asset_id.to_owned(),
                    operation: "change_detect".to_owned(),
                    bbox,
                    start_date: Some(eff_b_start.clone()),
                    end_date: Some(eff_a_end.clone()),
                    preview_data_url: diff_png.clone(),
                    before_preview_data_url: before_png.clone(),
                    after_preview_data_url: after_png.clone(),
                    tile_url_template: diff_tiles.clone(),
                    before_tile_url_template: before_tiles.clone(),
                    after_tile_url_template: after_tiles.clone(),
                    output_path: None,
                    size_bytes: None,
                    vis_min: chg.diff_vis_min,
                    vis_max: chg.diff_vis_max,
                    palette: chg.diff_palette.clone(),
                    unit: unit_str.clone(),
                    stats: combined_stats.clone(),
                    data_layer_record: Some(data_layer_record.clone()),
                    reproducible_script: repro_script_opt.clone(),
                    reproducible_script_sha256: repro_sha_opt.clone(),
                    healing_log: healing_log.clone(),
                    estimated_eecu_seconds: Some(eecu_estimate.estimated_eecu_seconds),
                    expression_dag: Some(expr_diff.clone()),
                    qa_mask_method: Some(qa_mask_method.clone()),
                    scale_m: Some(scale_m),
                    vector_geojson: None,
                    created_at: now_epoch_secs(),
                },
            );

            let mut resp = json!({
                "ok": true,
                "dataset": "gee_cloud_analyze",
                "operation": "change_detect",
                "artifact_id": art_id,
                "title": title,
                "asset_id": asset_id,
                "index_name": spec.index_name,
                "bbox": bbox,
                "scale_m": scale_m,
                "qa_mask_method": qa_mask_method,
                "healing_log": healing_log,
                "estimated_eecu_seconds": eecu_estimate.estimated_eecu_seconds,
                "eecu_estimate": eecu_estimate,
                "unit": unit_str,
                "stats": combined_stats,
                "reproducible_script": repro_script_opt,
                "reproducible_script_sha256": repro_sha_opt,
                "reproducible_script_filename": repro_filename_opt,
                "preview_data_url": diff_png,
                "before_preview_data_url": before_png,
                "after_preview_data_url": after_png,
                "tile_url_template": diff_tiles,
                "before_tile_url_template": before_tiles,
                "after_tile_url_template": after_tiles,
                "vis_min": chg.diff_vis_min,
                "vis_max": chg.diff_vis_max,
                "palette": chg.diff_palette,
                "data_layer_record": data_layer_record,
            });
            if is_s1_grd_asset(asset_id) {
                resp["sar_linear_power"] = json!(sar_linear_power);
            }
            return Ok(resp);
        }

        // 2. Stepped Time Series Curve Extraction
        if op == "time_series" {
            let s_raw = params.start_date.as_deref().unwrap_or("2025-01-01");
            let e_raw = params.end_date.as_deref().unwrap_or("2025-10-01");
            let idx_name = params.index_name.as_deref().unwrap_or("NDVI");
            let spec = resolve_index_spec(asset_id, idx_name)?;

            let parse_ts_date = |raw: &str, code: &str| -> Result<chrono::NaiveDate, String> {
                let t = raw.trim();
                if !t.is_ascii() {
                    return Err(format!("{code}: date must be ASCII YYYY-MM-DD"));
                }
                let slice = if t.len() >= 10 && t.is_char_boundary(10) {
                    &t[..10]
                } else {
                    t
                };
                chrono::NaiveDate::parse_from_str(slice, "%Y-%m-%d")
                    .map_err(|e| format!("{code}: {e}"))
            };
            let s_dt = parse_ts_date(s_raw, "INVALID_START_DATE")?;
            let e_dt = parse_ts_date(e_raw, "INVALID_END_DATE")?;
            let ts_windows =
                build_time_series_windows(s_dt, e_dt, params.step_days, params.step_count);
            let steps = ts_windows.len();

            let mut points = Vec::with_capacity(steps);
            let mut ts_qa_methods: Vec<&'static str> = Vec::new();
            let mut ts_healing_log: Vec<resilience::HealingEvent> = Vec::new();
            let ts_eecu_estimate = estimate_job_eecu_seconds(
                app_data_dir,
                bbox,
                scale_m.max(30.0),
                spec.required_bands.len(),
                steps.saturating_mul(3),
                "time_series",
                Some(540_000.0),
            );
            for (ws_s, we_s) in ts_windows {
                let (step_mask_strategy, step_qa_method) = resolve_cloud_mask_strategy(
                    asset_id,
                    params.cloud_mask_mode.as_deref(),
                    Some(&ws_s),
                )?;
                if !ts_qa_methods.contains(&step_qa_method) {
                    ts_qa_methods.push(step_qa_method);
                }

                let mut eb = ExprBuilder::new();
                let geom = eb.rectangle(bbox);
                let col = eb.filtered_collection(
                    asset_id,
                    &geom,
                    Some(&ws_s),
                    Some(&we_s),
                    cloud_prop,
                    max_cloud,
                );
                let sz_node = eb.call("Collection.size", &[("collection", &col)]);
                let count_val = compute_value(
                    &client,
                    &project_id,
                    &access_token,
                    eb.clone().build(&sz_node),
                    &mut tracker,
                )?;
                let count = count_val.as_u64().ok_or_else(|| {
                    format!(
                        "GEE_INVALID_COLLECTION_SIZE: 时间窗口 {ws_s}..{we_s} 景数返回无效 ({count_val})"
                    )
                })?;
                if count == 0 {
                    points.push(json!({
                        "window_start": ws_s,
                        "window_end": we_s,
                        "scene_count": 0,
                        "mean": null,
                        "min": null,
                        "max": null,
                        "stats": {
                            "mean": null,
                            "min": null,
                            "max": null,
                        },
                    }));
                    continue;
                }
                let masked_col = eb.apply_cloud_mask(&col, step_mask_strategy);
                let comp = if is_s1_grd_asset(asset_id) && sar_linear_power {
                    eb.composite_s1_linear_power(&masked_col, reducer_mode, &spec.required_bands)
                } else {
                    eb.composite_and_select_bands(&masked_col, reducer_mode, &spec.required_bands)
                };
                let idx_node = build_index_node(&mut eb, asset_id, &comp, &spec);
                let (st, step_heal) = compute_single_band_stats_and_area(
                    &client,
                    &project_id,
                    &access_token,
                    &eb,
                    &idx_node,
                    &spec.index_name,
                    &geom,
                    bbox,
                    scale_m.max(30.0),
                    None,
                    &mut tracker,
                )?;
                ts_healing_log.extend(step_heal);
                points.push(json!({
                    "window_start": ws_s,
                    "window_end": we_s,
                    "scene_count": count,
                    "mean": st["mean"],
                    "min": st["min"],
                    "max": st["max"],
                    "stats": {
                        "mean": st["mean"],
                        "min": st["min"],
                        "max": st["max"],
                    },
                }));
            }
            let qa_mask_method = if ts_qa_methods.is_empty() {
                "none".to_owned()
            } else {
                ts_qa_methods.join("+")
            };

            let ts_stats = json!({
                "series": points,
            });
            let art_id = new_artifact_id(&format!("ts-{asset_id}-{}", spec.index_name));
            let title = format!("{} 时间序列 ({} -> {})", spec.index_name, s_raw, e_raw);
            let data_layer_record = build_data_layer_record(
                asset_id,
                profile.as_ref(),
                Some(&spec.index_name),
                Some(s_raw),
                Some(e_raw),
                Some(reducer_mode),
                Some(bbox),
                "working_or_request_bbox",
                Some(scale_m.max(30.0)),
                Some("EPSG:4326"),
                &spec.required_bands,
                Some(&qa_mask_method),
                "time_series_table",
                Some(&spec.unit),
            );
            store_artifact_for_scope(
                app_data_dir,
                params.session_scope.as_deref(),
                GeeArtifactRecord {
                    artifact_id: art_id.clone(),
                    title: title.clone(),
                    dataset_id: asset_id.to_owned(),
                    operation: "time_series".to_owned(),
                    bbox,
                    start_date: Some(s_raw.to_owned()),
                    end_date: Some(e_raw.to_owned()),
                    preview_data_url: None,
                    before_preview_data_url: None,
                    after_preview_data_url: None,
                    tile_url_template: None,
                    before_tile_url_template: None,
                    after_tile_url_template: None,
                    output_path: None,
                    size_bytes: None,
                    vis_min: spec.vis_min,
                    vis_max: spec.vis_max,
                    palette: spec.palette.clone(),
                    unit: spec.unit.clone(),
                    stats: ts_stats.clone(),
                    data_layer_record: Some(data_layer_record.clone()),
                    reproducible_script: repro_script_opt.clone(),
                    reproducible_script_sha256: repro_sha_opt.clone(),
                    healing_log: ts_healing_log.clone(),
                    estimated_eecu_seconds: Some(ts_eecu_estimate.estimated_eecu_seconds),
                    expression_dag: None,
                    qa_mask_method: Some(qa_mask_method.clone()),
                    scale_m: Some(scale_m.max(30.0)),
                    vector_geojson: None,
                    created_at: now_epoch_secs(),
                },
            );

            let mut resp = json!({
                "ok": true,
                "dataset": "gee_cloud_analyze",
                "operation": "time_series",
                "artifact_id": art_id,
                "title": title,
                "asset_id": asset_id,
                "index_name": spec.index_name,
                "bbox": bbox,
                "start_date": s_raw,
                "end_date": e_raw,
                "step_count": steps,
                "qa_mask_method": qa_mask_method,
                "healing_log": ts_healing_log,
                "estimated_eecu_seconds": ts_eecu_estimate.estimated_eecu_seconds,
                "eecu_estimate": ts_eecu_estimate,
                "stats": ts_stats,
                "series": points,
                "reproducible_script": repro_script_opt,
                "reproducible_script_sha256": repro_sha_opt,
                "reproducible_script_filename": repro_filename_opt,
                "data_layer_record": data_layer_record,
            });
            if is_s1_grd_asset(asset_id) {
                resp["sar_linear_power"] = json!(sar_linear_power);
            }
            return Ok(resp);
        }

        // 3. Single-Period Composite / Spectral-or-Radar Index / Zonal Stats + Area
        let start_d = params.start_date.as_deref().unwrap_or("2025-05-01");
        let end_d = params.end_date.as_deref().unwrap_or("2025-09-30");
        let eff_start = if is_timeless { None } else { Some(start_d) };
        let eff_end = if is_timeless { None } else { Some(end_d) };
        let eff_cloud = if is_timeless { None } else { max_cloud };
        let (mut mask_strategy, mut qa_mask_method) =
            resolve_cloud_mask_strategy(asset_id, params.cloud_mask_mode.as_deref(), eff_start)?;
        let mut healing_log: Vec<resilience::HealingEvent> = Vec::new();
        let mut eff_start_owned = eff_start.map(str::to_owned);
        let mut eff_end_owned = eff_end.map(str::to_owned);
        let mut eff_cloud_adj = eff_cloud;
        let mut scene_est = 6usize;
        if is_collection {
            let res = verify_non_empty_collection_with_healing(
                &client,
                &project_id,
                &access_token,
                asset_id,
                is_timeless,
                bbox,
                eff_start,
                eff_end,
                if is_timeless { None } else { cloud_prop },
                eff_cloud,
                &mut tracker,
            )?;
            healing_log.extend(res.healing_log);
            if res.effective_start_date.is_some() {
                eff_start_owned = res.effective_start_date;
            }
            if res.effective_end_date.is_some() {
                eff_end_owned = res.effective_end_date;
            }
            eff_cloud_adj = res.effective_max_cloud;
            scene_est = (res.scene_count as usize).max(1);
        }
        let eff_start = eff_start_owned.as_deref();
        let eff_end = eff_end_owned.as_deref();
        let eff_cloud = eff_cloud_adj;
        if eff_start != if is_timeless { None } else { Some(start_d) } {
            let (s, m) = resolve_cloud_mask_strategy(
                asset_id,
                params.cloud_mask_mode.as_deref(),
                eff_start,
            )?;
            mask_strategy = s;
            qa_mask_method = m;
        }
        let eecu_estimate = estimate_job_eecu_seconds(
            app_data_dir,
            bbox,
            scale_m,
            params.bands.as_ref().map(Vec::len).unwrap_or(2),
            scene_est,
            &op,
            Some(540_000.0),
        );
        let mut eb = ExprBuilder::new();
        let geom = eb.rectangle(bbox);

        let (target_node, raw_vis_min, raw_vis_max, palette, label_title, stat_band, unit) = if op
            == "index"
            || params
                .index_name
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
        {
            let idx_name = params.index_name.as_deref().unwrap_or("NDVI");
            let spec = resolve_index_spec(asset_id, idx_name)?;
            let comp = build_source_image_node(
                &mut eb,
                profile.as_ref(),
                asset_id,
                &geom,
                eff_start,
                eff_end,
                eff_cloud,
                reducer_mode,
                &spec.required_bands,
                mask_strategy,
                sar_linear_power,
            );
            let idx_node = build_index_node(&mut eb, asset_id, &comp, &spec);
            (
                idx_node,
                spec.vis_min,
                spec.vis_max,
                spec.palette,
                format!("{} ({})", spec.index_name, reducer_mode),
                Some(spec.index_name),
                spec.unit,
            )
        } else {
            let mut default_bands = params
                .bands
                .clone()
                .filter(|b| !b.is_empty())
                .or_else(|| profile.as_ref().map(|p| p.default_bands.clone()))
                .unwrap_or_default();
            if default_bands.is_empty()
                && gee_rest_api_base(app_data_dir) == "https://earthengine.googleapis.com"
            {
                if let Ok(stac) = fetch_dataset_stac_bands(&client, asset_id) {
                    if let Some(arr) = stac["bands"].as_array() {
                        let stac_names: Vec<String> = arr
                            .iter()
                            .filter_map(|b| {
                                b["name"]
                                    .as_str()
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                    .map(str::to_owned)
                            })
                            .collect();
                        if stac_names.len() >= 3 {
                            default_bands = stac_names.into_iter().take(3).collect();
                        } else if let Some(first) = stac_names.into_iter().next() {
                            default_bands = vec![first];
                        }
                    }
                }
            }
            let comp = build_source_image_node(
                &mut eb,
                profile.as_ref(),
                asset_id,
                &geom,
                eff_start,
                eff_end,
                eff_cloud,
                reducer_mode,
                &default_bands,
                mask_strategy,
                sar_linear_power,
            );
            let (cal_comp, modis_vis_override) =
                eb.calibrate_modis_composite_node(asset_id, &comp, &default_bands);
            let (vis_node, vis_stat_band, pal) =
                prepare_composite_vis_node(&mut eb, &cal_comp, &default_bands);
            let (vmin, vmax, unit_str) = if let Some((mv_min, mv_max, mv_unit)) = modis_vis_override
            {
                (mv_min, mv_max, mv_unit.to_owned())
            } else {
                (
                    profile.as_ref().map(|p| p.vis_min).unwrap_or(0.0),
                    profile.as_ref().map(|p| p.vis_max).unwrap_or(3000.0),
                    "DN".to_owned(),
                )
            };
            let title_zh = profile
                .as_ref()
                .map(|p| p.title_zh.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(asset_id);
            (
                vis_node,
                vmin,
                vmax,
                pal,
                format!("{title_zh} ({reducer_mode})"),
                vis_stat_band,
                unit_str,
            )
        };

        let stats = if let Some(ref sb) = stat_band {
            let single = eb.select_single_band(&target_node, sb);
            let thresh = params
                .threshold
                .map(|t| (t, params.threshold_op.as_deref().unwrap_or("gt")));
            let (s_val, s_heal) = compute_single_band_stats_and_area(
                &client,
                &project_id,
                &access_token,
                &eb,
                &single,
                sb,
                &geom,
                bbox,
                scale_m,
                thresh,
                &mut tracker,
            )?;
            healing_log.extend(s_heal);
            s_val
        } else {
            json!({})
        };

        // For unknown datasets in composite/layer mode, stretch vis range to observed [min, max]
        let (vis_min, vis_max) = if profile.is_none() && op != "index" {
            match (stats["min"].as_f64(), stats["max"].as_f64()) {
                (Some(mn), Some(mx)) if mn.is_finite() && mx.is_finite() && mx > mn => (mn, mx),
                _ => (raw_vis_min, raw_vis_max),
            }
        } else {
            (raw_vis_min, raw_vis_max)
        };

        let clipped = eb.call(
            "Image.clip",
            &[("input", &target_node), ("geometry", &geom)],
        );
        let expr = eb.build(&clipped);

        let preview_res = try_render_png_preview_data_url(
            &client,
            &project_id,
            &access_token,
            &expr,
            bbox,
            vis_min,
            vis_max,
            &palette,
            &mut tracker,
        );
        let tile_res = try_create_map_tile_url(
            &client,
            &project_id,
            &access_token,
            &expr,
            vis_min,
            vis_max,
            &palette,
            &mut tracker,
        );
        if let (Err(preview_err), Err(tile_err)) = (&preview_res, &tile_res) {
            return Err(format!("{preview_err}; {tile_err}"));
        }
        let preview_png = preview_res.ok();
        let tile_url = tile_res.ok();

        let art_id = new_artifact_id(&format!("ana-{asset_id}-{op}"));
        let data_layer_record = build_data_layer_record(
            asset_id,
            profile.as_ref(),
            params.index_name.as_deref().or(stat_band.as_deref()),
            eff_start,
            eff_end,
            Some(reducer_mode),
            Some(bbox),
            "working_or_request_bbox",
            Some(scale_m),
            Some("EPSG:4326"),
            params.bands.as_deref().unwrap_or(&[]),
            Some(qa_mask_method),
            "cloud_map_layer",
            Some(&unit),
        );
        store_artifact_for_scope(
            app_data_dir,
            params.session_scope.as_deref(),
            GeeArtifactRecord {
                artifact_id: art_id.clone(),
                title: label_title.clone(),
                dataset_id: asset_id.to_owned(),
                operation: op.clone(),
                bbox,
                start_date: eff_start.map(str::to_owned),
                end_date: eff_end.map(str::to_owned),
                preview_data_url: preview_png.clone(),
                before_preview_data_url: None,
                after_preview_data_url: None,
                tile_url_template: tile_url.clone(),
                before_tile_url_template: None,
                after_tile_url_template: None,
                output_path: None,
                size_bytes: None,
                vis_min,
                vis_max,
                palette: palette.clone(),
                unit: unit.clone(),
                stats: stats.clone(),
                data_layer_record: Some(data_layer_record.clone()),
                reproducible_script: repro_script_opt,
                reproducible_script_sha256: repro_sha_opt.clone(),
                healing_log: healing_log.clone(),
                estimated_eecu_seconds: Some(eecu_estimate.estimated_eecu_seconds),
                expression_dag: Some(expr.clone()),
                qa_mask_method: Some(qa_mask_method.to_owned()),
                scale_m: Some(scale_m),
                vector_geojson: None,
                created_at: now_epoch_secs(),
            },
        );

        let mut resp = json!({
            "ok": true,
            "dataset": "gee_cloud_analyze",
            "operation": op,
            "artifact_id": art_id,
            "title": label_title,
            "asset_id": asset_id,
            "bbox": bbox,
            "start_date": eff_start.unwrap_or(start_d),
            "end_date": eff_end.unwrap_or(end_d),
            "scale_m": scale_m,
            "qa_mask_method": qa_mask_method,
            "healing_log": healing_log,
            "estimated_eecu_seconds": eecu_estimate.estimated_eecu_seconds,
            "eecu_estimate": eecu_estimate,
            "stats": stats,
            "reproducible_script": analyze_repro.as_ref().map(|r| r.script.as_str()),
            "reproducible_script_sha256": repro_sha_opt,
            "reproducible_script_filename": repro_filename_opt,
            "preview_data_url": preview_png,
            "tile_url_template": tile_url,
            "vis_min": vis_min,
            "vis_max": vis_max,
            "palette": palette,
            "unit": unit,
            "data_layer_record": data_layer_record,
        });
        if is_s1_grd_asset(asset_id) {
            resp["sar_linear_power"] = json!(sar_linear_power);
        }
        Ok(resp)
    })();

    finalize_gee_tracker(
        app_data_dir,
        Some((&client, &project_id, &access_token)),
        GeeLedgerOpKind::AnalysisRun,
        outcome.is_ok(),
        tracker,
    );
    outcome
}

fn load_artifact_for_scope(
    app_data_dir: &Path,
    session_scope: Option<&str>,
    artifact_id: &str,
) -> Result<GeeArtifactRecord, String> {
    match session_scope {
        Some(sid) => load_session_gee_artifact(app_data_dir, sid, artifact_id),
        None => load_gee_artifact(app_data_dir, artifact_id),
    }
}

pub fn validate_hex_palette(palette: &[String]) -> Result<Vec<String>, String> {
    if palette.len() < 2 {
        return Err("GEE_INVALID_PALETTE: 色带至少需要 2 个有效的十六进制颜色".to_owned());
    }
    if palette.len() > 16 {
        return Err("GEE_INVALID_PALETTE: 色带颜色数量不得超过 16 个".to_owned());
    }
    let mut normalized = Vec::with_capacity(palette.len());
    for raw in palette {
        let trimmed = raw.trim();
        let hex = trimmed
            .strip_prefix('#')
            .ok_or_else(|| format!("GEE_INVALID_PALETTE: 颜色 `{trimmed}` 必须以 # 开头"))?;
        let valid_len = hex.len() == 3 || hex.len() == 6;
        if !valid_len || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!(
                "GEE_INVALID_PALETTE: 非法十六进制颜色 `{trimmed}`（仅支持 #RGB 或 #RRGGBB）"
            ));
        }
        normalized.push(format!("#{}", hex.to_ascii_lowercase()));
    }
    Ok(normalized)
}

pub fn validate_restyle_range(vis_min: f64, vis_max: f64) -> Result<(f64, f64), String> {
    if !vis_min.is_finite() || !vis_max.is_finite() || vis_min >= vis_max {
        return Err(
            "GEE_INVALID_VIS_RANGE: 可视化拉伸范围必须为有限数值且满足 vis_min < vis_max"
                .to_owned(),
        );
    }
    Ok((vis_min, vis_max))
}

pub fn validate_probe_coords(lon: f64, lat: f64) -> Result<(f64, f64), String> {
    if !lon.is_finite()
        || !lat.is_finite()
        || !(-180.0..=180.0).contains(&lon)
        || !(-90.0..=90.0).contains(&lat)
    {
        return Err(
            "GEE_INVALID_COORDS: 坐标必须是有效的 WGS84 经纬度（经度 -180..180，纬度 -90..90）"
                .to_owned(),
        );
    }
    Ok((lon, lat))
}

/// Builds a lightweight 1-pixel `Image.reduceRegion(Reducer.first())` expression DAG
/// around a cached `expression_dag` without mutating or re-computing statistics over the full AOI.
/// Copies `cached_dag["values"]` verbatim and starts new node IDs strictly above the max numeric
/// key so nested `functionDefinitionValue.body` references (e.g. `Collection.map`) stay intact.
pub fn build_point_probe_expression(
    cached_dag: &Value,
    lon: f64,
    lat: f64,
    scale_m: f64,
) -> Result<Value, String> {
    let (lon, lat) = validate_probe_coords(lon, lat)?;
    let root_id = cached_dag
        .get("result")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "GEE_ARTIFACT_INVALID_DAG: 缓存的计算图缺少 result 根节点".to_owned())?;
    let values_obj = cached_dag
        .get("values")
        .and_then(Value::as_object)
        .ok_or_else(|| "GEE_ARTIFACT_INVALID_DAG: 缓存的计算图缺少 values 节点表".to_owned())?;
    if !values_obj.contains_key(root_id) {
        return Err("GEE_ARTIFACT_INVALID_DAG: 缓存的计算图 result 引用不存在".to_owned());
    }

    let mut eb = ExprBuilder::new();
    let mut next_id: usize = 0;
    for (k, v) in values_obj {
        if let Ok(parsed) = k.parse::<usize>() {
            next_id = next_id.max(parsed.saturating_add(1));
        }
        eb.values.insert(k.clone(), v.clone());
    }
    eb.next_id = next_id;

    let coords = eb.constant(json!([lon, lat]));
    let point_geom = eb.call("GeometryConstructors.Point", &[("coordinates", &coords)]);
    let reducer = eb.call("Reducer.first", &[]);
    let scale_node = eb.constant(json!(scale_m.max(10.0)));
    let best_effort = eb.constant(json!(false));
    let max_pixels = eb.constant(json!(1000_i64));
    let reduce_node = eb.call(
        "Image.reduceRegion",
        &[
            ("image", root_id),
            ("reducer", &reducer),
            ("geometry", &point_geom),
            ("scale", &scale_node),
            ("bestEffort", &best_effort),
            ("maxPixels", &max_pixels),
        ],
    );
    Ok(eb.build(&reduce_node))
}

/// Restyles an existing cloud artifact directly via GEE `/maps` reusing its cached `expression_dag`.
/// Does NOT re-run `reduceRegion`. Also supports silent `/maps` token re-signing when optional
/// parameters are omitted.
pub fn execute_gee_restyle_layer(
    app_data_dir: &Path,
    session_scope: Option<&str>,
    artifact_id: &str,
    vis_min_opt: Option<f64>,
    vis_max_opt: Option<f64>,
    palette_opt: Option<&[String]>,
) -> Result<Value, String> {
    execute_gee_restyle_layer_guarded(
        app_data_dir,
        session_scope,
        artifact_id,
        vis_min_opt,
        vis_max_opt,
        palette_opt,
        None,
    )
}

pub fn execute_gee_restyle_layer_guarded(
    app_data_dir: &Path,
    session_scope: Option<&str>,
    artifact_id: &str,
    vis_min_opt: Option<f64>,
    vis_max_opt: Option<f64>,
    palette_opt: Option<&[String]>,
    can_persist: Option<&dyn Fn() -> bool>,
) -> Result<Value, String> {
    #[cfg(test)]
    let _api_base_guard = enter_test_gee_api_base(app_data_dir);
    let mut record = load_artifact_for_scope(app_data_dir, session_scope, artifact_id)?;
    let (vis_min, vis_max) = validate_restyle_range(
        vis_min_opt.unwrap_or(record.vis_min),
        vis_max_opt.unwrap_or(record.vis_max),
    )?;
    let palette = match palette_opt {
        Some(p) => validate_hex_palette(p)?,
        None => {
            if record.palette.len() >= 2 {
                validate_hex_palette(&record.palette)?
            } else {
                record.palette.clone()
            }
        }
    };
    let dag = record.expression_dag.clone().ok_or_else(|| {
        "GEE_ARTIFACT_MISSING_DAG: 该历史图层未缓存 expression_dag，请重新执行一次分析后再动态调色"
            .to_owned()
    })?;

    let client = build_gee_http_client(app_data_dir, 30)?;
    let (project_id, access_token) = resolve_gee_access_token(app_data_dir, &client, None)?;
    let mut tracker = GeeCallTracker::default();
    let tile_url_res = try_create_map_tile_url(
        &client,
        &project_id,
        &access_token,
        &dag,
        vis_min,
        vis_max,
        &palette,
        &mut tracker,
    );
    finalize_gee_tracker(
        app_data_dir,
        Some((&client, &project_id, &access_token)),
        GeeLedgerOpKind::AnalysisRun,
        tile_url_res.is_ok(),
        tracker,
    );
    let tile_url = tile_url_res?;

    record.vis_min = vis_min;
    record.vis_max = vis_max;
    record.palette = palette.clone();
    record.tile_url_template = Some(tile_url.clone());
    update_existing_artifact_for_scope(app_data_dir, session_scope, record.clone(), can_persist)?;

    let legend_label = if record.unit.is_empty() {
        format!("{vis_min:.2} – {vis_max:.2}")
    } else {
        format!("{vis_min:.2} – {vis_max:.2} {}", record.unit)
    };
    Ok(json!({
        "ok": true,
        "dataset": "gee_restyle_layer",
        "artifact_id": record.artifact_id,
        "tile_url_template": tile_url,
        "vis_min": vis_min,
        "vis_max": vis_max,
        "palette": palette,
        "legend_label": legend_label,
    }))
}

/// Probes a single WGS84 pixel on a cached cloud artifact `expression_dag` using lightweight
/// 1-pixel `Image.reduceRegion(Reducer.first())`.
pub fn execute_gee_probe_pixel(
    app_data_dir: &Path,
    session_scope: Option<&str>,
    artifact_id: &str,
    lon: f64,
    lat: f64,
) -> Result<Value, String> {
    let (lon, lat) = validate_probe_coords(lon, lat)?;
    let record = load_artifact_for_scope(app_data_dir, session_scope, artifact_id)?;
    let dag = record.expression_dag.as_ref().ok_or_else(|| {
        "GEE_ARTIFACT_MISSING_DAG: 该历史图层未缓存 expression_dag，请重新执行一次分析后再探针查询"
            .to_owned()
    })?;
    let scale_m = record.scale_m.unwrap_or(30.0).max(10.0);
    let probe_expr = build_point_probe_expression(dag, lon, lat, scale_m)?;

    let client = build_gee_http_client(app_data_dir, 30)?;
    let (project_id, access_token) = resolve_gee_access_token(app_data_dir, &client, None)?;
    let mut tracker = GeeCallTracker::default();
    let val_res = compute_value(
        &client,
        &project_id,
        &access_token,
        probe_expr,
        &mut tracker,
    );
    finalize_gee_tracker(
        app_data_dir,
        Some((&client, &project_id, &access_token)),
        GeeLedgerOpKind::AnalysisRun,
        val_res.is_ok(),
        tracker,
    );
    let raw = val_res?;

    let mut values: BTreeMap<String, f64> = BTreeMap::new();
    if let Some(obj) = raw.as_object() {
        for (band, v) in obj {
            if let Some(num) = v.as_f64().filter(|n| n.is_finite()) {
                values.insert(band.clone(), (num * 10000.0).round() / 10000.0);
            }
        }
    }

    let qa_mask_method = record
        .qa_mask_method
        .clone()
        .or_else(|| {
            record
                .data_layer_record
                .as_ref()
                .and_then(|d| d.get("qa_mask_method"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "unknown".to_owned());

    Ok(json!({
        "ok": true,
        "dataset": "gee_probe_pixel",
        "artifact_id": record.artifact_id,
        "lon": lon,
        "lat": lat,
        "values": values,
        "unit": record.unit,
        "qa_mask_method": qa_mask_method,
        "dataset_id": record.dataset_id,
        "scale_m": scale_m,
    }))
}

#[derive(Clone, Debug, Deserialize, Default)]
pub struct GeeChunkedDownloadParams {
    pub asset_id: Option<String>,
    pub index_name: Option<String>,
    pub reducer: Option<String>,
    pub bands: Option<Vec<String>>,
    pub bbox: Option<[f64; 4]>,
    pub start_date: Option<String>,
    pub end_date: Option<String>,
    pub max_cloud: Option<f64>,
    pub scale_m: Option<f64>,
    pub output_path: Option<String>,
    #[serde(default)]
    pub confirm_full_resolution: bool,
    #[serde(default)]
    pub use_preview_scale: bool,
    #[serde(default)]
    pub cloud_mask_mode: Option<String>,
    #[serde(default)]
    pub sar_linear_power: Option<bool>,
    /// Internal only: session-scoped artifact storage, see `GeeCloudAnalyzeParams`.
    #[serde(skip)]
    pub(crate) session_scope: Option<String>,
}

/// Google-Drive-Free Chunked Grid Download + Seamless Local Float32 GeoTIFF Stitching.
pub fn execute_gee_chunked_download(
    app_data_dir: &Path,
    params: &GeeChunkedDownloadParams,
) -> Result<Value, String> {
    if let Some(raw_out) = params
        .output_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let p = Path::new(raw_out);
        if p.file_name().is_none()
            || p.components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            return Err(
                "UNSAFE_GEOTIFF_OUTPUT_PATH: 拒绝包含路径穿越(..)或缺少文件名的目标路径".to_owned(),
            );
        }
        crate::geodata_tools::preflight_safe_output_file(p, "UNSAFE_GEOTIFF_OUTPUT_PATH")?;
    } else {
        crate::geodata_tools::check_no_symlink_ancestors_io(
            &app_data_dir.join("gee_downloads").join("probe.tif"),
            "UNSAFE_GEOTIFF_OUTPUT_PATH",
        )?;
    }
    let asset_id = params
        .asset_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("COPERNICUS/S2_SR_HARMONIZED");
    let profile = lookup_dataset_profile(asset_id);
    let bbox = params.bbox.unwrap_or([117.24, 31.81, 117.30, 31.86]);
    let req_scale = params
        .scale_m
        .or_else(|| profile.as_ref().map(|p| p.native_scale_m))
        .unwrap_or(30.0);
    let reducer_mode = params.reducer.as_deref().unwrap_or("median");
    let max_cloud = Some(params.max_cloud.unwrap_or(30.0));
    let start_d = params.start_date.as_deref().unwrap_or("2025-05-01");
    let end_d = params.end_date.as_deref().unwrap_or("2025-09-30");

    let index_opt = params
        .index_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("none"));
    let bands_est = if index_opt.is_some() {
        1
    } else {
        params
            .bands
            .as_ref()
            .map(Vec::len)
            .filter(|n| *n > 0)
            .or_else(|| profile.as_ref().map(|p| p.default_bands.len().max(1)))
            .unwrap_or(1)
    };

    let plan = plan_chunk_grid(
        bbox,
        req_scale,
        bands_est,
        params.confirm_full_resolution,
        params.use_preview_scale,
    )?;

    // Above HARD_MAX_CHUNKS (64) without explicit preview scale: NEVER silently coarsen or promise full-res single download!
    if plan.total_chunks > HARD_MAX_CHUNKS && !params.use_preview_scale {
        return Err(format!(
            "GEE_AOI_TOO_LARGE_FOR_SINGLE_DOWNLOAD: 当前研究区按原生 {} 米分辨率共需请求 {} 个分块（{}×{} 像元，预估 {:.1} MB，超出单次在线无损拼接硬上限 {} 块），系统拒绝静默降采样篡改科研分辨率。请缩小研究区范围（AOI），或传 use_preview_scale: true 改用推荐的 {} 米轻量预览分辨率下载。",
            plan.requested_scale_m,
            plan.total_chunks,
            plan.full_width,
            plan.full_height,
            plan.estimated_mb,
            HARD_MAX_CHUNKS,
            plan.suggested_preview_scale_m
        ));
    }

    // Quota & Scientific Resolution Guardrail (9 < total_chunks <= 64): NEVER silently downsample!
    if plan.quota_confirm_required {
        let confirm_record = build_data_layer_record(
            asset_id,
            profile.as_ref(),
            index_opt,
            Some(start_d),
            Some(end_d),
            Some(reducer_mode),
            Some(plan.bbox),
            "working_or_request_bbox",
            Some(plan.effective_scale_m),
            Some("EPSG:4326"),
            params.bands.as_deref().unwrap_or(&[]),
            None,
            "local_chunked_geotiff_confirm",
            index_opt,
        );
        return Ok(json!({
            "ok": true,
            "quota_confirm_required": true,
            "asset_id": asset_id,
            "grid_plan": plan,
            "data_layer_record": confirm_record,
            "message_zh": format!(
                "当前研究区按原生 {} 米分辨率共需请求 {} 个分块（{}×{} 像元，预估 {:.1} MB，处于 10–{} 块需确认区间，未超单次 {} 块硬上限）。请选择：① 确认按原生全分辨率自动分块拼接下载；或 ② 改用推荐的 {} 米轻量预览分辨率下载。",
                plan.requested_scale_m,
                plan.total_chunks,
                plan.full_width,
                plan.full_height,
                plan.estimated_mb,
                HARD_MAX_CHUNKS,
                HARD_MAX_CHUNKS,
                plan.suggested_preview_scale_m
            ),
        }));
    }

    // Fail-closed validation before any HTTP client or token exchange.
    if let Some(idx_raw) = index_opt {
        let spec = resolve_index_spec(asset_id, idx_raw)?;
        if is_two_period_only_index(&spec.index_name) {
            return Err(format!(
                "INVALID_INDEX_OPERATION: {} 为双期差分指数，暂不支持单期分块下载，请改用 gee_cloud_analyze (operation=\"change_detect\")",
                spec.index_name
            ));
        }
    }

    let client = build_gee_http_client(app_data_dir, 90)?;
    let (project_id, access_token) = resolve_gee_access_token(app_data_dir, &client, None)?;
    let mut tracker = GeeCallTracker::new();

    let outcome: Result<Value, String> = (|| {
        let mut eb = ExprBuilder::new();
        let geom = eb.rectangle(plan.bbox);
        let is_timeless = is_static_dem_or_timeless_asset(asset_id, profile.as_ref());
        let eff_start = if is_timeless { None } else { Some(start_d) };
        let eff_end = if is_timeless { None } else { Some(end_d) };
        let eff_cloud = if is_timeless { None } else { max_cloud };

        let (mask_strategy, qa_mask_method) =
            resolve_cloud_mask_strategy(asset_id, params.cloud_mask_mode.as_deref(), eff_start)?;
        let sar_linear_power = resolve_sar_linear_power(asset_id, params.sar_linear_power);

        let (target_node, vis_min, vis_max, palette, title_label) = if let Some(idx_raw) = index_opt
        {
            let spec = resolve_index_spec(asset_id, idx_raw)?;
            let comp = build_source_image_node(
                &mut eb,
                profile.as_ref(),
                asset_id,
                &geom,
                eff_start,
                eff_end,
                eff_cloud,
                reducer_mode,
                &spec.required_bands,
                mask_strategy,
                sar_linear_power,
            );
            let idx_node = build_index_node(&mut eb, asset_id, &comp, &spec);
            let float_node = eb.call("Image.toFloat", &[("value", &idx_node)]);
            (
                float_node,
                spec.vis_min,
                spec.vis_max,
                spec.palette,
                format!("{}_{}", asset_id.replace('/', "_"), spec.index_name),
            )
        } else {
            let sel_bands = params
                .bands
                .clone()
                .filter(|b| !b.is_empty())
                .or_else(|| profile.as_ref().map(|p| p.default_bands.clone()))
                .unwrap_or_default();
            let comp = build_source_image_node(
                &mut eb,
                profile.as_ref(),
                asset_id,
                &geom,
                eff_start,
                eff_end,
                eff_cloud,
                reducer_mode,
                &sel_bands,
                mask_strategy,
                sar_linear_power,
            );
            let (cal_comp, modis_vis_override) =
                eb.calibrate_modis_composite_node(asset_id, &comp, &sel_bands);
            let float_node = eb.call("Image.toFloat", &[("value", &cal_comp)]);
            let (vmin, vmax) = if let Some((mv_min, mv_max, _)) = modis_vis_override {
                (mv_min, mv_max)
            } else {
                (
                    profile.as_ref().map(|p| p.vis_min).unwrap_or(0.0),
                    profile.as_ref().map(|p| p.vis_max).unwrap_or(3000.0),
                )
            };
            let pal = if sel_bands.len() == 1 {
                vec![
                    "#0c2c84".into(),
                    "#41b6c4".into(),
                    "#ffffcc".into(),
                    "#fd8d3c".into(),
                    "#800026".into(),
                ]
            } else {
                Vec::new()
            };
            (
                float_node,
                vmin,
                vmax,
                pal,
                format!("{}_{}", asset_id.replace('/', "_"), reducer_mode),
            )
        };

        let expr = eb.clone().build(&target_node);
        let api_base = gee_rest_api_base(app_data_dir);
        let compute_url = format!("{api_base}/v1/projects/{project_id}/image:computePixels");

        let (actual_bands, band_names, stitched, chunks_completed) = fetch_and_stitch_gee_chunks(
            app_data_dir,
            &client,
            &project_id,
            &access_token,
            &compute_url,
            &expr,
            &plan,
            &mut tracker,
        )?;

        let file_name = format!(
            "gee_{}_{:.0}m_{}.tif",
            title_label
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                    c
                } else {
                    '_'
                })
                .collect::<String>(),
            plan.effective_scale_m,
            now_epoch_secs()
        );
        let requested_out_path = params
            .output_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| app_data_dir.join("gee_downloads").join(&file_name));

        let req_parent = requested_out_path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| app_data_dir.join("gee_downloads"));
        let req_stem = requested_out_path
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("gee_mosaic")
            .to_owned();
        let req_ext = requested_out_path
            .extension()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("tif")
            .to_owned();

        let mut final_out_path = None;
        let mut bytes_written = 0u64;
        for collision_idx in 0..=1024u32 {
            let cand_path = if collision_idx == 0 {
                requested_out_path.clone()
            } else {
                req_parent.join(format!("{req_stem}_{collision_idx}.{req_ext}"))
            };
            if fs::symlink_metadata(&cand_path).is_ok() {
                continue;
            }
            match write_geotiff_f32_epsg4326_with_options(
                &cand_path,
                plan.full_width,
                plan.full_height,
                actual_bands as u16,
                plan.bbox,
                &stitched,
                &band_names,
                true,
            ) {
                Ok(written) => {
                    final_out_path = Some(cand_path);
                    bytes_written = written;
                    break;
                }
                Err(err) if err.starts_with("GEOTIFF_TARGET_ALREADY_EXISTS:") => continue,
                Err(err) => return Err(err),
            }
        }
        let out_path = final_out_path.ok_or_else(|| {
            "GEOTIFF_COLLISION_EXHAUSTED: 无法分配不覆盖已有文件的目标文件名".to_owned()
        })?;

        let raster_stats = summarize_raster_stats(&stitched, &band_names);

        // Also generate lightweight PNG preview & XYZ tile template for immediate map overlay
        let clipped = eb.call(
            "Image.clip",
            &[("input", &target_node), ("geometry", &geom)],
        );
        let clip_expr = eb.build(&clipped);
        let eff_min = if palette.is_empty() {
            vis_min
        } else {
            vis_min.min(raster_stats.min)
        };
        let eff_max = if palette.is_empty() {
            vis_max
        } else {
            vis_max.max(raster_stats.max)
        };
        let (preview_png, tile_url) = if api_base == "https://earthengine.googleapis.com" {
            let p = render_png_preview_data_url(
                &client,
                &project_id,
                &access_token,
                &clip_expr,
                plan.bbox,
                eff_min,
                eff_max,
                &palette,
                &mut tracker,
            );
            let t = create_map_tile_url(
                &client,
                &project_id,
                &access_token,
                &clip_expr,
                eff_min,
                eff_max,
                &palette,
                &mut tracker,
            );
            (p, t)
        } else {
            (None, None)
        };

        let art_id = new_artifact_id(&format!("dl-{title_label}"));
        let stats_json = serde_json::to_value(&raster_stats).unwrap_or_else(|_| json!({}));
        let data_layer_record = build_data_layer_record(
            asset_id,
            profile.as_ref(),
            index_opt,
            eff_start,
            eff_end,
            Some(reducer_mode),
            Some(plan.bbox),
            "working_or_request_bbox",
            Some(plan.effective_scale_m),
            Some("EPSG:4326"),
            &band_names,
            Some(qa_mask_method),
            "local_geotiff",
            Some(index_opt.unwrap_or("Float32")),
        );
        store_artifact_for_scope(
            app_data_dir,
            params.session_scope.as_deref(),
            GeeArtifactRecord {
                artifact_id: art_id.clone(),
                title: format!("{} ({:.0}m GeoTIFF)", title_label, plan.effective_scale_m),
                dataset_id: asset_id.to_owned(),
                operation: "chunked_download".to_owned(),
                bbox: plan.bbox,
                start_date: Some(start_d.to_owned()),
                end_date: Some(end_d.to_owned()),
                preview_data_url: preview_png.clone(),
                before_preview_data_url: None,
                after_preview_data_url: None,
                tile_url_template: tile_url.clone(),
                before_tile_url_template: None,
                after_tile_url_template: None,
                output_path: Some(out_path.to_string_lossy().to_string()),
                size_bytes: Some(bytes_written),
                vis_min: eff_min,
                vis_max: eff_max,
                palette: palette.clone(),
                unit: index_opt.unwrap_or("Float32").to_owned(),
                stats: stats_json.clone(),
                data_layer_record: Some(data_layer_record.clone()),
                reproducible_script: None,
                reproducible_script_sha256: None,
                healing_log: Vec::new(),
                estimated_eecu_seconds: None,
                expression_dag: None,
                qa_mask_method: Some(qa_mask_method.to_owned()),
                scale_m: Some(plan.effective_scale_m),
                vector_geojson: None,
                created_at: now_epoch_secs(),
            },
        );

        Ok(json!({
            "ok": true,
            "quota_confirm_required": false,
            "dataset": "gee_chunked_download",
            "artifact_id": art_id,
            "asset_id": asset_id,
            "file_name": out_path.file_name().and_then(|s| s.to_str()).unwrap_or(&file_name),
            "output_path": out_path.to_string_lossy(),
            "bytes_written": bytes_written,
            "width": plan.full_width,
            "height": plan.full_height,
            "band_count": actual_bands,
            "band_names": band_names,
            "effective_scale_m": plan.effective_scale_m,
            "chunks_stitched": chunks_completed,
            "grid_plan": plan,
            "stats": stats_json,
            "preview_data_url": preview_png,
            "tile_url_template": tile_url,
            "vis_min": eff_min,
            "vis_max": eff_max,
            "palette": palette,
            "data_layer_record": data_layer_record,
        }))
    })();

    finalize_gee_tracker(
        app_data_dir,
        Some((&client, &project_id, &access_token)),
        GeeLedgerOpKind::ChunkDownload,
        outcome.is_ok(),
        tracker,
    );
    outcome
}

const GEE_PAYLOAD_LIMIT_BYTES_TOKEN: &str = "50331648";
const MAX_CHUNK_SUBDIVIDE_DEPTH: u8 = 3;
const MIN_SUBDIVIDE_CHUNK_PX: usize = 32;

/// Detects GEE 48 MiB (`50331648` bytes) single-tile response size limit errors
/// that can be resolved cleanly by recursive 2x2 spatial chunk subdivision.
pub(crate) fn is_gee_payload_size_limit_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    lower.contains(GEE_PAYLOAD_LIMIT_BYTES_TOKEN)
        || lower.contains("total request size")
        || lower.contains("must be less than or equal to 50331648")
        || lower.contains("48 mb")
        || lower.contains("48 mib")
        || (lower.contains("exceeds")
            && (lower.contains("request size")
                || lower.contains("payload size")
                || lower.contains("pixel grid")))
}

#[derive(Clone, Copy)]
struct ChunkTileSpec {
    cw: usize,
    ch: usize,
    tile_translate_x: f64,
    tile_translate_y: f64,
}

fn fetch_and_decode_chunk_with_subdivision<F>(
    spec: ChunkTileSpec,
    scale_x_deg: f64,
    scale_y_deg: f64,
    depth: u8,
    abort: &std::sync::atomic::AtomicBool,
    fetch_tile: &F,
) -> Result<DecodedNpyTile, String>
where
    F: Fn(ChunkTileSpec) -> Result<Vec<u8>, String>,
{
    use std::sync::atomic::Ordering;

    match fetch_tile(spec) {
        Ok(bytes) => {
            let tile = decode_npy_tile(&bytes)?;
            if tile.width != spec.cw || tile.height != spec.ch {
                return Err(format!(
                    "GEE_TILE_DIM_MISMATCH: 分块期望 {}×{}，实际 {}×{}",
                    spec.cw, spec.ch, tile.width, tile.height
                ));
            }
            Ok(tile)
        }
        Err(err)
            if is_gee_payload_size_limit_error(&err)
                && depth < MAX_CHUNK_SUBDIVIDE_DEPTH
                && spec.cw >= MIN_SUBDIVIDE_CHUNK_PX
                && spec.ch >= MIN_SUBDIVIDE_CHUNK_PX
                && !abort.load(Ordering::Acquire) =>
        {
            let left_w = spec.cw / 2;
            let right_w = spec.cw - left_w;
            let top_h = spec.ch / 2;
            let bottom_h = spec.ch - top_h;
            let quadrants = [
                (
                    0usize,
                    0usize,
                    ChunkTileSpec {
                        cw: left_w,
                        ch: top_h,
                        tile_translate_x: spec.tile_translate_x,
                        tile_translate_y: spec.tile_translate_y,
                    },
                ),
                (
                    left_w,
                    0usize,
                    ChunkTileSpec {
                        cw: right_w,
                        ch: top_h,
                        tile_translate_x: spec.tile_translate_x + (left_w as f64) * scale_x_deg,
                        tile_translate_y: spec.tile_translate_y,
                    },
                ),
                (
                    0usize,
                    top_h,
                    ChunkTileSpec {
                        cw: left_w,
                        ch: bottom_h,
                        tile_translate_x: spec.tile_translate_x,
                        tile_translate_y: spec.tile_translate_y + (top_h as f64) * scale_y_deg,
                    },
                ),
                (
                    left_w,
                    top_h,
                    ChunkTileSpec {
                        cw: right_w,
                        ch: bottom_h,
                        tile_translate_x: spec.tile_translate_x + (left_w as f64) * scale_x_deg,
                        tile_translate_y: spec.tile_translate_y + (top_h as f64) * scale_y_deg,
                    },
                ),
            ];

            let mut band_names: Vec<String> = Vec::new();
            let mut num_bands = 0usize;
            let mut merged: Vec<f32> = Vec::new();
            for (qx, qy, q_spec) in quadrants {
                if abort.load(Ordering::Acquire) {
                    return Err("GEE_CHUNK_ABORTED".to_owned());
                }
                let q_tile = fetch_and_decode_chunk_with_subdivision(
                    q_spec,
                    scale_x_deg,
                    scale_y_deg,
                    depth + 1,
                    abort,
                    fetch_tile,
                )?;
                if num_bands == 0 {
                    num_bands = q_tile.band_names.len().max(1);
                    band_names = q_tile.band_names.clone();
                    merged = vec![f32::NAN; spec.cw * spec.ch * num_bands];
                } else if q_tile.band_names.len() != num_bands {
                    return Err("GEE_TILE_BAND_COUNT_MISMATCH: 递归子块波段数不一致".to_owned());
                }
                for row in 0..q_spec.ch {
                    let src_start = row * q_spec.cw * num_bands;
                    let src_end = src_start + q_spec.cw * num_bands;
                    let dst_start = ((qy + row) * spec.cw + qx) * num_bands;
                    let dst_end = dst_start + q_spec.cw * num_bands;
                    merged[dst_start..dst_end].copy_from_slice(&q_tile.pixels[src_start..src_end]);
                }
            }
            Ok(DecodedNpyTile {
                width: spec.cw,
                height: spec.ch,
                band_names,
                pixels: merged,
            })
        }
        Err(err) => Err(err),
    }
}

#[allow(clippy::too_many_arguments)]
fn fetch_and_stitch_gee_chunks(
    app_data_dir: &Path,
    client: &reqwest::blocking::Client,
    project_id: &str,
    access_token: &str,
    compute_url: &str,
    expr: &Value,
    plan: &ChunkGridPlan,
    tracker: &mut GeeCallTracker,
) -> Result<(usize, Vec<String>, Vec<f32>, u32), String> {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    #[derive(Clone, Copy)]
    struct ChunkJob {
        cx: usize,
        cy: usize,
        x0: usize,
        y0: usize,
        cw: usize,
        ch: usize,
        tile_translate_x: f64,
        tile_translate_y: f64,
    }

    let full_w = plan.full_width as usize;
    let full_h = plan.full_height as usize;
    let tile_px = plan.chunk_size_px as usize;
    let min_lon = plan.bbox[0];
    let max_lat = plan.bbox[3];

    let mut jobs = Vec::with_capacity((plan.chunks_x * plan.chunks_y) as usize);
    for cy in 0..(plan.chunks_y as usize) {
        let y0 = cy * tile_px;
        let ch = (full_h - y0).min(tile_px);
        let tile_translate_y = max_lat + (y0 as f64) * plan.scale_y_deg;
        for cx in 0..(plan.chunks_x as usize) {
            let x0 = cx * tile_px;
            let cw = (full_w - x0).min(tile_px);
            let tile_translate_x = min_lon + (x0 as f64) * plan.scale_x_deg;
            jobs.push(ChunkJob {
                cx,
                cy,
                x0,
                y0,
                cw,
                ch,
                tile_translate_x,
                tile_translate_y,
            });
        }
    }

    let configured_workers = insar_download::load_transfer_engine_prefs_in_dir(app_data_dir)
        .map(|p| usize::from(p.tile_chunk_concurrency))
        .unwrap_or(16)
        .clamp(1, 64);
    let worker_count = configured_workers.min(jobs.len().max(1));

    let next_idx = AtomicUsize::new(0);
    let abort = AtomicBool::new(false);
    let first_error: Mutex<Option<String>> = Mutex::new(None);
    let decoded_tiles: Mutex<Vec<Option<DecodedNpyTile>>> =
        Mutex::new((0..jobs.len()).map(|_| None).collect());
    let shared_tracker = Mutex::new(tracker);
    let throttle_state = Mutex::new(resilience::AdaptiveThrottleState::new(
        worker_count,
        resilience::MAX_429_RETRIES,
    ));
    let active_workers = AtomicUsize::new(0);

    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            scope.spawn(|| {
                while !abort.load(Ordering::Acquire) {
                    // Honor adaptive concurrency drop when any worker encountered HTTP 429.
                    let allowed_cap = throttle_state
                        .lock()
                        .map(|s| s.current_concurrency)
                        .unwrap_or(worker_count);
                    if active_workers.load(Ordering::Acquire) >= allowed_cap
                        && allowed_cap < worker_count
                    {
                        std::thread::sleep(Duration::from_millis(50));
                        continue;
                    }
                    let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                    let Some(&job) = jobs.get(idx) else {
                        break;
                    };
                    active_workers.fetch_add(1, Ordering::AcqRel);
                    let root_spec = ChunkTileSpec {
                        cw: job.cw,
                        ch: job.ch,
                        tile_translate_x: job.tile_translate_x,
                        tile_translate_y: job.tile_translate_y,
                    };
                    let tile_res = fetch_and_decode_chunk_with_subdivision(
                        root_spec,
                        plan.scale_x_deg,
                        plan.scale_y_deg,
                        0,
                        &abort,
                        &|spec| {
                            let req_body = json!({
                                "expression": expr,
                                "fileFormat": "NPY",
                                "grid": {
                                    "dimensions": { "width": spec.cw, "height": spec.ch },
                                    "affineTransform": {
                                        "scaleX": plan.scale_x_deg,
                                        "shearX": 0.0,
                                        "translateX": spec.tile_translate_x,
                                        "shearY": 0.0,
                                        "scaleY": plan.scale_y_deg,
                                        "translateY": spec.tile_translate_y,
                                    },
                                    "crsCode": "EPSG:4326",
                                }
                            });
                            let mut attempt = 0u32;
                            let mut last_429_err: Option<String> = None;
                            loop {
                                let mut local_tracker = GeeCallTracker::new();
                                let res = gee_post_bytes(
                                    client,
                                    project_id,
                                    access_token,
                                    compute_url,
                                    &req_body,
                                    &mut local_tracker,
                                );
                                if let Ok(mut guard) = shared_tracker.lock() {
                                    guard.merge_from(local_tracker);
                                }
                                match res {
                                    Ok(b) => return Ok(b),
                                    Err(err)
                                        if resilience::classify_gee_error(&err)
                                            == resilience::GeeErrorClass::RateLimited429 =>
                                    {
                                        let next_wait = throttle_state
                                            .lock()
                                            .ok()
                                            .and_then(|mut s| s.on_rate_limit(attempt, idx as u64));
                                        last_429_err = Some(err.clone());
                                        if let Some((delay_ms, _ev)) = next_wait {
                                            attempt += 1;
                                            std::thread::sleep(Duration::from_millis(delay_ms));
                                            if abort.load(Ordering::Acquire) {
                                                return Err(err);
                                            }
                                            continue;
                                        }
                                        return Err(err);
                                    }
                                    Err(err) => {
                                        if let Some(prev_429) = last_429_err.take() {
                                            return Err(prev_429);
                                        }
                                        return Err(err);
                                    }
                                }
                            }
                        },
                    );
                    active_workers.fetch_sub(1, Ordering::AcqRel);
                    let tile = match tile_res {
                        Ok(t) => t,
                        Err(err) => {
                            abort.store(true, Ordering::Release);
                            if let Ok(mut slot) = first_error.lock() {
                                if slot.is_none() {
                                    *slot = Some(err);
                                }
                            }
                            break;
                        }
                    };
                    if let Ok(mut tiles_guard) = decoded_tiles.lock() {
                        tiles_guard[idx] = Some(tile);
                    }
                }
            });
        }
    });

    if let Some(err) = first_error.into_inner().unwrap_or(None) {
        return Err(err);
    }

    let tiles = decoded_tiles
        .into_inner()
        .map_err(|_| "GEE_CHUNK_LOCK_POISONED".to_owned())?;
    let mut actual_bands = 0usize;
    let mut band_names: Vec<String> = Vec::new();
    let mut stitched: Vec<f32> = Vec::new();
    let mut chunks_completed = 0u32;

    for (job, maybe_tile) in jobs.iter().zip(tiles) {
        let tile = maybe_tile
            .ok_or_else(|| format!("GEE_TILE_MISSING: 分块 ({},{}) 缺失", job.cx, job.cy))?;
        if actual_bands == 0 {
            actual_bands = tile.band_names.len().max(1);
            band_names = tile.band_names.clone();
            stitched = vec![f32::NAN; full_w * full_h * actual_bands];
        } else if tile.band_names.len() != actual_bands {
            return Err("GEE_TILE_BAND_COUNT_MISMATCH: 分块波段数不一致".to_owned());
        }
        for row in 0..job.ch {
            let src_start = row * job.cw * actual_bands;
            let src_end = src_start + job.cw * actual_bands;
            let dst_start = ((job.y0 + row) * full_w + job.x0) * actual_bands;
            let dst_end = dst_start + job.cw * actual_bands;
            stitched[dst_start..dst_end].copy_from_slice(&tile.pixels[src_start..src_end]);
        }
        chunks_completed += 1;
    }

    Ok((actual_bands, band_names, stitched, chunks_completed))
}

// ============================================================================
// Unified Tauri Geodata Dispatcher (`gee_*` commands) + Agent Safe Projection
// ============================================================================

struct RecipeDagBundle {
    eb: ExprBuilder,
    geom_node: String,
    primary_node: String,
    primary_band: String,
    swipe_before_node: Option<String>,
    swipe_after_node: Option<String>,
    area_masks: Vec<(String, String)>,
    qa_mask_method: String,
}

fn recipe_mask_strategy(plan: &recipes::RecipeExecutionPlan) -> CloudMaskStrategy {
    match plan.cloud_mask_policy {
        recipes::CloudMaskPolicy::Sentinel2CloudScorePlus => CloudMaskStrategy::S2CloudScorePlus,
        recipes::CloudMaskPolicy::Sentinel2Scl => CloudMaskStrategy::S2Scl,
        recipes::CloudMaskPolicy::LandsatQaPixel => CloudMaskStrategy::LandsatQaPixel {
            has_cirrus_bit: is_landsat_l8_l9_c2_l2(&plan.primary_asset_id),
        },
        recipes::CloudMaskPolicy::SarLinearPowerSpeckle => CloudMaskStrategy::None,
    }
}

fn add_const_img(eb: &mut ExprBuilder, value: f64) -> String {
    let v = eb.constant(json!(value));
    eb.call("Image.constant", &[("value", &v)])
}

fn add_dem_gentle_slope_mask(eb: &mut ExprBuilder, geom_node: &str, slope_lt_deg: f64) -> String {
    let dem_id = eb.constant(json!("COPERNICUS/DEM/GLO30"));
    let dem_col = eb.call("ImageCollection.load", &[("id", &dem_id)]);
    let f_bounds = eb.call("Filter.bounds", &[("geometry", geom_node)]);
    let dem_filt = eb.call(
        "Collection.filter",
        &[("collection", &dem_col), ("filter", &f_bounds)],
    );
    let dem_sel = eb.constant(json!(["DEM"]));
    let dem_mos = eb.call("ImageCollection.mosaic", &[("collection", &dem_filt)]);
    let dem_band = eb.call(
        "Image.select",
        &[("input", &dem_mos), ("bandSelectors", &dem_sel)],
    );
    let epsg = eb.constant(json!("EPSG:4326"));
    let scale = eb.constant(json!(30.0_f64));
    let dem_proj = eb.call(
        "Image.setDefaultProjection",
        &[("image", &dem_band), ("crs", &epsg), ("scale", &scale)],
    );
    let slope = eb.call("Terrain.slope", &[("input", &dem_proj)]);
    let thr = add_const_img(eb, slope_lt_deg);
    eb.call("Image.lt", &[("image1", &slope), ("image2", &thr)])
}

fn add_s1_flood_composite(
    eb: &mut ExprBuilder,
    geom_node: &str,
    start_date: &str,
    end_date: &str,
    pol: &str,
    orbit: &str,
) -> String {
    let cid = eb.constant(json!("COPERNICUS/S1_GRD"));
    let mut col = eb.call("ImageCollection.load", &[("id", &cid)]);
    let fb = eb.call("Filter.bounds", &[("geometry", geom_node)]);
    col = eb.call(
        "Collection.filter",
        &[("collection", &col), ("filter", &fb)],
    );
    let sd = eb.constant(json!(start_date));
    let ed = eb.constant(json!(end_date));
    let fd = eb.call("Filter.date", &[("start", &sd), ("end", &ed)]);
    col = eb.call(
        "Collection.filter",
        &[("collection", &col), ("filter", &fd)],
    );
    let mode_n = eb.constant(json!("instrumentMode"));
    let mode_v = eb.constant(json!("IW"));
    let fm = eb.call("Filter.eq", &[("name", &mode_n), ("value", &mode_v)]);
    col = eb.call(
        "Collection.filter",
        &[("collection", &col), ("filter", &fm)],
    );
    let pol_n = eb.constant(json!("transmitterReceiverPolarisation"));
    let pol_v = eb.constant(json!(pol));
    let fp = eb.call(
        "Filter.listContains",
        &[("name", &pol_n), ("value", &pol_v)],
    );
    col = eb.call(
        "Collection.filter",
        &[("collection", &col), ("filter", &fp)],
    );
    let orb_n = eb.constant(json!("orbitProperties_pass"));
    let orb_v = eb.constant(json!(orbit));
    let fo = eb.call("Filter.eq", &[("name", &orb_n), ("value", &orb_v)]);
    col = eb.call(
        "Collection.filter",
        &[("collection", &col), ("filter", &fo)],
    );
    let comp_db = eb.composite_s1_linear_power(&col, "median", &[pol.to_owned()]);
    let ten_back = add_const_img(eb, 10.0);
    let db_div_10 = eb.call(
        "Image.divide",
        &[("image1", &comp_db), ("image2", &ten_back)],
    );
    let lin = eb.call(
        "Image.pow",
        &[("image1", &ten_back), ("image2", &db_div_10)],
    );
    let r = eb.constant(json!(30.0_f64));
    let k = eb.constant(json!("circle"));
    let u = eb.constant(json!("meters"));
    let lin_filt = eb.call(
        "Image.focalMedian",
        &[
            ("image", &lin),
            ("radius", &r),
            ("kernelType", &k),
            ("units", &u),
        ],
    );
    let log_val = eb.call("Image.log10", &[("value", &lin_filt)]);
    let log_db = eb.call(
        "Image.multiply",
        &[("image1", &log_val), ("image2", &ten_back)],
    );
    let names = eb.constant(json!([pol]));
    eb.call("Image.rename", &[("input", &log_db), ("names", &names)])
}

fn add_calibrated_optical_composite(
    eb: &mut ExprBuilder,
    plan: &recipes::RecipeExecutionPlan,
    geom_node: &str,
    start_date: &str,
    end_date: &str,
    bands: &[String],
) -> String {
    let profile = lookup_dataset_profile(&plan.primary_asset_id);
    let cloud_prop = profile.as_ref().and_then(|p| p.cloud_property.as_deref());
    let strategy = recipe_mask_strategy(plan);
    let col = eb.filtered_collection(
        &plan.primary_asset_id,
        geom_node,
        Some(start_date),
        Some(end_date),
        cloud_prop,
        plan.max_cloud_pct,
    );
    let masked = eb.apply_cloud_mask(&col, strategy);
    eb.composite_and_select_bands(&masked, "median", bands)
}

fn build_compound_recipe_dag(
    plan: &recipes::RecipeExecutionPlan,
) -> Result<RecipeDagBundle, String> {
    let mut eb = ExprBuilder::new();
    let geom_node = eb.rectangle(plan.bbox);
    let qa_mask_method = plan.cloud_mask_policy.as_str().to_owned();

    match plan.recipe_kind {
        recipes::RecipeKind::FloodMapping => {
            let pre = plan
                .date_windows
                .first()
                .ok_or_else(|| "RECIPE_INVALID_PLAN: missing pre_event window".to_owned())?;
            let post = plan
                .date_windows
                .get(1)
                .ok_or_else(|| "RECIPE_INVALID_PLAN: missing post_event window".to_owned())?;
            let s0 = plan
                .steps
                .first()
                .ok_or_else(|| "RECIPE_INVALID_PLAN: missing flood step 1".to_owned())?;
            let s3 = plan
                .steps
                .get(3)
                .ok_or_else(|| "RECIPE_INVALID_PLAN: missing flood step 4".to_owned())?;
            let pol = s0.parameters["polarization"].as_str().unwrap_or("VV");
            let orbit = s0.parameters["orbit"].as_str().unwrap_or("DESCENDING");
            let thresh_db = s3.parameters["delta_db_lt"].as_f64().unwrap_or(-3.0);
            let perm_water_lt = s3.parameters["permanent_water_occurrence_lt"]
                .as_f64()
                .unwrap_or(80.0);
            let slope_lt = s3.parameters["slope_lt_deg"].as_f64().unwrap_or(5.0);

            let pre_db = add_s1_flood_composite(
                &mut eb,
                &geom_node,
                &pre.start_date,
                &pre.end_date,
                pol,
                orbit,
            );
            let post_db = add_s1_flood_composite(
                &mut eb,
                &geom_node,
                &post.start_date,
                &post.end_date,
                pol,
                orbit,
            );
            let diff_raw = eb.call(
                "Image.subtract",
                &[("image1", &post_db), ("image2", &pre_db)],
            );
            let delta_name = eb.constant(json!(["delta_db"]));
            let delta_db = eb.call(
                "Image.rename",
                &[("input", &diff_raw), ("names", &delta_name)],
            );

            let jrc_id = eb.constant(json!("JRC/GSW1_4/GlobalSurfaceWater"));
            let jrc_img = eb.call("Image.load", &[("id", &jrc_id)]);
            let occ_sel = eb.select_single_band(&jrc_img, "occurrence");
            let zero_v = eb.constant(json!(0.0_f64));
            let occ = eb.call("Image.unmask", &[("input", &occ_sel), ("value", &zero_v)]);
            let perm_thr = add_const_img(&mut eb, perm_water_lt);
            let not_perm = eb.call("Image.lt", &[("image1", &occ), ("image2", &perm_thr)]);
            let perm_mask = eb.call("Image.gte", &[("image1", &occ), ("image2", &perm_thr)]);

            let gentle_slope = add_dem_gentle_slope_mask(&mut eb, &geom_node, slope_lt);
            let drop_thr = add_const_img(&mut eb, thresh_db);
            let is_drop = eb.call("Image.lt", &[("image1", &delta_db), ("image2", &drop_thr)]);
            let drop_no_perm = eb.call("Image.and", &[("image1", &is_drop), ("image2", &not_perm)]);
            let flood_bin = eb.call(
                "Image.and",
                &[("image1", &drop_no_perm), ("image2", &gentle_slope)],
            );
            let flood_self = eb.call("Image.selfMask", &[("input", &flood_bin)]);
            let flood_name = eb.constant(json!(["flood_mask"]));
            let flood_mask = eb.call(
                "Image.rename",
                &[("input", &flood_self), ("names", &flood_name)],
            );

            Ok(RecipeDagBundle {
                eb,
                geom_node,
                primary_node: delta_db,
                primary_band: "delta_db".to_owned(),
                swipe_before_node: Some(pre_db),
                swipe_after_node: Some(post_db),
                area_masks: vec![
                    ("flooded_area_km2".to_owned(), flood_mask),
                    ("permanent_water_excluded_km2".to_owned(), perm_mask),
                ],
                qa_mask_method,
            })
        }
        recipes::RecipeKind::WildfireSeverity => {
            let pre = plan
                .date_windows
                .first()
                .ok_or_else(|| "RECIPE_INVALID_PLAN: missing pre_fire window".to_owned())?;
            let post = plan
                .date_windows
                .get(1)
                .ok_or_else(|| "RECIPE_INVALID_PLAN: missing post_fire window".to_owned())?;
            let s0 = plan
                .steps
                .first()
                .ok_or_else(|| "RECIPE_INVALID_PLAN: missing wildfire step 1".to_owned())?;
            let nir = s0.parameters["nir"].as_str().unwrap_or("B8");
            let swir2 = s0.parameters["swir2"].as_str().unwrap_or("B12");
            let use_rdnbr = plan.outputs.primary_band.eq_ignore_ascii_case("RdNBR");
            let bands = vec![nir.to_owned(), swir2.to_owned()];

            let pre_comp = add_calibrated_optical_composite(
                &mut eb,
                plan,
                &geom_node,
                &pre.start_date,
                &pre.end_date,
                &bands,
            );
            let post_comp = add_calibrated_optical_composite(
                &mut eb,
                plan,
                &geom_node,
                &post.start_date,
                &post.end_date,
                &bands,
            );
            let pre_nbr =
                eb.normalized_diff_calibrated(&plan.primary_asset_id, &pre_comp, nir, swir2, "NBR");
            let post_nbr = eb.normalized_diff_calibrated(
                &plan.primary_asset_id,
                &post_comp,
                nir,
                swir2,
                "NBR",
            );
            let dnbr_raw = eb.call(
                "Image.subtract",
                &[("image1", &pre_nbr), ("image2", &post_nbr)],
            );
            let dnbr_name = eb.constant(json!(["dNBR"]));
            let dnbr = eb.call(
                "Image.rename",
                &[("input", &dnbr_raw), ("names", &dnbr_name)],
            );
            let metric = if use_rdnbr {
                let pre_abs = eb.call("Image.abs", &[("input", &pre_nbr)]);
                let floor = add_const_img(&mut eb, 0.001);
                let clamped = eb.call("Image.max", &[("image1", &pre_abs), ("image2", &floor)]);
                let denom = eb.call("Image.sqrt", &[("value", &clamped)]);
                let rdnbr_raw = eb.call("Image.divide", &[("image1", &dnbr), ("image2", &denom)]);
                let rn = eb.constant(json!(["RdNBR"]));
                eb.call("Image.rename", &[("input", &rdnbr_raw), ("names", &rn)])
            } else {
                dnbr
            };
            let metric_mask = eb.call("Image.mask", &[("input", &metric)]);
            let zero_cls = add_const_img(&mut eb, 0.0);
            let mut sev = zero_cls;
            let thresholds: &[(f64, Option<f64>, f64)] = if use_rdnbr {
                &[
                    (0.069, Some(0.316), 1.0),
                    (0.316, Some(0.641), 2.0),
                    (0.641, None, 3.0),
                ]
            } else {
                &[
                    (0.10, Some(0.27), 1.0),
                    (0.27, Some(0.44), 2.0),
                    (0.44, Some(0.66), 3.0),
                    (0.66, None, 4.0),
                ]
            };
            for &(lo, hi_opt, cls_id) in thresholds {
                let lo_img = add_const_img(&mut eb, lo);
                let mut cond = eb.call("Image.gte", &[("image1", &metric), ("image2", &lo_img)]);
                if let Some(hi) = hi_opt {
                    let hi_img = add_const_img(&mut eb, hi);
                    let lt_hi = eb.call("Image.lt", &[("image1", &metric), ("image2", &hi_img)]);
                    cond = eb.call("Image.and", &[("image1", &cond), ("image2", &lt_hi)]);
                }
                let val_img = add_const_img(&mut eb, cls_id);
                sev = eb.call(
                    "Image.where",
                    &[("input", &sev), ("condition", &cond), ("value", &val_img)],
                );
            }
            let sev_masked = eb.call(
                "Image.updateMask",
                &[("image", &sev), ("mask", &metric_mask)],
            );
            let eq_class = |eb: &mut ExprBuilder, id: f64| {
                let c = add_const_img(eb, id);
                eb.call("Image.eq", &[("image1", &sev_masked), ("image2", &c)])
            };
            let burned_thr = add_const_img(&mut eb, 1.0);
            let burned_mask = eb.call(
                "Image.gte",
                &[("image1", &sev_masked), ("image2", &burned_thr)],
            );
            let mut area_masks = vec![
                ("unburned_km2".to_owned(), eq_class(&mut eb, 0.0)),
                ("low_severity_km2".to_owned(), eq_class(&mut eb, 1.0)),
            ];
            if use_rdnbr {
                area_masks.push(("moderate_severity_km2".to_owned(), eq_class(&mut eb, 2.0)));
                area_masks.push(("high_severity_km2".to_owned(), eq_class(&mut eb, 3.0)));
            } else {
                area_masks.push((
                    "moderate_low_severity_km2".to_owned(),
                    eq_class(&mut eb, 2.0),
                ));
                area_masks.push((
                    "moderate_high_severity_km2".to_owned(),
                    eq_class(&mut eb, 3.0),
                ));
                area_masks.push(("high_severity_km2".to_owned(), eq_class(&mut eb, 4.0)));
            }
            area_masks.push(("total_burned_km2".to_owned(), burned_mask));

            Ok(RecipeDagBundle {
                eb,
                geom_node,
                primary_node: metric,
                primary_band: if use_rdnbr { "RdNBR" } else { "dNBR" }.to_owned(),
                swipe_before_node: Some(pre_nbr),
                swipe_after_node: Some(post_nbr),
                area_masks,
                qa_mask_method,
            })
        }
        recipes::RecipeKind::UrbanExpansion => {
            let pre = plan
                .date_windows
                .first()
                .ok_or_else(|| "RECIPE_INVALID_PLAN: missing pre_period window".to_owned())?;
            let post = plan
                .date_windows
                .get(1)
                .ok_or_else(|| "RECIPE_INVALID_PLAN: missing post_period window".to_owned())?;
            let s0 = plan
                .steps
                .first()
                .ok_or_else(|| "RECIPE_INVALID_PLAN: missing urban step 1".to_owned())?;
            let s2 = plan
                .steps
                .get(2)
                .ok_or_else(|| "RECIPE_INVALID_PLAN: missing urban step 3".to_owned())?;
            let swir1 = s0.parameters["swir1"].as_str().unwrap_or("B11");
            let nir = s0.parameters["nir"].as_str().unwrap_or("B8");
            let red = s0.parameters["red"].as_str().unwrap_or("B4");
            let ndbi_gt = s0.parameters["ndbi_gt"].as_f64().unwrap_or(0.0);
            let ndvi_lt = s0.parameters["ndvi_lt"].as_f64().unwrap_or(0.25);
            let delta_gt = s2.parameters["delta_ndbi_gt"].as_f64().unwrap_or(0.10);
            let bands = vec![swir1.to_owned(), nir.to_owned(), red.to_owned()];

            let pre_comp = add_calibrated_optical_composite(
                &mut eb,
                plan,
                &geom_node,
                &pre.start_date,
                &pre.end_date,
                &bands,
            );
            let post_comp = add_calibrated_optical_composite(
                &mut eb,
                plan,
                &geom_node,
                &post.start_date,
                &post.end_date,
                &bands,
            );
            let pre_ndbi = eb.normalized_diff_calibrated(
                &plan.primary_asset_id,
                &pre_comp,
                swir1,
                nir,
                "NDBI",
            );
            let pre_ndvi =
                eb.normalized_diff_calibrated(&plan.primary_asset_id, &pre_comp, nir, red, "NDVI");
            let post_ndbi = eb.normalized_diff_calibrated(
                &plan.primary_asset_id,
                &post_comp,
                swir1,
                nir,
                "NDBI",
            );
            let post_ndvi =
                eb.normalized_diff_calibrated(&plan.primary_asset_id, &post_comp, nir, red, "NDVI");
            let ndbi_thr = add_const_img(&mut eb, ndbi_gt);
            let ndvi_thr = add_const_img(&mut eb, ndvi_lt);
            let pre_b1 = eb.call("Image.gt", &[("image1", &pre_ndbi), ("image2", &ndbi_thr)]);
            let pre_b2 = eb.call("Image.lt", &[("image1", &pre_ndvi), ("image2", &ndvi_thr)]);
            let pre_built = eb.call("Image.and", &[("image1", &pre_b1), ("image2", &pre_b2)]);

            let post_b1 = eb.call("Image.gt", &[("image1", &post_ndbi), ("image2", &ndbi_thr)]);
            let post_b2 = eb.call("Image.lt", &[("image1", &post_ndvi), ("image2", &ndvi_thr)]);
            let post_built = eb.call("Image.and", &[("image1", &post_b1), ("image2", &post_b2)]);

            let d_raw = eb.call(
                "Image.subtract",
                &[("image1", &post_ndbi), ("image2", &pre_ndbi)],
            );
            let d_name = eb.constant(json!(["delta_NDBI"]));
            let delta_ndbi = eb.call("Image.rename", &[("input", &d_raw), ("names", &d_name)]);
            let one = add_const_img(&mut eb, 1.0);
            let zero = add_const_img(&mut eb, 0.0);
            let d_thr = add_const_img(&mut eb, delta_gt);
            let post_eq1 = eb.call("Image.eq", &[("image1", &post_built), ("image2", &one)]);
            let pre_eq0 = eb.call("Image.eq", &[("image1", &pre_built), ("image2", &zero)]);
            let new_built = eb.call("Image.and", &[("image1", &post_eq1), ("image2", &pre_eq0)]);
            let d_gt = eb.call("Image.gt", &[("image1", &delta_ndbi), ("image2", &d_thr)]);
            let expansion = eb.call("Image.and", &[("image1", &new_built), ("image2", &d_gt)]);

            Ok(RecipeDagBundle {
                eb,
                geom_node,
                primary_node: delta_ndbi,
                primary_band: "delta_NDBI".to_owned(),
                swipe_before_node: Some(pre_ndbi),
                swipe_after_node: Some(post_ndbi),
                area_masks: vec![
                    ("pre_builtup_km2".to_owned(), pre_built),
                    ("post_builtup_km2".to_owned(), post_built),
                    ("net_expansion_km2".to_owned(), expansion),
                ],
                qa_mask_method,
            })
        }
        recipes::RecipeKind::DroughtNdviAnomaly => {
            let base = plan
                .date_windows
                .first()
                .ok_or_else(|| "RECIPE_INVALID_PLAN: missing baseline window".to_owned())?;
            let target = plan
                .date_windows
                .get(1)
                .ok_or_else(|| "RECIPE_INVALID_PLAN: missing target window".to_owned())?;
            let s0 = plan
                .steps
                .first()
                .ok_or_else(|| "RECIPE_INVALID_PLAN: missing drought step 1".to_owned())?;
            let s2 = plan
                .steps
                .get(2)
                .ok_or_else(|| "RECIPE_INVALID_PLAN: missing drought step 3".to_owned())?;
            let nir = s0.parameters["nir"].as_str().unwrap_or("B8");
            let red = s0.parameters["red"].as_str().unwrap_or("B4");
            let mode = s2.parameters["mode"].as_str().unwrap_or("zscore");
            let target_s_dt = chrono::NaiveDate::parse_from_str(&target.start_date, "%Y-%m-%d")
                .map_err(|e| format!("RECIPE_INVALID_DATE: {e}"))?;
            let target_e_dt = chrono::NaiveDate::parse_from_str(&target.end_date, "%Y-%m-%d")
                .map_err(|e| format!("RECIPE_INVALID_DATE: {e}"))?;
            let base_s_dt = chrono::NaiveDate::parse_from_str(&base.start_date, "%Y-%m-%d")
                .map_err(|e| format!("RECIPE_INVALID_DATE: {e}"))?;
            let base_e_dt = chrono::NaiveDate::parse_from_str(&base.end_date, "%Y-%m-%d")
                .map_err(|e| format!("RECIPE_INVALID_DATE: {e}"))?;
            let start_doy = chrono::Datelike::ordinal(&target_s_dt) as i64;
            let end_doy = chrono::Datelike::ordinal(&target_e_dt) as i64;
            let base_start_year = chrono::Datelike::year(&base_s_dt);
            let base_end_year = chrono::Datelike::year(&base_e_dt);

            let profile = lookup_dataset_profile(&plan.primary_asset_id);
            let cloud_prop = profile.as_ref().and_then(|p| p.cloud_property.as_deref());
            let strategy = recipe_mask_strategy(plan);
            let base_raw = eb.filtered_collection(
                &plan.primary_asset_id,
                &geom_node,
                Some(&base.start_date),
                Some(&base.end_date),
                cloud_prop,
                plan.max_cloud_pct,
            );
            let base_masked = eb.apply_cloud_mask(&base_raw, strategy);
            let doy_unit = eb.constant(json!("day_of_year"));
            let doy_filter = if start_doy <= end_doy {
                let s_n = eb.constant(json!(start_doy));
                let e_n = eb.constant(json!(end_doy));
                eb.call(
                    "Filter.calendarRange",
                    &[("start", &s_n), ("end", &e_n), ("field", &doy_unit)],
                )
            } else {
                let s_n = eb.constant(json!(start_doy));
                let end_yr = eb.constant(json!(366_i64));
                let start_yr = eb.constant(json!(1_i64));
                let e_n = eb.constant(json!(end_doy));
                let f1 = eb.call(
                    "Filter.calendarRange",
                    &[("start", &s_n), ("end", &end_yr), ("field", &doy_unit)],
                );
                let f2 = eb.call(
                    "Filter.calendarRange",
                    &[("start", &start_yr), ("end", &e_n), ("field", &doy_unit)],
                );
                let fl = eb.constant(json!([f1, f2]));
                eb.call("Filter.or", &[("filters", &fl)])
            };
            let base_doy = eb.call(
                "Collection.filter",
                &[("collection", &base_masked), ("filter", &doy_filter)],
            );
            let asset_owned = plan.primary_asset_id.clone();
            let nir_owned = nir.to_owned();
            let red_owned = red.to_owned();
            let base_ndvi_all = eb.map_collection(&base_doy, |inner, img| {
                inner.normalized_diff_calibrated(&asset_owned, img, &nir_owned, &red_owned, "NDVI")
            });

            let mut annual_images = Vec::new();
            let yr_field = eb.constant(json!("year"));
            let cnt_key = eb.constant(json!("scene_count"));
            for yr in base_start_year..=base_end_year {
                let yr_col = if start_doy <= end_doy {
                    let yv = eb.constant(json!(yr));
                    let yf = eb.call(
                        "Filter.calendarRange",
                        &[("start", &yv), ("end", &yv), ("field", &yr_field)],
                    );
                    eb.call(
                        "Collection.filter",
                        &[("collection", &base_ndvi_all), ("filter", &yf)],
                    )
                } else {
                    let s_date = chrono::NaiveDate::from_yo_opt(yr, start_doy as u32)
                        .unwrap_or(base_s_dt)
                        .format("%Y-%m-%d")
                        .to_string();
                    let e_date = chrono::NaiveDate::from_yo_opt(yr + 1, end_doy as u32)
                        .and_then(|d| d.succ_opt())
                        .unwrap_or(base_e_dt)
                        .format("%Y-%m-%d")
                        .to_string();
                    let sn = eb.constant(json!(s_date));
                    let en = eb.constant(json!(e_date));
                    let df = eb.call("Filter.date", &[("start", &sn), ("end", &en)]);
                    eb.call(
                        "Collection.filter",
                        &[("collection", &base_ndvi_all), ("filter", &df)],
                    )
                };
                let sz = eb.call("Collection.size", &[("collection", &yr_col)]);
                let med = eb.composite_and_select_bands(&yr_col, "median", &[]);
                let tagged = eb.call(
                    "Image.set",
                    &[("image", &med), ("key", &cnt_key), ("value", &sz)],
                );
                annual_images.push(tagged);
            }
            let img_list = eb.constant(json!(annual_images));
            let base_yr_col = eb.call("ImageCollection.fromImages", &[("images", &img_list)]);
            let gt_name = eb.constant(json!("scene_count"));
            let gt_zero = eb.constant(json!(0_i64));
            let gt_filt = eb.call("Filter.gt", &[("name", &gt_name), ("value", &gt_zero)]);
            let base_clean = eb.call(
                "Collection.filter",
                &[("collection", &base_yr_col), ("filter", &gt_filt)],
            );
            let mean_red = eb.call("Reducer.mean", &[]);
            let baseline_mean = eb.call(
                "ImageCollection.reduce",
                &[("collection", &base_clean), ("reducer", &mean_red)],
            );

            let target_comp = add_calibrated_optical_composite(
                &mut eb,
                plan,
                &geom_node,
                &target.start_date,
                &target.end_date,
                &[nir.to_owned(), red.to_owned()],
            );
            let target_ndvi = eb.normalized_diff_calibrated(
                &plan.primary_asset_id,
                &target_comp,
                nir,
                red,
                "NDVI",
            );
            let diff_ndvi = eb.call(
                "Image.subtract",
                &[("image1", &target_ndvi), ("image2", &baseline_mean)],
            );
            let (anomaly, primary_band, area_masks) = if mode == "zscore" {
                let std_red = eb.call("Reducer.stdDev", &[]);
                let std_raw = eb.call(
                    "ImageCollection.reduce",
                    &[("collection", &base_clean), ("reducer", &std_red)],
                );
                let std_floor = add_const_img(&mut eb, 0.01);
                let std_clamped =
                    eb.call("Image.max", &[("image1", &std_raw), ("image2", &std_floor)]);
                let z_raw = eb.call(
                    "Image.divide",
                    &[("image1", &diff_ndvi), ("image2", &std_clamped)],
                );
                let zn = eb.constant(json!(["NDVI_zscore"]));
                let z_img = eb.call("Image.rename", &[("input", &z_raw), ("names", &zn)]);
                let severe_t = add_const_img(&mut eb, -1.5);
                let mod_t = add_const_img(&mut eb, -1.0);
                let mild_t = add_const_img(&mut eb, -0.5);
                let severe = eb.call("Image.lt", &[("image1", &z_img), ("image2", &severe_t)]);
                let mod_a = eb.call("Image.gte", &[("image1", &z_img), ("image2", &severe_t)]);
                let mod_b = eb.call("Image.lt", &[("image1", &z_img), ("image2", &mod_t)]);
                let moderate = eb.call("Image.and", &[("image1", &mod_a), ("image2", &mod_b)]);
                let mild_a = eb.call("Image.gte", &[("image1", &z_img), ("image2", &mod_t)]);
                let mild_b = eb.call("Image.lt", &[("image1", &z_img), ("image2", &mild_t)]);
                let mild = eb.call("Image.and", &[("image1", &mild_a), ("image2", &mild_b)]);
                let total = eb.call("Image.lt", &[("image1", &z_img), ("image2", &mild_t)]);
                (
                    z_img,
                    "NDVI_zscore".to_owned(),
                    vec![
                        ("severe_drought_km2".to_owned(), severe),
                        ("moderate_drought_km2".to_owned(), moderate),
                        ("mild_drought_km2".to_owned(), mild),
                        ("total_drought_affected_km2".to_owned(), total),
                    ],
                )
            } else {
                let dn = eb.constant(json!(["NDVI_delta"]));
                let d_img = eb.call("Image.rename", &[("input", &diff_ndvi), ("names", &dn)]);
                let severe_t = add_const_img(&mut eb, -0.15);
                let mod_t = add_const_img(&mut eb, -0.05);
                let severe = eb.call("Image.lt", &[("image1", &d_img), ("image2", &severe_t)]);
                let mod_a = eb.call("Image.gte", &[("image1", &d_img), ("image2", &severe_t)]);
                let mod_b = eb.call("Image.lt", &[("image1", &d_img), ("image2", &mod_t)]);
                let moderate = eb.call("Image.and", &[("image1", &mod_a), ("image2", &mod_b)]);
                let total = eb.call("Image.lt", &[("image1", &d_img), ("image2", &mod_t)]);
                (
                    d_img,
                    "NDVI_delta".to_owned(),
                    vec![
                        ("severe_drought_km2".to_owned(), severe),
                        ("moderate_drought_km2".to_owned(), moderate),
                        ("total_drought_affected_km2".to_owned(), total),
                    ],
                )
            };

            Ok(RecipeDagBundle {
                eb,
                geom_node,
                primary_node: anomaly,
                primary_band,
                swipe_before_node: Some(baseline_mean),
                swipe_after_node: Some(target_ndvi),
                area_masks,
                qa_mask_method,
            })
        }
        recipes::RecipeKind::CropPhenologyComposite => {
            let s0 = plan
                .steps
                .first()
                .ok_or_else(|| "RECIPE_INVALID_PLAN: missing crop step 1".to_owned())?;
            let idx_name = s0.parameters["index"].as_str().unwrap_or("NDVI");
            let spec = resolve_index_spec(&plan.primary_asset_id, idx_name)?;
            let profile = lookup_dataset_profile(&plan.primary_asset_id);
            let cloud_prop = profile.as_ref().and_then(|p| p.cloud_property.as_deref());
            let strategy = recipe_mask_strategy(plan);
            let cnt_key = eb.constant(json!("scene_count"));
            let mut win_images = Vec::with_capacity(plan.date_windows.len());
            for w in &plan.date_windows {
                let col = eb.filtered_collection(
                    &plan.primary_asset_id,
                    &geom_node,
                    Some(&w.start_date),
                    Some(&w.end_date),
                    cloud_prop,
                    plan.max_cloud_pct,
                );
                let masked = eb.apply_cloud_mask(&col, strategy);
                let sz = eb.call("Collection.size", &[("collection", &masked)]);
                let comp = eb.composite_and_select_bands(&masked, "median", &spec.required_bands);
                let idx_img = build_index_node(&mut eb, &plan.primary_asset_id, &comp, &spec);
                let tagged = eb.call(
                    "Image.set",
                    &[("image", &idx_img), ("key", &cnt_key), ("value", &sz)],
                );
                win_images.push(tagged);
            }
            let list_node = eb.constant(json!(win_images));
            let col_all = eb.call("ImageCollection.fromImages", &[("images", &list_node)]);
            let gt_zero = eb.constant(json!(0_i64));
            let gt_filt = eb.call("Filter.gt", &[("name", &cnt_key), ("value", &gt_zero)]);
            let season_col = eb.call(
                "Collection.filter",
                &[("collection", &col_all), ("filter", &gt_filt)],
            );
            let r_max = eb.call("Reducer.max", &[]);
            let peak_raw = eb.call(
                "ImageCollection.reduce",
                &[("collection", &season_col), ("reducer", &r_max)],
            );
            let pk_name = eb.constant(json!(["peak_greenness"]));
            let peak_img = eb.call("Image.rename", &[("input", &peak_raw), ("names", &pk_name)]);
            let active_t = add_const_img(&mut eb, if idx_name == "EVI" { 0.25 } else { 0.35 });
            let high_t = add_const_img(&mut eb, if idx_name == "EVI" { 0.45 } else { 0.60 });
            let active_mask = eb.call("Image.gte", &[("image1", &peak_img), ("image2", &active_t)]);
            let high_mask = eb.call("Image.gte", &[("image1", &peak_img), ("image2", &high_t)]);

            Ok(RecipeDagBundle {
                eb,
                geom_node,
                primary_node: peak_img,
                primary_band: "peak_greenness".to_owned(),
                swipe_before_node: None,
                swipe_after_node: None,
                area_masks: vec![
                    ("active_cropland_km2".to_owned(), active_mask),
                    ("high_vigour_crop_km2".to_owned(), high_mask),
                ],
                qa_mask_method,
            })
        }
        recipes::RecipeKind::SurfaceWaterChange => {
            let pre = plan
                .date_windows
                .first()
                .ok_or_else(|| "RECIPE_INVALID_PLAN: missing pre_period window".to_owned())?;
            let post = plan
                .date_windows
                .get(1)
                .ok_or_else(|| "RECIPE_INVALID_PLAN: missing post_period window".to_owned())?;
            let s0 = plan
                .steps
                .first()
                .ok_or_else(|| "RECIPE_INVALID_PLAN: missing water step 1".to_owned())?;
            let water_idx = s0.parameters["index"].as_str().unwrap_or("MNDWI");
            let band_a = s0.parameters["band_a"].as_str().unwrap_or("B3");
            let band_b = s0.parameters["band_b"].as_str().unwrap_or("B11");
            let thresh = s0.parameters["threshold_gt"].as_f64().unwrap_or(0.0);
            let bands = vec![band_a.to_owned(), band_b.to_owned()];

            let low_slope = add_dem_gentle_slope_mask(&mut eb, &geom_node, 15.0);
            let pre_comp = add_calibrated_optical_composite(
                &mut eb,
                plan,
                &geom_node,
                &pre.start_date,
                &pre.end_date,
                &bands,
            );
            let post_comp = add_calibrated_optical_composite(
                &mut eb,
                plan,
                &geom_node,
                &post.start_date,
                &post.end_date,
                &bands,
            );
            let pre_idx = eb.normalized_diff_calibrated(
                &plan.primary_asset_id,
                &pre_comp,
                band_a,
                band_b,
                water_idx,
            );
            let post_idx = eb.normalized_diff_calibrated(
                &plan.primary_asset_id,
                &post_comp,
                band_a,
                band_b,
                water_idx,
            );
            let w_thr = add_const_img(&mut eb, thresh);
            let pre_gt = eb.call("Image.gt", &[("image1", &pre_idx), ("image2", &w_thr)]);
            let post_gt = eb.call("Image.gt", &[("image1", &post_idx), ("image2", &w_thr)]);
            let pre_water = eb.call("Image.and", &[("image1", &pre_gt), ("image2", &low_slope)]);
            let post_water = eb.call("Image.and", &[("image1", &post_gt), ("image2", &low_slope)]);

            let one = add_const_img(&mut eb, 1.0);
            let zero = add_const_img(&mut eb, 0.0);
            let pre_1 = eb.call("Image.eq", &[("image1", &pre_water), ("image2", &one)]);
            let pre_0 = eb.call("Image.eq", &[("image1", &pre_water), ("image2", &zero)]);
            let post_1 = eb.call("Image.eq", &[("image1", &post_water), ("image2", &one)]);
            let post_0 = eb.call("Image.eq", &[("image1", &post_water), ("image2", &zero)]);
            let persistent = eb.call("Image.and", &[("image1", &pre_1), ("image2", &post_1)]);
            let gain = eb.call("Image.and", &[("image1", &pre_0), ("image2", &post_1)]);
            let loss = eb.call("Image.and", &[("image1", &pre_1), ("image2", &post_0)]);

            let c0 = zero.clone();
            let c1 = eb.call(
                "Image.where",
                &[("input", &c0), ("condition", &persistent), ("value", &one)],
            );
            let two = add_const_img(&mut eb, 2.0);
            let c2 = eb.call(
                "Image.where",
                &[("input", &c1), ("condition", &gain), ("value", &two)],
            );
            let three = add_const_img(&mut eb, 3.0);
            let c3 = eb.call(
                "Image.where",
                &[("input", &c2), ("condition", &loss), ("value", &three)],
            );
            let c_self = eb.call("Image.selfMask", &[("input", &c3)]);
            let cn = eb.constant(json!(["water_change_class"]));
            let cls_img = eb.call("Image.rename", &[("input", &c_self), ("names", &cn)]);

            Ok(RecipeDagBundle {
                eb,
                geom_node,
                primary_node: cls_img,
                primary_band: "water_change_class".to_owned(),
                swipe_before_node: Some(pre_idx),
                swipe_after_node: Some(post_idx),
                area_masks: vec![
                    ("pre_water_km2".to_owned(), pre_water),
                    ("post_water_km2".to_owned(), post_water),
                    ("water_gain_km2".to_owned(), gain),
                    ("water_loss_km2".to_owned(), loss),
                ],
                qa_mask_method,
            })
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn compute_masked_area_km2(
    client: &reqwest::blocking::Client,
    project_id: &str,
    access_token: &str,
    eb_base: &ExprBuilder,
    mask_node: &str,
    geom_node: &str,
    bbox: [f64; 4],
    scale_m: f64,
    tracker: &mut GeeCallTracker,
) -> Result<(Option<f64>, Vec<resilience::HealingEvent>), String> {
    let (res, log) = resilience::run_reduce_with_tile_scale_and_quadtree(bbox, |sub_bbox, ts| {
        let mut eb_a = eb_base.clone();
        let target_geom = if let Some(q_bbox) = sub_bbox {
            eb_a.rectangle(q_bbox)
        } else {
            geom_node.to_owned()
        };
        let px_area = eb_a.call("Image.pixelArea", &[]);
        let masked_area = eb_a.call(
            "Image.updateMask",
            &[("image", &px_area), ("mask", mask_node)],
        );
        let r_sum = eb_a.call("Reducer.sum", &[]);
        let sc = eb_a.constant(json!(scale_m));
        let be = eb_a.constant(json!(false));
        let mp = eb_a.constant(json!(50_000_000_i64));
        let ts_c = eb_a.constant(json!(ts));
        let sum_node = eb_a.call(
            "Image.reduceRegion",
            &[
                ("image", &masked_area),
                ("reducer", &r_sum),
                ("geometry", &target_geom),
                ("scale", &sc),
                ("bestEffort", &be),
                ("maxPixels", &mp),
                ("tileScale", &ts_c),
            ],
        );
        let out = compute_value(
            client,
            project_id,
            access_token,
            eb_a.build(&sum_node),
            tracker,
        )?;
        let area_m2 = out
            .as_object()
            .and_then(|o| o.values().next())
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        Ok(resilience::QuadrantReduceResult {
            mean: Some(area_m2),
            min: None,
            max: None,
            count: 1,
        })
    })?;
    let km2 = res.mean.map(|avg_q_area| {
        let total_area_m2 = avg_q_area * (res.count.max(1) as f64);
        (total_area_m2 / 1_000_000.0 * 10_000.0).round() / 10_000.0
    });
    Ok((km2, log))
}

pub fn execute_scientific_recipe(
    app_data_dir: &Path,
    req: &recipes::RecipeRequest,
) -> Result<Value, String> {
    execute_scientific_recipe_scoped(app_data_dir, req, None)
}

pub fn execute_scientific_recipe_scoped(
    app_data_dir: &Path,
    req: &recipes::RecipeRequest,
    session_scope: Option<&str>,
) -> Result<Value, String> {
    // Fail-closed validation, deterministic script generation, and compound DAG construction
    // before touching credentials or the network.
    let plan = recipes::plan_scientific_recipe(req)?;
    let repro = reproduce_script::render_reproducible_script_for_recipe(&plan)?;
    let bundle = build_compound_recipe_dag(&plan)?;

    let client = build_gee_http_client(app_data_dir, 60)?;
    let (project_id, access_token) = resolve_gee_access_token(app_data_dir, &client, None)?;
    let mut tracker = GeeCallTracker::new();

    let outcome: Result<Value, String> = (|| {
        let mut eb_primary = bundle.eb.clone();
        let clipped_primary = eb_primary.call(
            "Image.clip",
            &[
                ("input", &bundle.primary_node),
                ("geometry", &bundle.geom_node),
            ],
        );
        let expr_primary = eb_primary.build(&clipped_primary);

        let (primary_stats, mut healing_log) = compute_single_band_stats_and_area(
            &client,
            &project_id,
            &access_token,
            &bundle.eb,
            &bundle.primary_node,
            &bundle.primary_band,
            &bundle.geom_node,
            plan.bbox,
            plan.scale_m,
            None,
            &mut tracker,
        )?;

        let mut area_metrics_km2 = serde_json::Map::new();
        for (metric_name, mask_node) in &bundle.area_masks {
            let (km2_opt, area_log) = compute_masked_area_km2(
                &client,
                &project_id,
                &access_token,
                &bundle.eb,
                mask_node,
                &bundle.geom_node,
                plan.bbox,
                plan.scale_m,
                &mut tracker,
            )?;
            healing_log.extend(area_log);
            if let Some(km2) = km2_opt {
                area_metrics_km2.insert(metric_name.clone(), json!(km2));
            }
        }
        if plan.recipe_kind == recipes::RecipeKind::SurfaceWaterChange {
            let gain = area_metrics_km2
                .get("water_gain_km2")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let loss = area_metrics_km2
                .get("water_loss_km2")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            area_metrics_km2.insert(
                "net_water_change_km2".to_owned(),
                json!(((gain - loss) * 10_000.0).round() / 10_000.0),
            );
        }

        let preview_png_res = try_render_png_preview_data_url(
            &client,
            &project_id,
            &access_token,
            &expr_primary,
            plan.bbox,
            plan.outputs.vis_min,
            plan.outputs.vis_max,
            &plan.outputs.palette,
            &mut tracker,
        );
        let tile_url_res = try_create_map_tile_url(
            &client,
            &project_id,
            &access_token,
            &expr_primary,
            plan.outputs.vis_min,
            plan.outputs.vis_max,
            &plan.outputs.palette,
            &mut tracker,
        );
        if let (Err(preview_err), Err(tile_err)) = (&preview_png_res, &tile_url_res) {
            return Err(format!("{preview_err}; {tile_err}"));
        }
        let preview_png = preview_png_res.ok();
        let tile_url = tile_url_res.ok();

        let (before_png, before_tiles) = if let Some(ref b_node) = bundle.swipe_before_node {
            let mut eb_b = bundle.eb.clone();
            let cb = eb_b.call(
                "Image.clip",
                &[("input", b_node), ("geometry", &bundle.geom_node)],
            );
            let expr_b = eb_b.build(&cb);
            (
                try_render_png_preview_data_url(
                    &client,
                    &project_id,
                    &access_token,
                    &expr_b,
                    plan.bbox,
                    plan.outputs.vis_min,
                    plan.outputs.vis_max,
                    &plan.outputs.palette,
                    &mut tracker,
                )
                .ok(),
                try_create_map_tile_url(
                    &client,
                    &project_id,
                    &access_token,
                    &expr_b,
                    plan.outputs.vis_min,
                    plan.outputs.vis_max,
                    &plan.outputs.palette,
                    &mut tracker,
                )
                .ok(),
            )
        } else {
            (None, None)
        };
        let (after_png, after_tiles) = if let Some(ref a_node) = bundle.swipe_after_node {
            let mut eb_a = bundle.eb.clone();
            let ca = eb_a.call(
                "Image.clip",
                &[("input", a_node), ("geometry", &bundle.geom_node)],
            );
            let expr_a = eb_a.build(&ca);
            (
                try_render_png_preview_data_url(
                    &client,
                    &project_id,
                    &access_token,
                    &expr_a,
                    plan.bbox,
                    plan.outputs.vis_min,
                    plan.outputs.vis_max,
                    &plan.outputs.palette,
                    &mut tracker,
                )
                .ok(),
                try_create_map_tile_url(
                    &client,
                    &project_id,
                    &access_token,
                    &expr_a,
                    plan.outputs.vis_min,
                    plan.outputs.vis_max,
                    &plan.outputs.palette,
                    &mut tracker,
                )
                .ok(),
            )
        } else {
            (None, None)
        };

        let start_d = plan.date_windows.first().map(|w| w.start_date.as_str());
        let end_d = plan.date_windows.last().map(|w| w.end_date.as_str());
        let profile = lookup_dataset_profile(&plan.primary_asset_id);
        let eecu_estimate = estimate_job_eecu_seconds(
            app_data_dir,
            plan.bbox,
            plan.scale_m,
            plan.required_bands.len().max(1),
            plan.steps.len().saturating_mul(3),
            plan.recipe_kind.as_str(),
            Some(540_000.0),
        );
        let combined_stats = json!({
            "recipe": plan.recipe_kind.as_str(),
            "primary": primary_stats,
            "area_metrics_km2": area_metrics_km2,
        });
        let art_id = new_artifact_id(&format!("rcp-{}", plan.recipe_kind.as_str()));
        let data_layer_record = build_data_layer_record(
            &plan.primary_asset_id,
            profile.as_ref(),
            Some(&plan.outputs.primary_band),
            start_d,
            end_d,
            Some("recipe_compound"),
            Some(plan.bbox),
            "working_or_request_bbox",
            Some(plan.scale_m),
            Some(&plan.crs),
            &plan.required_bands,
            Some(&bundle.qa_mask_method),
            "cloud_map_layer",
            Some(&plan.outputs.unit),
        );
        store_artifact_for_scope(
            app_data_dir,
            session_scope,
            GeeArtifactRecord {
                artifact_id: art_id.clone(),
                title: plan.title.clone(),
                dataset_id: plan.primary_asset_id.clone(),
                operation: plan.recipe_kind.as_str().to_owned(),
                bbox: plan.bbox,
                start_date: start_d.map(str::to_owned),
                end_date: end_d.map(str::to_owned),
                preview_data_url: preview_png.clone(),
                before_preview_data_url: before_png.clone(),
                after_preview_data_url: after_png.clone(),
                tile_url_template: tile_url.clone(),
                before_tile_url_template: before_tiles.clone(),
                after_tile_url_template: after_tiles.clone(),
                output_path: None,
                size_bytes: None,
                vis_min: plan.outputs.vis_min,
                vis_max: plan.outputs.vis_max,
                palette: plan.outputs.palette.clone(),
                unit: plan.outputs.unit.clone(),
                stats: combined_stats.clone(),
                data_layer_record: Some(data_layer_record.clone()),
                reproducible_script: Some(repro.script.clone()),
                reproducible_script_sha256: Some(repro.script_sha256.clone()),
                healing_log: healing_log.clone(),
                estimated_eecu_seconds: Some(eecu_estimate.estimated_eecu_seconds),
                expression_dag: Some(expr_primary.clone()),
                qa_mask_method: Some(bundle.qa_mask_method.clone()),
                scale_m: Some(plan.scale_m),
                vector_geojson: None,
                created_at: now_epoch_secs(),
            },
        );

        Ok(json!({
            "ok": true,
            "dataset": "gee_recipe_execute",
            "recipe_id": plan.recipe_id,
            "recipe_plan": plan,
            "artifact_id": art_id,
            "title": plan.title,
            "asset_id": plan.primary_asset_id,
            "bbox": plan.bbox,
            "scale_m": plan.scale_m,
            "qa_mask_method": bundle.qa_mask_method,
            "healing_log": healing_log,
            "estimated_eecu_seconds": eecu_estimate.estimated_eecu_seconds,
            "eecu_estimate": eecu_estimate,
            "stats": combined_stats,
            "area_metrics_km2": combined_stats["area_metrics_km2"],
            "preview_data_url": preview_png,
            "before_preview_data_url": before_png,
            "after_preview_data_url": after_png,
            "tile_url_template": tile_url,
            "before_tile_url_template": before_tiles,
            "after_tile_url_template": after_tiles,
            "vis_min": plan.outputs.vis_min,
            "vis_max": plan.outputs.vis_max,
            "palette": plan.outputs.palette,
            "unit": plan.outputs.unit,
            "reproducible_script": repro.script,
            "reproducible_script_sha256": repro.script_sha256,
            "reproducible_script_filename": repro.suggested_filename,
            "data_layer_record": data_layer_record,
        }))
    })();

    finalize_gee_tracker(
        app_data_dir,
        Some((&client, &project_id, &access_token)),
        GeeLedgerOpKind::AnalysisRun,
        outcome.is_ok(),
        tracker,
    );
    outcome
}

fn parse_recipe_request_from_dispatch(
    keyword: Option<&str>,
    bbox: Option<[f64; 4]>,
    start_date: Option<&str>,
    end_date: Option<&str>,
    p: &Value,
) -> Result<recipes::RecipeRequest, String> {
    let mut val = if let Some(inner) = p.get("recipe_request") {
        inner.clone()
    } else {
        p.clone()
    };
    if let Some(obj) = val.as_object_mut() {
        if !obj.contains_key("recipe") {
            if let Some(kw) = keyword.map(str::trim).filter(|s| !s.is_empty()) {
                obj.insert("recipe".to_owned(), json!(kw));
            }
        }
        if !obj.contains_key("bbox") {
            if let Some(b) = bbox {
                obj.insert("bbox".to_owned(), json!(b));
            }
        }
        if !obj.contains_key("start_date") {
            if let Some(sd) = start_date {
                obj.insert("start_date".to_owned(), json!(sd));
            }
        }
        if !obj.contains_key("end_date") {
            if let Some(ed) = end_date {
                obj.insert("end_date".to_owned(), json!(ed));
            }
        }
    }
    serde_json::from_value(val).map_err(|e| format!("RECIPE_INVALID_REQUEST: {e}"))
}

#[allow(clippy::too_many_arguments)]
pub fn dispatch_gee_geodata_query(
    app_data_dir: &Path,
    dataset: &str,
    keyword: Option<&str>,
    bbox: Option<[f64; 4]>,
    start_date: Option<&str>,
    end_date: Option<&str>,
    output_path: Option<&str>,
    gee_params: Option<&Value>,
) -> Result<Value, String> {
    dispatch_gee_geodata_query_scoped(
        app_data_dir,
        dataset,
        keyword,
        bbox,
        start_date,
        end_date,
        output_path,
        gee_params,
        None,
    )
}

/// Session-scoped variant used by agent tool execution and card-driven
/// `open_geodata_query` calls: produced artifacts stay under
/// `sessions/{session_id}/artifacts` and never touch the global `gee_artifacts/` store.
#[allow(clippy::too_many_arguments)]
pub fn dispatch_gee_geodata_query_scoped(
    app_data_dir: &Path,
    dataset: &str,
    keyword: Option<&str>,
    bbox: Option<[f64; 4]>,
    start_date: Option<&str>,
    end_date: Option<&str>,
    output_path: Option<&str>,
    gee_params: Option<&Value>,
    session_id: Option<&str>,
) -> Result<Value, String> {
    let session_scope = match session_id {
        Some(sid) if is_safe_artifact_segment(sid) => Some(sid),
        Some(_) => return Err("GEE_ARTIFACT_INVALID_SESSION_ID".to_owned()),
        None => None,
    };
    let p = gee_params.cloned().unwrap_or_else(|| json!({}));

    match dataset {
        "gee_account_status" => Ok(gee_account_status(app_data_dir)),
        "gee_quota_status" => {
            let refresh = p["refresh"].as_bool().unwrap_or(false);
            get_gee_quota_status(app_data_dir, refresh)
        }
        "gee_account_save" => {
            let pid = p["project_id"]
                .as_str()
                .or(keyword)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let sec = p["secret"]
                .as_str()
                .or_else(|| p["service_account_json"].as_str())
                .ok_or_else(|| {
                    "GEE_SECRET_REQUIRED: 请提供 Service Account JSON 密钥".to_owned()
                })?;
            save_gee_credentials(app_data_dir, pid, sec)
        }
        "gee_account_verify" => {
            let pid = p["project_id"].as_str();
            let sec = p["secret"].as_str();
            verify_gee_account(app_data_dir, pid, sec)
        }
        "gee_diagnose_connection" => {
            let pid = p["project_id"].as_str();
            let sec = p["secret"].as_str();
            Ok(diagnose_gee_connection(app_data_dir, pid, sec))
        }
        "gee_account_clear" => clear_gee_credentials(app_data_dir),
        "gee_catalog" | "gee_catalog_search" => {
            let q = p["query"].as_str().or(keyword).unwrap_or("");
            let opts = CatalogSearchOptions {
                include_community: p["include_community"].as_bool().unwrap_or(true),
                limit: p["limit"].as_u64().unwrap_or(24) as usize,
                force_refresh: p["force_refresh"].as_bool().unwrap_or(false),
                source_filter: p["source"].as_str().map(str::to_owned),
                provider_filter: p["provider"].as_str().map(str::to_owned),
                kind_filter: p["kind"].as_str().map(str::to_owned),
                max_resolution_m: p["max_resolution_m"].as_f64(),
                include_deprecated: p["include_deprecated"].as_bool().unwrap_or(false),
            };
            let client = build_gee_http_client(app_data_dir, 20).ok();
            Ok(search_gee_catalog_with_options(
                app_data_dir,
                client.as_ref(),
                q,
                &opts,
            ))
        }
        "gee_recommend_datasets" => {
            let task = p["task"].as_str().or(keyword).unwrap_or("");
            let limit_per_role = p["limit_per_role"].as_u64().unwrap_or(2) as usize;
            let include_comm = p["include_community"].as_bool().unwrap_or(true);
            let client = build_gee_http_client(app_data_dir, 20).ok();
            Ok(recommend_gee_dataset_bundle(
                app_data_dir,
                client.as_ref(),
                task,
                limit_per_role,
                include_comm,
            ))
        }
        "gee_compare_datasets" => {
            let ids: Vec<String> = p["ids"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let include_comm = p["include_community"].as_bool().unwrap_or(true);
            let client = build_gee_http_client(app_data_dir, 20).ok();
            Ok(compare_gee_datasets(
                app_data_dir,
                client.as_ref(),
                &ids,
                include_comm,
            ))
        }
        "gee_verify_dataset" => {
            let asset_id = p["asset_id"]
                .as_str()
                .or_else(|| p["id"].as_str())
                .or(keyword)
                .unwrap_or("");
            let live = p["live"].as_bool().unwrap_or(false);
            let client = if live {
                build_gee_http_client(app_data_dir, 20).ok()
            } else {
                None
            };
            verify_gee_dataset(app_data_dir, client.as_ref(), asset_id, live)
        }
        "gee_dataset_advisor" => {
            let mode = p["mode"]
                .as_str()
                .map(str::trim)
                .unwrap_or("recommend")
                .to_ascii_lowercase();
            let include_comm = p["include_community"].as_bool().unwrap_or(true);
            match mode.as_str() {
                "recommend" => {
                    let task = p["task"].as_str().or(keyword).unwrap_or("");
                    let limit_per_role = p["limit_per_role"].as_u64().unwrap_or(2) as usize;
                    let client = build_gee_http_client(app_data_dir, 20).ok();
                    Ok(recommend_gee_dataset_bundle(
                        app_data_dir,
                        client.as_ref(),
                        task,
                        limit_per_role,
                        include_comm,
                    ))
                }
                "compare" => {
                    let ids: Vec<String> = p["ids"]
                        .as_array()
                        .map(|arr| {
                            arr.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_owned)
                                .collect()
                        })
                        .unwrap_or_default();
                    let client = build_gee_http_client(app_data_dir, 20).ok();
                    Ok(compare_gee_datasets(
                        app_data_dir,
                        client.as_ref(),
                        &ids,
                        include_comm,
                    ))
                }
                "verify" => {
                    let asset_id = p["asset_id"]
                        .as_str()
                        .or_else(|| p["id"].as_str())
                        .or(keyword)
                        .unwrap_or("");
                    let live = p["live"].as_bool().unwrap_or(false);
                    let client = if live {
                        build_gee_http_client(app_data_dir, 20).ok()
                    } else {
                        None
                    };
                    verify_gee_dataset(app_data_dir, client.as_ref(), asset_id, live)
                }
                _ => Err(
                    "GEE_ADVISOR_INVALID_MODE: mode 必须为 recommend、compare 或 verify".to_owned(),
                ),
            }
        }
        "gee_export_preflight" => {
            let mut parsed: GeeExportPreflightParams =
                serde_json::from_value(p.clone()).unwrap_or_default();
            if parsed.asset_id.is_none() {
                parsed.asset_id = keyword.map(str::to_owned);
            }
            if parsed.bbox.is_none() {
                parsed.bbox = bbox;
            }
            if parsed.start_date.is_none() {
                parsed.start_date = start_date.map(str::to_owned);
            }
            if parsed.end_date.is_none() {
                parsed.end_date = end_date.map(str::to_owned);
            }
            Ok(plan_gee_export_preflight(app_data_dir, &parsed))
        }
        "gee_dataset_bands" => {
            let asset_id = p["asset_id"]
                .as_str()
                .or(keyword)
                .ok_or_else(|| "GEE_ASSET_ID_REQUIRED".to_owned())?;
            let client = build_gee_http_client(app_data_dir, 20)?;
            fetch_dataset_stac_bands(&client, asset_id)
        }
        "gee_check_availability" => {
            let asset_id = p["asset_id"]
                .as_str()
                .or(keyword)
                .unwrap_or("COPERNICUS/S2_SR_HARMONIZED");
            let eff_bbox = p
                .get("bbox")
                .and_then(|v| serde_json::from_value::<[f64; 4]>(v.clone()).ok())
                .or(bbox)
                .unwrap_or([117.20, 31.78, 117.34, 31.89]);
            let sd = p["start_date"].as_str().or(start_date);
            let ed = p["end_date"].as_str().or(end_date);
            let mc = p["max_cloud"].as_f64();
            let sc = p["scale_m"].as_f64();
            let sar_pol = p["sar_polarization"].as_str();
            let orb_dir = p["orbit_direction"].as_str();
            check_gee_availability_with_filters(
                app_data_dir,
                asset_id,
                eff_bbox,
                sd,
                ed,
                mc,
                sc,
                sar_pol,
                orb_dir,
            )
        }
        "gee_cloud_analyze" | "gee_map_tiles" => {
            let mut parsed: GeeCloudAnalyzeParams =
                serde_json::from_value(p.clone()).unwrap_or_default();
            if parsed.asset_id.is_none() {
                parsed.asset_id = keyword.map(str::to_owned);
            }
            if parsed.bbox.is_none() {
                parsed.bbox = bbox;
            }
            if parsed.start_date.is_none() {
                parsed.start_date = start_date.map(str::to_owned);
            }
            if parsed.end_date.is_none() {
                parsed.end_date = end_date.map(str::to_owned);
            }
            if dataset == "gee_map_tiles" && parsed.operation.is_none() {
                parsed.operation = Some("composite".to_owned());
            }
            parsed.session_scope = session_scope.map(str::to_owned);
            execute_gee_cloud_analyze(app_data_dir, &parsed)
        }
        "gee_chunked_download" | "gee_download" => {
            let mut parsed: GeeChunkedDownloadParams =
                serde_json::from_value(p.clone()).unwrap_or_default();
            if parsed.asset_id.is_none() {
                parsed.asset_id = keyword.map(str::to_owned);
            }
            if parsed.bbox.is_none() {
                parsed.bbox = bbox;
            }
            if parsed.start_date.is_none() {
                parsed.start_date = start_date.map(str::to_owned);
            }
            if parsed.end_date.is_none() {
                parsed.end_date = end_date.map(str::to_owned);
            }
            if parsed.output_path.is_none() {
                parsed.output_path = output_path.map(str::to_owned);
            }
            parsed.session_scope = session_scope.map(str::to_owned);
            execute_gee_chunked_download(app_data_dir, &parsed)
        }
        "gee_artifact_get" => {
            let art_id = p["artifact_id"]
                .as_str()
                .or(keyword)
                .ok_or_else(|| "GEE_ARTIFACT_ID_REQUIRED".to_owned())?;
            let rec = match session_scope {
                Some(sid) => load_session_gee_artifact(app_data_dir, sid, art_id)?,
                None => load_gee_artifact(app_data_dir, art_id)?,
            };
            serde_json::to_value(rec).map_err(|e| format!("GEE_ARTIFACT_JSON_ERR: {e}"))
        }
        "gee_recipe_plan" => {
            let req = parse_recipe_request_from_dispatch(keyword, bbox, start_date, end_date, &p)?;
            let plan = recipes::plan_scientific_recipe(&req)?;
            let repro = reproduce_script::render_reproducible_script_for_recipe(&plan)?;
            Ok(json!({
                "ok": true,
                "dataset": "gee_recipe_plan",
                "plan": plan,
                "reproducible_script": repro.script,
                "reproducible_script_sha256": repro.script_sha256,
                "reproducible_script_filename": repro.suggested_filename,
                "zero_secret_verified": repro.zero_secret_verified,
            }))
        }
        "gee_recipe_execute" => {
            let req = parse_recipe_request_from_dispatch(keyword, bbox, start_date, end_date, &p)?;
            execute_scientific_recipe_scoped(app_data_dir, &req, session_scope)
        }
        "gee_reproduce_script" => {
            let repro = if let Some(plan_val) = p.get("recipe_plan") {
                let plan: recipes::RecipeExecutionPlan =
                    serde_json::from_value(plan_val.clone())
                        .map_err(|e| format!("REPRODUCE_SCRIPT_INVALID_PLAN: {e}"))?;
                reproduce_script::render_reproducible_script_for_recipe(&plan)?
            } else if p.get("recipe_request").is_some() || p.get("recipe").is_some() {
                let req =
                    parse_recipe_request_from_dispatch(keyword, bbox, start_date, end_date, &p)?;
                let plan = recipes::plan_scientific_recipe(&req)?;
                reproduce_script::render_reproducible_script_for_recipe(&plan)?
            } else {
                let mut parsed: GeeCloudAnalyzeParams = serde_json::from_value(p.clone())
                    .map_err(|e| format!("REPRODUCE_SCRIPT_INVALID_PARAMS: {e}"))?;
                if parsed.asset_id.is_none() {
                    parsed.asset_id = keyword.map(str::to_owned);
                }
                if parsed.bbox.is_none() {
                    parsed.bbox = bbox;
                }
                if parsed.start_date.is_none() {
                    parsed.start_date = start_date.map(str::to_owned);
                }
                if parsed.end_date.is_none() {
                    parsed.end_date = end_date.map(str::to_owned);
                }
                reproduce_script::render_reproducible_script_for_analyze(&parsed)?
            };
            Ok(json!({
                "ok": true,
                "dataset": "gee_reproduce_script",
                "reproducible_script": repro.script,
                "reproducible_script_sha256": repro.script_sha256,
                "reproducible_script_filename": repro.suggested_filename,
                "line_count": repro.line_count,
                "summary": repro.summary,
                "zero_secret_verified": repro.zero_secret_verified,
            }))
        }
        "gee_restyle_layer" => {
            let art_id = p["artifact_id"]
                .as_str()
                .or(keyword)
                .ok_or_else(|| "GEE_ARTIFACT_ID_REQUIRED".to_owned())?;
            let vis_min = p.get("vis_min").and_then(Value::as_f64);
            let vis_max = p.get("vis_max").and_then(Value::as_f64);
            let palette: Option<Vec<String>> = p.get("palette").and_then(|v| {
                v.as_array().map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
            });
            execute_gee_restyle_layer(
                app_data_dir,
                session_scope,
                art_id,
                vis_min,
                vis_max,
                palette.as_deref(),
            )
        }
        "gee_probe_pixel" => {
            let art_id = p["artifact_id"]
                .as_str()
                .or(keyword)
                .ok_or_else(|| "GEE_ARTIFACT_ID_REQUIRED".to_owned())?;
            let lon = p
                .get("lon")
                .and_then(Value::as_f64)
                .ok_or_else(|| "GEE_INVALID_COORDS: 缺少有效的经度 lon".to_owned())?;
            let lat = p
                .get("lat")
                .and_then(Value::as_f64)
                .ok_or_else(|| "GEE_INVALID_COORDS: 缺少有效的纬度 lat".to_owned())?;
            execute_gee_probe_pixel(app_data_dir, session_scope, art_id, lon, lat)
        }
        "gee_script_env_status" => Ok(get_script_env_status(app_data_dir)),
        "gee_script_inspect" => {
            let script = p["script"]
                .as_str()
                .or(keyword)
                .ok_or_else(|| "GEE_SCRIPT_REQUIRED".to_owned())?;
            let rep = inspect_gee_python_script(app_data_dir, script);
            serde_json::to_value(rep).map_err(|e| format!("GEE_INSPECT_JSON_ERR: {e}"))
        }
        "gee_script_preview" => {
            let approval_id = p["approval_id"]
                .as_str()
                .or_else(|| p["approval_token"].as_str())
                .or(keyword)
                .unwrap_or("");
            preview_approved_gee_script(approval_id)
        }
        "gee_script_execute" => {
            let script = p["script"]
                .as_str()
                .ok_or_else(|| "GEE_SCRIPT_REQUIRED".to_owned())?;
            let approval_id = p["approval_id"]
                .as_str()
                .or_else(|| p["approval_token"].as_str())
                .unwrap_or("");
            let eff_bbox = p
                .get("bbox")
                .and_then(|v| serde_json::from_value::<[f64; 4]>(v.clone()).ok())
                .or(bbox)
                .unwrap_or([117.20, 31.78, 117.34, 31.89]);
            let proxy = detect_effective_proxy_url(app_data_dir);
            let client = build_gee_http_client(app_data_dir, 30)?;
            let (project_id, access_token) = resolve_gee_access_token(app_data_dir, &client, None)?;
            let raw_res = execute_approved_gee_script(
                app_data_dir,
                approval_id,
                script,
                &project_id,
                &access_token,
                eff_bbox,
                proxy.as_deref(),
            )?;
            flush_pending_profiles(app_data_dir, &client, &project_id, &access_token);

            // Register artifact when preview PNG, direct XYZ tile template, or bounded vector GeoJSON is produced.
            let mut out = raw_res;
            let script_tile_url = out
                .get("tile_url_template")
                .and_then(Value::as_str)
                .and_then(script_runner::validate_gee_tile_url_template);
            let script_vector_gj = out
                .get("vector_geojson")
                .and_then(script_runner::validate_bounded_vector_geojson);
            let preview_data_url = out["preview_png_path"]
                .as_str()
                .and_then(|png_path_str| fs::read(png_path_str).ok())
                .map(|bytes| format!("data:image/png;base64,{}", B64_STD.encode(&bytes)));
            if preview_data_url.is_some() || script_tile_url.is_some() || script_vector_gj.is_some()
            {
                let art_id = new_artifact_id("script");
                store_artifact_for_scope(
                    app_data_dir,
                    session_scope,
                    GeeArtifactRecord {
                        artifact_id: art_id.clone(),
                        title: "GEE 结果图层".to_owned(),
                        dataset_id: "CUSTOM_EE_SCRIPT".to_owned(),
                        operation: "script_execute".to_owned(),
                        bbox: eff_bbox,
                        start_date: None,
                        end_date: None,
                        preview_data_url: preview_data_url.clone(),
                        before_preview_data_url: None,
                        after_preview_data_url: None,
                        tile_url_template: script_tile_url.clone(),
                        before_tile_url_template: None,
                        after_tile_url_template: None,
                        output_path: None,
                        size_bytes: None,
                        vis_min: 0.0,
                        vis_max: 1.0,
                        palette: Vec::new(),
                        unit: "".to_owned(),
                        stats: out["result"].clone(),
                        data_layer_record: None,
                        reproducible_script: None,
                        reproducible_script_sha256: None,
                        healing_log: serde_json::from_value(out["healing_log"].clone())
                            .unwrap_or_default(),
                        estimated_eecu_seconds: None,
                        expression_dag: None,
                        qa_mask_method: None,
                        scale_m: None,
                        vector_geojson: script_vector_gj.clone(),
                        created_at: now_epoch_secs(),
                    },
                );
                out["artifact_id"] = json!(art_id);
                if let Some(ref data_url) = preview_data_url {
                    out["preview_data_url"] = json!(data_url);
                }
            }
            Ok(out)
        }
        _ => Err(format!(
            "UNKNOWN_GEE_OPERATION: 未知的 GEE 操作 `{dataset}`"
        )),
    }
}

/// Sanitize a GEE tool result so it is 100% guaranteed to pass `insar_agent::run::safe_value`:
/// - Strips large base64 PNG strings (`preview_data_url`, `*_preview_data_url`), `{z}/{x}/{y}` templates,
///   and local filesystem paths (`output_path`, `preview_png_path`), preserving `artifact_id` + `file_name` + numeric `stats`!
/// - Replaces any standalone ` / ` or path-like slash in prose while keeping GEE dataset IDs (`COPERNICUS/S2_SR_HARMONIZED`).
pub fn sanitize_for_agent_trace(raw: &Value) -> Value {
    match raw {
        Value::Object(map) => {
            let mut clean = serde_json::Map::new();
            for (k, v) in map {
                let kl = k.to_ascii_lowercase();
                if matches!(
                    kl.as_str(),
                    "preview_data_url"
                        | "before_preview_data_url"
                        | "after_preview_data_url"
                        | "reproducible_script"
                        | "tile_url_template"
                        | "before_tile_url_template"
                        | "after_tile_url_template"
                        | "expression_dag"
                        | "vector_geojson"
                        | "output_path"
                        | "output_root"
                        | "preview_png_path"
                        | "asset_url"
                        | "stac_url"
                        | "client_email"
                        | "docs"
                        | "license_url"
                        | "url"
                ) || kl.contains("token")
                    || kl.contains("secret")
                    || kl.contains("password")
                    || kl.contains("credential")
                    || kl.contains("api_key")
                    || kl.contains("cookie")
                    || kl.contains("authorization")
                    || kl.contains("access_key")
                    || kl.contains("netrc")
                {
                    continue;
                }
                clean.insert(k.clone(), sanitize_for_agent_trace(v));
            }
            Value::Object(clean)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(sanitize_for_agent_trace).collect()),
        Value::String(s) => Value::String(sanitize_string_for_agent_trace(s)),
        _ => raw.clone(),
    }
}

fn sanitize_string_for_agent_trace(s: &str) -> String {
    let lower = s.to_ascii_lowercase();
    if (s.starts_with('/') && !s.starts_with("//") && s.len() > 1)
        || s.contains(":\\")
        || s.contains("\\\\")
        || lower.contains("file://")
        || lower.contains("gs://")
        || lower.contains("ee://")
        || lower.contains("ftp://")
        || lower.contains("%2f")
        || s.contains("/Users/")
        || s.contains("/home/")
        || s.contains("/var/")
        || lower.contains(".netrc")
    {
        return "[local]".to_owned();
    }
    if (lower.contains("http://") || lower.contains("https://"))
        && (s.contains('?') || s.contains('#') || s.contains('@'))
    {
        return "[redacted]".to_owned();
    }

    let normalized = s.replace(" / ", " · ");
    let chars: Vec<char> = normalized.chars().collect();
    let mut out = String::with_capacity(normalized.len() + 8);
    for (idx, &ch) in chars.iter().enumerate() {
        if ch != '/' {
            out.push(ch);
            continue;
        }
        let prev = idx.checked_sub(1).and_then(|i| chars.get(i)).copied();
        let next = chars.get(idx + 1).copied();
        let keep_slash = match (prev, next) {
            (Some(p), Some(n))
                if p.is_ascii() && n.is_ascii() && !p.is_whitespace() && !n.is_whitespace() =>
            {
                // Preserve pure ASCII GEE asset IDs (`COPERNICUS/S2_SR_HARMONIZED`,
                // `MODIS/061/MOD11A1`, `UCSB-CHG/CHIRPS/DAILY`) while replacing
                // punctuation-adjacent `/` before letters (`)/Terra`) that `unix_path_in` flags.
                p.is_ascii_alphanumeric() || matches!(p, '.' | ':' | '/') || !n.is_alphabetic()
            }
            _ => false,
        };
        if keep_slash {
            out.push('/');
        } else {
            out.push('·');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gee_cloud_suite::catalog::search_gee_catalog;

    fn build_synthetic_npy_v1(
        width: usize,
        height: usize,
        fields: &[(&str, &str)],
        vals: &[f32],
    ) -> Vec<u8> {
        let descr_items: Vec<String> = fields
            .iter()
            .map(|(n, dt)| format!("('{n}', '{dt}')"))
            .collect();
        let dict_str = format!(
            "{{'descr': [{}], 'fortran_order': False, 'shape': ({height}, {width}), }}",
            descr_items.join(", ")
        );
        let mut header_bytes = dict_str.into_bytes();
        // Pad so (10 + header_len) % 64 == 0, ending with '\n'
        while (10 + header_bytes.len() + 1) % 64 != 0 {
            header_bytes.push(b' ');
        }
        header_bytes.push(b'\n');
        let hlen = header_bytes.len() as u16;

        let mut buf = Vec::new();
        buf.extend_from_slice(b"\x93NUMPY\x01\x00");
        buf.extend_from_slice(&hlen.to_le_bytes());
        buf.extend_from_slice(&header_bytes);
        for &v in vals {
            buf.extend_from_slice(&v.to_le_bytes());
        }
        buf
    }

    #[test]
    fn unit_npy_decoder_and_geotiff_writer_preserve_exact_pixels_and_tags() {
        let pixels = vec![
            0.12_f32, 0.34, 0.56, 0.78, // row 0 (2 px * 2 bands)
            -0.25, 0.0, 0.91, -0.05, // row 1
        ];
        let npy = build_synthetic_npy_v1(2, 2, &[("NDVI", "<f4"), ("NDWI", "<f4")], &pixels);
        let decoded = decode_npy_tile(&npy).expect("decode synthetic 2x2x2 npy");
        assert_eq!(decoded.width, 2);
        assert_eq!(decoded.height, 2);
        assert_eq!(decoded.band_names, vec!["NDVI", "NDWI"]);
        assert_eq!(decoded.pixels.len(), 8);
        assert!((decoded.pixels[0] - 0.12).abs() < 1e-6);
        assert!((decoded.pixels[6] - 0.91).abs() < 1e-6);

        let tmp =
            std::env::temp_dir().join(format!("eostage-gee-geotiff-unit-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let tif_path = tmp.join("mosaic_test.tif");
        let bbox = [117.20, 31.80, 117.30, 31.90];
        let written = write_geotiff_f32_epsg4326(&tif_path, 2, 2, 2, bbox, &decoded.pixels)
            .expect("write float32 geotiff");
        assert!(written > 200);

        let raw = fs::read(&tif_path).unwrap();
        assert_eq!(&raw[0..4], b"II*\0");
        let entry_count = u16::from_le_bytes([raw[8], raw[9]]) as usize;
        assert_eq!(entry_count, 15);
        // Verify strictly ascending TIFF tag IDs (required by TIFF 6.0 / GDAL)
        let mut prev_tag = 0u16;
        for i in 0..entry_count {
            let off = 10 + i * 12;
            let tag = u16::from_le_bytes([raw[off], raw[off + 1]]);
            assert!(
                tag > prev_tag,
                "tags must be strictly ascending: {tag} <= {prev_tag}"
            );
            prev_tag = tag;
        }
        assert_eq!(prev_tag, 42113); // GDAL_NODATA

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn unit_quota_guardrail_and_bilingual_catalog_and_script_security_gate() {
        // 1. Small AOI at 10m -> <= 9 chunks -> auto-approved
        let small = plan_chunk_grid([117.25, 31.82, 117.28, 31.85], 10.0, 1, false, false).unwrap();
        assert!(!small.quota_confirm_required);
        assert!(small.total_chunks <= 9);

        // 2. Large AOI at 10m -> > 9 chunks -> requires user resolution/quota choice (never silent downsample!)
        let large = plan_chunk_grid([117.0, 31.5, 117.8, 32.2], 10.0, 3, false, false).unwrap();
        assert!(large.quota_confirm_required);
        assert_eq!(large.effective_scale_m, 10.0);
        assert!(large.suggested_preview_scale_m > 10.0);

        // 3. Bilingual catalog search
        let tmp = std::env::temp_dir().join(format!("eostage-gee-cat-unit-{}", std::process::id()));
        let _ = fs::create_dir_all(&tmp);
        let s2_hits = search_gee_catalog(&tmp, None, "哨兵2 地表反射率", true, 10, false);
        assert!(s2_hits["count"].as_u64().unwrap() >= 1);
        assert_eq!(s2_hits["items"][0]["id"], "COPERNICUS/S2_SR_HARMONIZED");

        let night_hits = search_gee_catalog(&tmp, None, "夜间灯光", true, 10, false);
        assert!(night_hits["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|it| it["id"] == "NOAA/VIIRS/DNB/MONTHLY_V1/VCMSLCFG"));

        // 4. Script security gate blocks subprocess/socket & flags unscaled Landsat C2 L2
        let bad = inspect_gee_python_script(&tmp, "import subprocess\nsubprocess.run(['ls'])");
        assert!(bad.blocked);
        assert!(bad.approval_id.is_none());

        let warn_rep = inspect_gee_python_script(
            &tmp,
            "col = ee.ImageCollection('LANDSAT/LC08/C02/T1_L2')\nimg = col.first().select('SR_B4')\nRESULT = img.reduceRegion(ee.Reducer.mean(), AOI)",
        );
        assert!(!warn_rep.blocked);
        assert!(warn_rep.approval_id.is_some());
        assert!(warn_rep.scientific_warnings.len() >= 2);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn unit_change_detect_dates_and_time_series_step_days_resolution() {
        // 1. Agent schema pattern: `start_date`/`end_date` + `after_start_date`/`after_end_date` (without `before_start_date`)
        let p_agent = GeeCloudAnalyzeParams {
            start_date: Some("2020-06-01".into()),
            end_date: Some("2020-09-01".into()),
            after_start_date: Some("2025-06-01".into()),
            after_end_date: Some("2025-09-01".into()),
            ..Default::default()
        };
        let (bs, be, as_, ae) = resolve_change_detect_dates(&p_agent);
        assert_eq!(bs, "2020-06-01");
        assert_eq!(be, "2020-09-01");
        assert_eq!(as_, "2025-06-01");
        assert_eq!(ae, "2025-09-01");

        // 2. Explicit `before_start_date`/`before_end_date` + `after_start_date`/`after_end_date`
        let p_explicit = GeeCloudAnalyzeParams {
            before_start_date: Some("2019-05-01".into()),
            before_end_date: Some("2019-08-31".into()),
            after_start_date: Some("2024-05-01".into()),
            after_end_date: Some("2024-08-31".into()),
            ..Default::default()
        };
        assert_eq!(
            resolve_change_detect_dates(&p_explicit),
            (
                "2019-05-01".into(),
                "2019-08-31".into(),
                "2024-05-01".into(),
                "2024-08-31".into()
            )
        );

        // 3. `time_series` `step_days` calculation & 2..=24 clamping
        let d0 = chrono::NaiveDate::from_ymd_opt(2025, 1, 1).unwrap();
        let d90 = chrono::NaiveDate::from_ymd_opt(2025, 4, 1).unwrap(); // 90 days
        assert_eq!(resolve_time_series_steps(d0, d90, Some(30), None), 3);
        assert_eq!(resolve_time_series_steps(d0, d90, Some(120), None), 2); // clamped min 2
        assert_eq!(resolve_time_series_steps(d0, d90, Some(2), None), 24); // 45 -> clamped max 24
        assert_eq!(resolve_time_series_steps(d0, d90, None, Some(8)), 8);
        assert_eq!(resolve_time_series_steps(d0, d90, None, None), 6);
    }

    #[test]
    fn unit_sanitize_for_agent_trace_handles_chinese_slashes_and_passes_safe_value() {
        let raw = json!({
            "ok": true,
            "asset_id": "COPERNICUS/S2_SR_HARMONIZED",
            "community_id": "projects/sat-io/open-datasets/FABDEM",
            "modis_title": "MODIS 全球逐日 1公里地表温度 (LST 白天/夜间)",
            "era5_title": "ECMWF ERA5-Land 全球逐日陆面气象再分析 (气温/降水/土壤湿度)",
            "mixed_prose": "对比 白天/Night 与 Day/夜间 以及 (SAR)/InSAR 指标",
            "local_leak": "/tmp/should_never_leak.tif",
        });
        let sanitized = sanitize_for_agent_trace(&raw);
        insar_agent::run::safe_value(&sanitized)
            .expect("sanitized JSON with Chinese-adjacent slashes must pass safe_value");
        assert_eq!(sanitized["asset_id"], "COPERNICUS/S2_SR_HARMONIZED");
        assert_eq!(
            sanitized["community_id"],
            "projects/sat-io/open-datasets/FABDEM"
        );
        assert_eq!(
            sanitized["modis_title"],
            "MODIS 全球逐日 1公里地表温度 (LST 白天·夜间)"
        );
        assert_eq!(
            sanitized["era5_title"],
            "ECMWF ERA5-Land 全球逐日陆面气象再分析 (气温·降水·土壤湿度)"
        );
        assert_eq!(sanitized["local_leak"], "[local]");

        // Verify every single built-in curated catalog item passes `safe_value` after projection
        let tmp = std::env::temp_dir().join(format!("eostage-gee-safe-cat-{}", std::process::id()));
        let _ = fs::create_dir_all(&tmp);
        let all_cat = search_gee_catalog(&tmp, None, "", true, 100, false);
        let safe_cat = sanitize_for_agent_trace(&all_cat);
        insar_agent::run::safe_value(&safe_cat).expect("all curated catalog items pass safe_value");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn unit_chunked_download_above_64_chunks_returns_explicit_error_and_mid_range_prompts() {
        let tmp = std::env::temp_dir().join(format!("eostage-gee-dl-guard-{}", std::process::id()));
        let _ = fs::create_dir_all(&tmp);

        // 9 < raw_total <= 64 -> honest quota confirmation prompt
        let mid_res = execute_gee_chunked_download(
            &tmp,
            &GeeChunkedDownloadParams {
                asset_id: Some("COPERNICUS/S2_SR_HARMONIZED".into()),
                bbox: Some([117.10, 31.70, 117.31, 31.90]),
                scale_m: Some(10.0),
                confirm_full_resolution: false,
                use_preview_scale: false,
                ..Default::default()
            },
        )
        .expect("10..=64 chunks returns quota_confirm_required");
        assert_eq!(mid_res["quota_confirm_required"], true);
        assert!(mid_res["message_zh"].as_str().unwrap().contains("64 块"));

        // raw_total > 64 without use_preview_scale -> explicit error (both confirm=false and confirm=true)
        for confirm in [false, true] {
            let err = execute_gee_chunked_download(
                &tmp,
                &GeeChunkedDownloadParams {
                    asset_id: Some("COPERNICUS/S2_SR_HARMONIZED".into()),
                    bbox: Some([117.0, 31.5, 117.8, 32.2]),
                    scale_m: Some(10.0),
                    confirm_full_resolution: confirm,
                    use_preview_scale: false,
                    ..Default::default()
                },
            )
            .expect_err(">64 chunks without use_preview_scale must error explicitly");
            assert!(
                err.contains("GEE_AOI_TOO_LARGE_FOR_SINGLE_DOWNLOAD"),
                "{err}"
            );
            assert!(err.contains("use_preview_scale: true"), "{err}");
        }

        // Unconfigured `gee_quota_status` route returns honest unconfigured payload and passes `safe_value` verbatim
        let unconf_quota = dispatch_gee_geodata_query(
            &tmp,
            "gee_quota_status",
            None,
            None,
            None,
            None,
            None,
            Some(&json!({"refresh": true})),
        )
        .expect("unconfigured gee_quota_status");
        assert_eq!(unconf_quota["ok"], true);
        assert_eq!(unconf_quota["configured"], false);
        assert_eq!(unconf_quota["account_tier"], "unconfigured");
        assert_eq!(unconf_quota["cloud_monitoring"]["unlocked"], false);
        assert_eq!(unconf_quota["cloud_monitoring"]["reason"], "unconfigured");
        let sanitized_unconf = sanitize_for_agent_trace(&unconf_quota);
        assert_eq!(sanitized_unconf, unconf_quota);
        assert_eq!(
            insar_agent::run::safe_value(&unconf_quota).expect("unconfigured quota safe_value"),
            unconf_quota
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn unit_non_json_429_and_transient_502_retry_and_direct_proxy_policy() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let tmp = std::env::temp_dir().join(format!(
            "eostage-gee-http-resilience-{}-{}",
            std::process::id(),
            now_epoch_secs()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        // 1. Per-channel proxy policy resolution (`direct` / `system` / `manual`)
        // Global direct with default GEE override (`system`) does not force direct unless overridden.
        fs::write(
            tmp.join("network-settings.json"),
            r#"{"global_mode":"direct","https_proxy":"http://127.0.0.1:9999","source_overrides":{"gee":"direct"}}"#,
        )
        .unwrap();
        assert_eq!(resolve_effective_gee_proxy(&tmp), EffectiveGeeProxy::Direct);
        assert_eq!(detect_effective_proxy_url(&tmp), None);

        // Even with global_mode=direct, explicit `source_overrides.gee="manual"` uses `proxy_url`.
        fs::write(
            tmp.join("network-settings.json"),
            r#"{"global_mode":"direct","proxy_url":"127.0.0.1:7897","source_overrides":{"gee":"manual"}}"#,
        )
        .unwrap();
        assert_eq!(
            resolve_effective_gee_proxy(&tmp),
            EffectiveGeeProxy::ProxyUrl("http://127.0.0.1:7897".to_owned())
        );

        fs::write(
            tmp.join("network-settings.json"),
            r#"{"mode":"manual","https_proxy":"127.0.0.1:7890","source_overrides":{"gee":"follow_global"}}"#,
        )
        .unwrap();
        assert_eq!(
            resolve_effective_gee_proxy(&tmp),
            EffectiveGeeProxy::ProxyUrl("http://127.0.0.1:7890".to_owned())
        );

        // Verify legacy `ApplicationNetworkSettings` schema (`proxy_enabled=true` + `proxy_url`)
        fs::write(
            tmp.join("network-settings.json"),
            r#"{"proxy_enabled":true,"proxy_url":"http://127.0.0.1:17890","source_overrides":{"gee":"follow_global"}}"#,
        )
        .unwrap();
        assert_eq!(
            resolve_effective_gee_proxy(&tmp),
            EffectiveGeeProxy::ProxyUrl("http://127.0.0.1:17890".to_owned())
        );
        assert_eq!(
            detect_effective_proxy_url(&tmp).as_deref(),
            Some("http://127.0.0.1:17890")
        );

        // Reset GEE channel to explicit `direct` so loopback HTTP server tests bypass any host proxy deterministically
        fs::write(
            tmp.join("network-settings.json"),
            r#"{"global_mode":"direct","source_overrides":{"gee":"direct"}}"#,
        )
        .unwrap();
        let client = build_gee_http_client(&tmp, 10).expect("direct client builds");

        // 2. Non-JSON HTML `HTTP 429` MUST record `parallelism_restricted = true` & `http_requests = 1`
        let listener_429 = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr_429 = listener_429.local_addr().unwrap();
        let srv_429 = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener_429.accept() {
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                let body = "<html><body>429 Too Many Requests</body></html>";
                let resp = format!(
                    "HTTP/1.1 429 Too Many Requests\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        let mut tracker_429 = GeeCallTracker::new();
        let err_429 = gee_post_json(
            &client,
            "proj-demo",
            "tok-demo",
            &format!("http://{addr_429}/v1/projects/proj-demo/value:compute"),
            &json!({"expression": {}}),
            &mut tracker_429,
        )
        .expect_err("non-JSON 429 must fail with GEE_API_ERROR");
        assert!(err_429.contains("GEE_API_ERROR (HTTP 429)"), "{err_429}");
        assert_eq!(tracker_429.http_requests, 1);
        assert_eq!(tracker_429.saw_rate_limit_or_restriction, Some(true));
        finalize_gee_tracker(&tmp, None, GeeLedgerOpKind::AnalysisRun, false, tracker_429);
        let unconf_after_429 = dispatch_gee_geodata_query(
            &tmp,
            "gee_quota_status",
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(unconf_after_429["parallelism_restricted"], true);
        assert_eq!(unconf_after_429["local_ledger"]["total_requests"], 1);
        let _ = srv_429.join();

        // 3. Transient non-JSON `HTTP 502` followed by `HTTP 200` automatically retries & succeeds
        let listener_502 = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr_502 = listener_502.local_addr().unwrap();
        let srv_502 = std::thread::spawn(move || {
            for idx in 0..2 {
                if let Ok((mut stream, _)) = listener_502.accept() {
                    let mut buf = [0u8; 4096];
                    let _ = stream.read(&mut buf);
                    if idx == 0 {
                        let body = "Bad Gateway";
                        let resp = format!(
                            "HTTP/1.1 502 Bad Gateway\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = stream.write_all(resp.as_bytes());
                    } else {
                        let body = r#"{"result":42}"#;
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = stream.write_all(resp.as_bytes());
                    }
                }
            }
        });

        let mut tracker_502 = GeeCallTracker::new();
        let ok_after_502 = gee_post_json(
            &client,
            "proj-demo",
            "tok-demo",
            &format!("http://{addr_502}/v1/projects/proj-demo/value:compute"),
            &json!({"expression": {}}),
            &mut tracker_502,
        )
        .expect("transient 502 recovers on retry");
        assert_eq!(ok_after_502["result"], 42);
        assert_eq!(tracker_502.http_requests, 2);
        let _ = srv_502.join();

        let _ = fs::remove_dir_all(&tmp);
    }

    struct TempDirGuard(PathBuf);
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    #[ignore = "requires EOSTAGE_GEE_LIVE_APP_DATA_DIR"]
    fn live_gee_cloud_suite_end_to_end_if_vault_present() {
        let raw_vault_dir = std::env::var("EOSTAGE_GEE_LIVE_APP_DATA_DIR")
            .expect("EOSTAGE_GEE_LIVE_APP_DATA_DIR must be set to run ignored live GEE E2E test");
        let src_app_dir = PathBuf::from(raw_vault_dir.trim());
        let src_vault = src_app_dir.join("credentials-vault.v1.json");
        assert!(
            src_vault.is_file(),
            "credentials-vault.v1.json not found in EOSTAGE_GEE_LIVE_APP_DATA_DIR"
        );

        let tmp_out = std::env::temp_dir().join(format!(
            "eostage-gee-live-e2e-{}-{}",
            std::process::id(),
            now_epoch_secs()
        ));
        let _ = fs::remove_dir_all(&tmp_out);
        fs::create_dir_all(&tmp_out).unwrap();
        let _cleanup_guard = TempDirGuard(tmp_out.clone());

        // Decrypt source vault (if AES-256-GCM encrypted) and materialize into
        // the isolated RAII temp dir so it decrypts/reads independently of the source path.
        let decrypted_vault = insar_download::read_local_vault_map_readonly(&src_vault)
            .expect("read source vault")
            .expect("source vault non-empty");
        let dst_vault = tmp_out.join("credentials-vault.v1.json");
        let serialized_vault = serde_json::to_vec_pretty(&decrypted_vault).unwrap();
        #[cfg(unix)]
        {
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;
            let mut file = fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&dst_vault)
                .unwrap();
            file.write_all(&serialized_vault).unwrap();
        }
        #[cfg(not(unix))]
        {
            fs::write(&dst_vault, &serialized_vault).unwrap();
        }
        let mat = load_saved_gee_credentials(&tmp_out)
            .expect("parse live GEE credentials")
            .expect("live GEE credentials present");
        assert!(!mat.project_id.trim().is_empty());

        // 1. Live Verify
        let ver = verify_gee_account(&tmp_out, None, None).expect("live GEE verify");
        assert_eq!(ver["verified"], true);

        // 2. Live Pre-Flight Availability Check (Hefei Chaohu Lake north shore)
        let hefei_bbox = [117.26, 31.81, 117.31, 31.85];
        let avail = check_gee_availability(
            &tmp_out,
            "COPERNICUS/S2_SR_HARMONIZED",
            hefei_bbox,
            Some("2025-05-01"),
            Some("2025-09-30"),
            Some(30.0),
            Some(10.0),
        )
        .expect("live GEE check_availability");
        assert!(avail["total_scenes"].as_u64().unwrap() > 0);
        assert!(avail["cloud_filtered_scenes"].as_u64().unwrap() > 0);

        // 3. Live Cloud NDVI + Threshold Area (NDVI > 0.3 in km²) + PNG Preview + XYZ Map Tiles
        let ndvi_res = execute_gee_cloud_analyze(
            &tmp_out,
            &GeeCloudAnalyzeParams {
                asset_id: Some("COPERNICUS/S2_SR_HARMONIZED".into()),
                operation: Some("index".into()),
                index_name: Some("NDVI".into()),
                reducer: Some("median".into()),
                bbox: Some(hefei_bbox),
                start_date: Some("2025-05-01".into()),
                end_date: Some("2025-09-30".into()),
                max_cloud: Some(30.0),
                scale_m: Some(20.0),
                threshold: Some(0.3),
                threshold_op: Some("gt".into()),
                ..Default::default()
            },
        )
        .expect("live GEE cloud NDVI + area");
        assert_eq!(ndvi_res["ok"], true);
        assert!(ndvi_res["stats"]["mean"].as_f64().is_some());
        assert!(ndvi_res["stats"]["threshold_area_km2"].as_f64().unwrap() >= 0.0);
        assert!(ndvi_res["preview_data_url"]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,"));
        assert!(ndvi_res["tile_url_template"]
            .as_str()
            .unwrap()
            .contains("/tiles/{z}/{x}/{y}"));

        // Verify Agent-safe projection passes `insar_agent::run::safe_value`!
        let agent_safe = sanitize_for_agent_trace(&ndvi_res);
        assert!(insar_agent::run::safe_value(&agent_safe).is_ok());

        // 3b. Live Time Series with `step_days` + stored artifact!
        let ts_res = execute_gee_cloud_analyze(
            &tmp_out,
            &GeeCloudAnalyzeParams {
                asset_id: Some("COPERNICUS/S2_SR_HARMONIZED".into()),
                operation: Some("time_series".into()),
                index_name: Some("NDVI".into()),
                reducer: Some("median".into()),
                bbox: Some(hefei_bbox),
                start_date: Some("2025-05-01".into()),
                end_date: Some("2025-09-01".into()),
                max_cloud: Some(30.0),
                scale_m: Some(30.0),
                step_days: Some(65),
                ..Default::default()
            },
        )
        .expect("live GEE time_series");
        assert_eq!(ts_res["ok"], true);
        assert!(ts_res["artifact_id"]
            .as_str()
            .unwrap()
            .starts_with("gee-art-"));
        assert_eq!(ts_res["series"].as_array().unwrap().len(), 2);
        let ts_safe = sanitize_for_agent_trace(&ts_res);
        assert!(insar_agent::run::safe_value(&ts_safe).is_ok());

        // 4. Live Multi-Chunk (2x1 or 2x2) Grid Download + Local Seamless GeoTIFF Stitching!
        // At 10m over 0.06° x 0.055° (~5.7km x 6.1km -> ~570x612 px -> 2x2 = 4 chunks!)
        let multi_bbox = [117.25, 31.80, 117.31, 31.855];
        let dl_tif = tmp_out.join("hefei_ndvi_10m_stitched.tif");
        let dl_res = execute_gee_chunked_download(
            &tmp_out,
            &GeeChunkedDownloadParams {
                asset_id: Some("COPERNICUS/S2_SR_HARMONIZED".into()),
                index_name: Some("NDVI".into()),
                reducer: Some("median".into()),
                bbox: Some(multi_bbox),
                start_date: Some("2025-05-01".into()),
                end_date: Some("2025-09-30".into()),
                max_cloud: Some(30.0),
                scale_m: Some(10.0),
                output_path: Some(dl_tif.to_string_lossy().to_string()),
                confirm_full_resolution: false,
                use_preview_scale: false,
                bands: None,
                ..Default::default()
            },
        )
        .expect("live 2x2 chunked GEE GeoTIFF download");
        assert_eq!(dl_res["ok"], true);
        assert_eq!(dl_res["quota_confirm_required"], false);
        assert!(dl_res["chunks_stitched"].as_u64().unwrap() >= 2);
        assert!(dl_tif.is_file());
        assert!(dl_res["bytes_written"].as_u64().unwrap() > 500_000);

        // 5. Live Account Tier + Consumer Quota Cap + Per-Request EECU Profiling Ledger!
        let quota_res = dispatch_gee_geodata_query(
            &tmp_out,
            "gee_quota_status",
            None,
            None,
            None,
            None,
            None,
            Some(&json!({"refresh": true})),
        )
        .expect("live GEE quota status");
        assert_eq!(quota_res["ok"], true);
        assert_eq!(quota_res["configured"], true);
        assert_eq!(quota_res["project_id"], mat.project_id);
        assert_eq!(
            quota_res["registration_state"],
            "REGISTERED_NOT_COMMERCIALLY"
        );
        assert_eq!(quota_res["account_tier"], "noncommercial_community");
        assert_eq!(quota_res["account_tier_label"], "非商业科研档 (Community)");
        assert_eq!(quota_res["monthly_limit_eecu_seconds"], 540_000.0);
        assert_eq!(quota_res["monthly_limit_eecu_hours"], 150.0);
        assert!(quota_res["daily_limit_eecu_seconds"].is_null());
        assert_eq!(quota_res["read_requests_per_minute"], 6000);

        // Verify local monthly compute ledger recorded real requests + real Google EECU-seconds!
        let ledger = &quota_res["local_ledger"];
        assert!(ledger["total_requests"].as_u64().unwrap() >= 8);
        assert!(ledger["analysis_runs"].as_u64().unwrap() >= 2);
        assert!(ledger["chunk_downloads"].as_u64().unwrap() >= 1);
        assert_eq!(ledger["has_eecu_profile"], true);
        assert!(
            ledger["profiled_eecu_seconds"].as_f64().unwrap() > 0.0,
            "expected positive profiled_eecu_seconds from Profile.getProfiles, got {ledger}"
        );
        assert!(ledger["total_wall_seconds"].as_f64().unwrap() > 0.0);
        assert!(tmp_out.join("gee_usage_ledger.v1.json").is_file());

        // Verify ledger file contains zero secrets and zero project IDs
        let ledger_disk_str = fs::read_to_string(tmp_out.join("gee_usage_ledger.v1.json")).unwrap();
        assert!(!ledger_disk_str.contains(&mat.project_id));
        assert!(!ledger_disk_str.contains("private_key"));

        // Verify Agent trace projection preserves `gee_quota_status` verbatim and passes `safe_value`!
        let quota_safe = sanitize_for_agent_trace(&quota_res);
        assert_eq!(quota_safe, quota_res);
        assert_eq!(
            insar_agent::run::safe_value(&quota_safe).expect("live quota safe_value"),
            quota_res
        );
    }

    #[test]
    fn unit_planar_non_geodesic_rectangle_and_epsg3857_compute_pixels_grid() {
        // Wide Tibetan longitude span where geodesic rectangles noticeably bow convexly/concavely
        let tibet_bbox = [80.0, 28.0, 98.0, 36.0];
        let mut eb = ExprBuilder::new();
        let rect_node = eb.rectangle(tibet_bbox);
        let expr = eb.build(&rect_node);

        let root_id = expr["result"].as_str().unwrap();
        let rect_fn = &expr["values"][root_id]["functionInvocationValue"];
        assert_eq!(rect_fn["functionName"], "GeometryConstructors.Rectangle");

        let geo_ref = rect_fn["arguments"]["geodesic"]["valueReference"]
            .as_str()
            .unwrap();
        assert_eq!(
            expr["values"][geo_ref]["constantValue"],
            json!(false),
            "Rectangle geometry must explicitly set geodesic=false to prevent convex/concave E-W edge distortion"
        );

        let eo_ref = rect_fn["arguments"]["evenOdd"]["valueReference"]
            .as_str()
            .unwrap();
        assert_eq!(expr["values"][eo_ref]["constantValue"], json!(true));

        let crs_ref = rect_fn["arguments"]["crs"]["valueReference"]
            .as_str()
            .unwrap();
        assert_eq!(
            expr["values"][crs_ref]["functionInvocationValue"]["functionName"],
            "Projection"
        );
        let epsg_ref = expr["values"][crs_ref]["functionInvocationValue"]["arguments"]["crs"]
            ["valueReference"]
            .as_str()
            .unwrap();
        assert_eq!(
            expr["values"][epsg_ref]["constantValue"],
            json!("EPSG:4326")
        );

        // Verify computePixels PNG grid uses EPSG:3857 Web Mercator meters & affineTransform
        let palette = vec!["#000000".to_owned(), "#ffffff".to_owned()];
        let body = build_compute_pixels_png_body(&expr, tibet_bbox, -0.2, 0.85, &palette);
        assert_eq!(body["grid"]["crsCode"], json!("EPSG:3857"));
        let at = &body["grid"]["affineTransform"];
        let (xmin, _ymin) = lon_lat_to_epsg3857(80.0, 28.0);
        let (xmax, ymax) = lon_lat_to_epsg3857(98.0, 36.0);
        assert!((at["translateX"].as_f64().unwrap() - xmin).abs() < 1e-3);
        assert!((at["translateY"].as_f64().unwrap() - ymax).abs() < 1e-3);
        let w = body["grid"]["dimensions"]["width"].as_f64().unwrap();
        let h = body["grid"]["dimensions"]["height"].as_f64().unwrap();
        assert!(at["scaleX"].as_f64().unwrap() > 0.0);
        assert!(at["scaleY"].as_f64().unwrap() < 0.0);
        assert!(
            (at["translateX"].as_f64().unwrap() + w * at["scaleX"].as_f64().unwrap() - xmax).abs()
                < 1e-3
        );
        let (_, ymin) = lon_lat_to_epsg3857(80.0, 28.0);
        assert!(
            (at["translateY"].as_f64().unwrap() + h * at["scaleY"].as_f64().unwrap() - ymin).abs()
                < 1e-3
        );
    }

    #[test]
    fn unit_prepare_composite_vis_node_handles_2_band_sar_and_unknown_bands() {
        // Case A: Sentinel-1 GRD 2-band -> expands to 3-band false-color RGB (no palette)
        let mut eb2 = ExprBuilder::new();
        let src2 = eb2.constant(json!(1));
        let (node2, stat2, pal2) =
            prepare_composite_vis_node(&mut eb2, &src2, &["VV".into(), "VH".into()]);
        assert_eq!(stat2.as_deref(), Some("vis_r"));
        assert!(pal2.is_empty());
        let expr2 = eb2.build(&node2);
        let fn2 = &expr2["values"][node2]["functionInvocationValue"];
        assert_eq!(fn2["functionName"], "Image.select");
        let sel_ref = fn2["arguments"]["bandSelectors"]["valueReference"]
            .as_str()
            .unwrap();
        assert_eq!(
            expr2["values"][sel_ref]["constantValue"],
            json!(["VV", "VH", "VV"])
        );

        // Case B: Unknown dataset (0 known bands) -> selects index 0 renamed to BAND0 with palette
        let mut eb0 = ExprBuilder::new();
        let src0 = eb0.constant(json!(1));
        let (node0, stat0, pal0) = prepare_composite_vis_node(&mut eb0, &src0, &[]);
        assert_eq!(stat0.as_deref(), Some("BAND0"));
        assert!(!pal0.is_empty());
        let expr0 = eb0.build(&node0);
        let fn0 = &expr0["values"][node0]["functionInvocationValue"];
        assert_eq!(fn0["functionName"], "Image.select");
        let sel0_ref = fn0["arguments"]["bandSelectors"]["valueReference"]
            .as_str()
            .unwrap();
        assert_eq!(expr0["values"][sel0_ref]["constantValue"], json!([0]));
    }

    #[test]
    fn unit_static_dem_and_timeless_assets_skip_date_and_cloud_filters() {
        let cop_dem = lookup_dataset_profile("COPERNICUS/DEM/GLO30");
        let fabdem = lookup_dataset_profile("projects/sat-io/open-datasets/FABDEM");
        let s2 = lookup_dataset_profile("COPERNICUS/S2_SR_HARMONIZED");

        assert!(is_static_dem_or_timeless_asset(
            "COPERNICUS/DEM/GLO30",
            cop_dem.as_ref()
        ));
        assert!(is_static_dem_or_timeless_asset(
            "projects/sat-io/open-datasets/FABDEM",
            fabdem.as_ref()
        ));
        assert!(is_static_dem_or_timeless_asset("USGS/SRTMGL1_003", None));
        assert!(is_static_dem_or_timeless_asset("ESA/WorldCover/v200", None));
        assert!(!is_static_dem_or_timeless_asset(
            "COPERNICUS/S2_SR_HARMONIZED",
            s2.as_ref()
        ));

        // When timeless helper disables date/cloud args, filtered_collection emits NO Filter.dateRangeContains
        let mut eb_dem = ExprBuilder::new();
        let geom_dem = eb_dem.rectangle([117.2, 31.8, 117.3, 31.9]);
        let col_dem =
            eb_dem.filtered_collection("COPERNICUS/DEM/GLO30", &geom_dem, None, None, None, None);
        let built_dem = serde_json::to_string(&eb_dem.build(&col_dem)).unwrap();
        assert!(
            !built_dem.contains("Filter.dateRangeContains"),
            "Static DEM should not apply Filter.dateRangeContains: {built_dem}"
        );
        assert!(built_dem.contains("Filter.intersects"));

        // Non-timeless optical collection keeps Filter.dateRangeContains and Filter.lessThan
        let mut eb_s2 = ExprBuilder::new();
        let geom_s2 = eb_s2.rectangle([117.2, 31.8, 117.3, 31.9]);
        let col_s2 = eb_s2.filtered_collection(
            "COPERNICUS/S2_SR_HARMONIZED",
            &geom_s2,
            Some("2025-04-01"),
            Some("2025-06-30"),
            Some("CLOUDY_PIXEL_PERCENTAGE"),
            Some(30.0),
        );
        let built_s2 = serde_json::to_string(&eb_s2.build(&col_s2)).unwrap();
        assert!(built_s2.contains("Filter.dateRangeContains"));
        assert!(built_s2.contains("Filter.lessThan"));
    }

    #[test]
    fn test_build_collection_scenes_expr_uses_limit_and_aggregate_array() {
        let expr = build_collection_scenes_expr(
            "COPERNICUS/S2_SR_HARMONIZED",
            [117.2, 31.8, 117.3, 31.9],
            Some("2025-05-01"),
            Some("2025-09-30"),
            Some("CLOUDY_PIXEL_PERCENTAGE"),
            Some(25.0),
            None,
            None,
        );
        let serialized = serde_json::to_string(&expr).unwrap();
        assert!(serialized.contains("\"Collection.limit\""));
        assert!(serialized.contains("\"AggregateFeatureCollection.array\""));
        assert!(serialized.contains("\"dictionaryValue\""));
        assert!(serialized.contains("\"system:index\""));
        assert!(serialized.contains("\"system:time_start\""));
        assert!(serialized.contains("\"CLOUDY_PIXEL_PERCENTAGE\""));

        let expr_s1 = build_collection_scenes_expr(
            "COPERNICUS/S1_GRD",
            [116.68, 30.95, 117.97, 32.54],
            Some("2026-06-01"),
            Some("2026-11-16"),
            None,
            None,
            None,
            None,
        );
        let values = expr_s1["values"].as_object().unwrap();
        let limit_node = values
            .values()
            .find(|node| node["functionInvocationValue"]["functionName"] == "Collection.limit")
            .expect("Collection.limit node present");
        let limit_args = limit_node["functionInvocationValue"]["arguments"]
            .as_object()
            .unwrap();
        let mut arg_names: Vec<&str> = limit_args.keys().map(String::as_str).collect();
        arg_names.sort_unstable();
        assert_eq!(arg_names, vec!["ascending", "collection", "key", "limit"]);
        assert!(!limit_args.contains_key("max"));
        assert!(!limit_args.contains_key("property"));
    }

    #[test]
    fn unit_gem15_static_collection_catalog_and_dag_skips_date_filter() {
        let profile =
            lookup_dataset_profile("projects/climate-and-sustainability/assets/gem-15_v1")
                .expect("GEM-15 curated profile must exist in GEE Cloud Suite catalog");
        assert_eq!(profile.native_scale_m, 15.0);
        assert_eq!(profile.asset_type, "image_collection");
        assert_eq!(profile.default_bands, vec!["dtm", "dsm"]);

        let mut eb = ExprBuilder::new();
        let geom = eb.rectangle([-122.44, 37.75, -122.42, 37.77]);
        let col = eb.filtered_collection(
            &profile.id,
            &geom,
            Some("2026-01-01"),
            Some("2026-11-15"),
            profile.cloud_property.as_deref(),
            None,
        );
        let root = eb.composite_and_select_bands(&col, "mosaic", &["dtm".into()]);
        let dag = eb.build(&root);
        let dag_str = dag.to_string();
        assert!(
            dag_str.contains("Filter.intersects"),
            "spatial filter must remain present"
        );
        assert!(
            !dag_str.contains("Filter.dateRangeContains"),
            "static GEM-15 collection must skip temporal date filter: {dag_str}"
        );
    }

    #[test]
    fn unit_bbox_intersects_and_known_spatial_bounds_clcd() {
        assert!(bbox_intersects(
            [117.2, 31.8, 117.3, 31.9],
            [73.0, 18.0, 136.0, 54.0]
        ));
        assert!(!bbox_intersects(
            [-122.5, 37.7, -122.3, 37.8],
            [73.0, 18.0, 136.0, 54.0]
        ));
        let clcd_bounds = known_asset_spatial_bounds("projects/sat-io/open-datasets/CLCD")
            .expect("CLCD must have mainland China bounds");
        assert!(!bbox_intersects([-122.5, 37.7, -122.3, 37.8], clcd_bounds));
        assert!(bbox_intersects([117.2, 31.8, 117.3, 31.9], clcd_bounds));
    }

    #[test]
    fn unit_sar_collection_filter_dag_emits_polarization_and_orbit() {
        let mut eb = ExprBuilder::new();
        let geom = eb.rectangle([117.2, 31.8, 117.3, 31.9]);
        let raw = eb.filtered_collection(
            "COPERNICUS/S1_GRD",
            &geom,
            Some("2026-06-01"),
            Some("2026-11-16"),
            None,
            None,
        );
        let col = eb.apply_sar_filters(raw, "COPERNICUS/S1_GRD", Some("VH"), Some("DESCENDING"));
        let dag_str = eb.build(&col).to_string();
        assert!(dag_str.contains("Filter.listContains"));
        assert!(dag_str.contains("transmitterReceiverPolarisation"));
        assert!(dag_str.contains("Filter.equals"));
        assert!(dag_str.contains("orbitProperties_pass"));
        assert!(dag_str.contains("DESCENDING"));
    }

    #[test]
    fn unit_gee_chunked_download_executes_chunks_concurrently_and_merges_tracker() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let tmp = std::env::temp_dir().join(format!(
            "eostage-gee-parallel-chunks-{}-{}",
            std::process::id(),
            now_epoch_secs()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let _guard = TempDirGuard(tmp.clone());

        fs::write(tmp.join("network-settings.json"), r#"{"mode":"direct"}"#).unwrap();
        insar_download::save_transfer_engine_prefs_in_dir(
            &tmp,
            insar_download::TransferEnginePrefs {
                tile_chunk_concurrency: 4,
                ..insar_download::TransferEnginePrefs::default()
            },
        )
        .unwrap();

        let in_flight = Arc::new(AtomicUsize::new(0));
        let peak_in_flight = Arc::new(AtomicUsize::new(0));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();

        let in_flight_srv = Arc::clone(&in_flight);
        let peak_srv = Arc::clone(&peak_in_flight);
        let srv = std::thread::spawn(move || {
            let mut handles = Vec::new();
            for _ in 0..4 {
                if let Ok((mut stream, _)) = listener.accept() {
                    let cur_cnt = Arc::clone(&in_flight_srv);
                    let peak_cnt = Arc::clone(&peak_srv);
                    handles.push(std::thread::spawn(move || {
                        let cur = cur_cnt.fetch_add(1, Ordering::SeqCst) + 1;
                        peak_cnt.fetch_max(cur, Ordering::SeqCst);
                        let mut buf = [0u8; 4096];
                        let _ = stream.read(&mut buf);
                        std::thread::sleep(Duration::from_millis(80));
                        let req_txt = String::from_utf8_lossy(&buf);
                        let fill_val = if req_txt.contains("100.0") {
                            1.0_f32
                        } else {
                            2.0_f32
                        };
                        let npy = build_synthetic_npy_v1(
                            2,
                            2,
                            &[("B1", "<f4")],
                            &[fill_val, fill_val, fill_val, fill_val],
                        );
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nX-Earth-Engine-Quota-Status: parallelism_restricted=false\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            npy.len()
                        );
                        let _ = stream.write_all(hdr.as_bytes());
                        let _ = stream.write_all(&npy);
                        let _ = stream.flush();
                        cur_cnt.fetch_sub(1, Ordering::SeqCst);
                    }));
                }
            }
            for h in handles {
                let _ = h.join();
            }
        });

        let client = build_gee_http_client(&tmp, 10).unwrap();
        let plan = ChunkGridPlan {
            bbox: [100.0, 30.0, 100.04, 30.04],
            requested_scale_m: 100.0,
            effective_scale_m: 100.0,
            full_width: 4,
            full_height: 4,
            chunk_size_px: 2,
            chunks_x: 2,
            chunks_y: 2,
            total_chunks: 4,
            scale_x_deg: 0.01,
            scale_y_deg: -0.01,
            estimated_mb: 0.01,
            quota_confirm_required: false,
            suggested_preview_scale_m: 100.0,
        };
        let mut tracker = GeeCallTracker::new();
        let (bands, names, stitched, count) = fetch_and_stitch_gee_chunks(
            &tmp,
            &client,
            "proj-test",
            "tok-test",
            &format!("http://{addr}/v1/projects/proj-test/image:computePixels"),
            &json!({"expression": {}}),
            &plan,
            &mut tracker,
        )
        .expect("parallel chunked download succeeds");
        let _ = srv.join();

        assert_eq!(bands, 1);
        assert_eq!(names, vec!["B1"]);
        assert_eq!(count, 4);
        assert_eq!(stitched.len(), 16);
        assert_eq!(tracker.http_requests, 4);
        assert_eq!(tracker.saw_rate_limit_or_restriction, Some(false));
        assert!(
            peak_in_flight.load(Ordering::SeqCst) > 1,
            "chunks must run concurrently (>1 in-flight), peak={}",
            peak_in_flight.load(Ordering::SeqCst)
        );
    }

    #[test]
    fn unit_gee_chunked_download_propagates_429_rate_limit_tracker() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let tmp = std::env::temp_dir().join(format!(
            "eostage-gee-parallel-429-{}-{}",
            std::process::id(),
            now_epoch_secs()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let _guard = TempDirGuard(tmp.clone());

        fs::write(tmp.join("network-settings.json"), r#"{"mode":"direct"}"#).unwrap();
        insar_download::save_transfer_engine_prefs_in_dir(
            &tmp,
            insar_download::TransferEnginePrefs {
                tile_chunk_concurrency: 4,
                ..insar_download::TransferEnginePrefs::default()
            },
        )
        .unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = std::thread::spawn(move || {
            for idx in 0..2 {
                if let Ok((mut stream, _)) = listener.accept() {
                    let mut buf = [0u8; 4096];
                    let _ = stream.read(&mut buf);
                    if idx == 0 {
                        let body = "Too Many Requests";
                        let hdr = format!(
                            "HTTP/1.1 429 Too Many Requests\r\nContent-Type: text/plain\r\nX-Earth-Engine-Quota-Status: parallelism_restricted=true\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = stream.write_all(hdr.as_bytes());
                    } else {
                        let npy = build_synthetic_npy_v1(2, 2, &[("B1", "<f4")], &[1.0; 4]);
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            npy.len()
                        );
                        let _ = stream.write_all(hdr.as_bytes());
                        let _ = stream.write_all(&npy);
                    }
                    let _ = stream.flush();
                }
            }
        });

        let client = build_gee_http_client(&tmp, 10).unwrap();
        let plan = ChunkGridPlan {
            bbox: [100.0, 30.0, 100.04, 30.02],
            requested_scale_m: 100.0,
            effective_scale_m: 100.0,
            full_width: 4,
            full_height: 2,
            chunk_size_px: 2,
            chunks_x: 2,
            chunks_y: 1,
            total_chunks: 2,
            scale_x_deg: 0.01,
            scale_y_deg: -0.01,
            estimated_mb: 0.01,
            quota_confirm_required: false,
            suggested_preview_scale_m: 100.0,
        };
        let mut tracker = GeeCallTracker::new();
        let err = fetch_and_stitch_gee_chunks(
            &tmp,
            &client,
            "proj-test",
            "tok-test",
            &format!("http://{addr}/v1/projects/proj-test/image:computePixels"),
            &json!({"expression": {}}),
            &plan,
            &mut tracker,
        )
        .expect_err("429 chunk must fail chunked download");
        let _ = srv.join();

        assert!(err.contains("HTTP 429"), "unexpected error: {err}");
        assert_eq!(tracker.saw_rate_limit_or_restriction, Some(true));
        assert!(tracker.http_requests >= 1);
    }

    #[test]
    fn unit_export_preflight_tile_safety_legacy_artifact_and_trace_hardening() {
        let tmp =
            std::env::temp_dir().join(format!("eostage-gee-preflight-unit-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(tmp.join("gee_artifacts")).unwrap();

        // 1. Missing bbox does NOT silently fall back to Hefei
        let missing_bbox = plan_gee_export_preflight(
            &tmp,
            &GeeExportPreflightParams {
                asset_id: Some("COPERNICUS/S2_SR_HARMONIZED".into()),
                start_date: Some("2025-05-01".into()),
                end_date: Some("2025-09-01".into()),
                ..Default::default()
            },
        );
        assert_eq!(missing_bbox["ok"], true);
        assert_eq!(missing_bbox["ready"], false);
        assert_eq!(missing_bbox["recommended_route"], "needs_parameters");
        assert!(missing_bbox["missing_parameters"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "bbox"));

        // 2. Small AOI -> local_chunked_geotiff_auto
        let auto_pre = plan_gee_export_preflight(
            &tmp,
            &GeeExportPreflightParams {
                asset_id: Some("COPERNICUS/S2_SR_HARMONIZED".into()),
                bbox: Some([117.25, 31.82, 117.28, 31.85]),
                start_date: Some("2025-05-01".into()),
                end_date: Some("2025-09-01".into()),
                scale_m: Some(10.0),
                ..Default::default()
            },
        );
        assert_eq!(auto_pre["ready"], true);
        assert_eq!(auto_pre["recommended_route"], "local_chunked_geotiff_auto");
        assert_eq!(auto_pre["quota_confirm_required"], false);
        assert_eq!(auto_pre["data_layer_record"]["dataset_source"], "official");

        // 3. Medium AOI -> local_chunked_geotiff_confirm
        let mid_pre = plan_gee_export_preflight(
            &tmp,
            &GeeExportPreflightParams {
                asset_id: Some("COPERNICUS/S2_SR_HARMONIZED".into()),
                bbox: Some([117.10, 31.70, 117.31, 31.90]),
                start_date: Some("2025-05-01".into()),
                end_date: Some("2025-09-01".into()),
                scale_m: Some(10.0),
                ..Default::default()
            },
        );
        assert_eq!(
            mid_pre["recommended_route"],
            "local_chunked_geotiff_confirm"
        );
        assert_eq!(mid_pre["quota_confirm_required"], true);

        // 4. Continental AOI reports unclamped dimensions (>32768) & routes to external_batch_export
        let huge_pre = plan_gee_export_preflight(
            &tmp,
            &GeeExportPreflightParams {
                asset_id: Some("COPERNICUS/S2_SR_HARMONIZED".into()),
                bbox: Some([100.0, 20.0, 125.0, 45.0]),
                start_date: Some("2025-05-01".into()),
                end_date: Some("2025-09-01".into()),
                scale_m: Some(10.0),
                ..Default::default()
            },
        );
        assert!(huge_pre["raw_width_px"].as_u64().unwrap() > 32_768);
        assert!(huge_pre["raw_total_chunks"].as_u64().unwrap() > 64);
        assert_eq!(huge_pre["recommended_route"], "external_batch_export");

        // 5. tile_unsafe algorithm over >1 chunk routes to external_batch_export
        let unsafe_pre = plan_gee_export_preflight(
            &tmp,
            &GeeExportPreflightParams {
                asset_id: Some("COPERNICUS/S2_SR_HARMONIZED".into()),
                bbox: Some([117.10, 31.70, 117.31, 31.90]),
                start_date: Some("2025-05-01".into()),
                end_date: Some("2025-09-01".into()),
                scale_m: Some(10.0),
                algorithm_kind: Some("pca_rsei".into()),
                ..Default::default()
            },
        );
        assert_eq!(unsafe_pre["tile_safety"], "tile_unsafe");
        assert_eq!(unsafe_pre["recommended_route"], "external_batch_export");

        // 6. Legacy GeeArtifactRecord JSON on disk without `data_layer_record` still deserializes
        let legacy_json = json!({
            "artifact_id": "gee-art-legacy001",
            "title": "Legacy Layer",
            "dataset_id": "COPERNICUS/S2_SR_HARMONIZED",
            "operation": "index",
            "bbox": [117.2, 31.8, 117.3, 31.9],
            "start_date": "2025-05-01",
            "end_date": "2025-09-01",
            "preview_data_url": null,
            "before_preview_data_url": null,
            "after_preview_data_url": null,
            "tile_url_template": null,
            "before_tile_url_template": null,
            "after_tile_url_template": null,
            "output_path": null,
            "size_bytes": null,
            "vis_min": -1.0,
            "vis_max": 1.0,
            "palette": ["#ffffff"],
            "unit": "NDVI",
            "stats": {},
            "created_at": 1700000000
        });
        fs::write(
            tmp.join("gee_artifacts").join("gee-art-legacy001.json"),
            serde_json::to_vec(&legacy_json).unwrap(),
        )
        .unwrap();
        let loaded_legacy = load_gee_artifact(&tmp, "gee-art-legacy001")
            .expect("legacy artifact without data_layer_record must deserialize");
        assert!(loaded_legacy.data_layer_record.is_none());
        assert!(loaded_legacy.healing_log.is_empty());
        assert!(loaded_legacy.estimated_eecu_seconds.is_none());

        // 7. Sanitization blocks gs://, cookie, docs, query strings & passes safe_value
        let dirty = json!({
            "ok": true,
            "bucket": "gs://private-bucket/path",
            "cookie": "session=abc",
            "docs": "https://example.org/doc?a=1",
            "prose_url": "https://example.org/item?token=secret#frag",
            "preflight": huge_pre,
        });
        let cleaned = sanitize_for_agent_trace(&dirty);
        assert!(cleaned.get("cookie").is_none());
        assert!(cleaned.get("docs").is_none());
        assert_eq!(cleaned["bucket"], "[local]");
        assert_eq!(cleaned["prose_url"], "[redacted]");
        insar_agent::run::safe_value(&cleaned)
            .expect("hardened sanitized payload must pass safe_value");

        // 8. Dispatch routes `gee_dataset_advisor` (recommend/compare/verify) and `gee_export_preflight`
        let adv_rec = dispatch_gee_geodata_query(
            &tmp,
            "gee_dataset_advisor",
            None,
            None,
            None,
            None,
            None,
            Some(&json!({"mode": "recommend", "task": "flood risk"})),
        )
        .expect("advisor recommend");
        assert_eq!(adv_rec["recipe"], "flood-risk");

        let adv_cmp = dispatch_gee_geodata_query(
            &tmp,
            "gee_dataset_advisor",
            None,
            None,
            None,
            None,
            None,
            Some(&json!({"mode": "compare", "ids": ["COPERNICUS/DEM/GLO30", "USGS/SRTMGL1_003"]})),
        )
        .expect("advisor compare");
        assert_eq!(adv_cmp["datasets"].as_array().unwrap().len(), 2);

        let adv_ver = dispatch_gee_geodata_query(
            &tmp,
            "gee_dataset_advisor",
            None,
            None,
            None,
            None,
            None,
            Some(&json!({"mode": "verify", "asset_id": "COPERNICUS/S2_SR_HARMONIZED", "live": false})),
        )
        .expect("advisor verify");
        assert_eq!(adv_ver["catalog_found"], true);

        // 9. Dispatch routes `gee_recipe_plan`, `gee_reproduce_script`, and fail-closed `gee_recipe_execute`
        let recipe_req = json!({
            "recipe": "flood_mapping",
            "bbox": [117.15, 31.70, 117.45, 31.95],
            "pre_start_date": "2025-05-01",
            "pre_end_date": "2025-06-15",
            "post_start_date": "2025-07-01",
            "post_end_date": "2025-07-15"
        });
        let planned = dispatch_gee_geodata_query(
            &tmp,
            "gee_recipe_plan",
            None,
            None,
            None,
            None,
            None,
            Some(&recipe_req),
        )
        .expect("gee_recipe_plan dispatches");
        assert_eq!(planned["ok"], true);
        assert_eq!(planned["zero_secret_verified"], true);
        assert!(planned["reproducible_script"]
            .as_str()
            .unwrap()
            .contains("COPERNICUS/S1_GRD"));

        let repro_from_plan = dispatch_gee_geodata_query(
            &tmp,
            "gee_reproduce_script",
            None,
            None,
            None,
            None,
            None,
            Some(&json!({ "recipe_plan": planned["plan"] })),
        )
        .expect("gee_reproduce_script from recipe_plan");
        assert_eq!(
            repro_from_plan["reproducible_script_sha256"],
            planned["reproducible_script_sha256"]
        );

        let repro_from_analyze = dispatch_gee_geodata_query(
            &tmp,
            "gee_reproduce_script",
            None,
            None,
            None,
            None,
            None,
            Some(&json!({
                "asset_id": "COPERNICUS/S2_SR_HARMONIZED",
                "operation": "index",
                "index_name": "NDVI",
                "bbox": [117.15, 31.70, 117.45, 31.95],
                "start_date": "2025-05-01",
                "end_date": "2025-09-30"
            })),
        )
        .expect("gee_reproduce_script from analyze params");
        assert_eq!(repro_from_analyze["zero_secret_verified"], true);

        // `gee_recipe_execute` validates recipe fail-closed before touching credentials/network
        let bad_exec = dispatch_gee_geodata_query(
            &tmp,
            "gee_recipe_execute",
            None,
            None,
            None,
            None,
            None,
            Some(&json!({
                "recipe": "flood_mapping",
                "bbox": [117.15, 31.70, 117.45, 31.95],
                "pre_start_date": "2010-05-01",
                "pre_end_date": "2010-06-01",
                "post_start_date": "2010-07-01",
                "post_end_date": "2010-07-15"
            })),
        );
        assert!(bad_exec
            .unwrap_err()
            .contains("RECIPE_DATE_BEFORE_SENSOR_LAUNCH"));

        let safe_planned = sanitize_for_agent_trace(&planned);
        assert!(safe_planned.get("reproducible_script").is_none());
        insar_agent::run::safe_value(&safe_planned)
            .expect("sanitized recipe plan must pass safe_value");

        let _ = fs::remove_dir_all(&tmp);
    }

    fn sample_artifact(artifact_id: &str, title: &str) -> GeeArtifactRecord {
        GeeArtifactRecord {
            artifact_id: artifact_id.to_owned(),
            title: title.to_owned(),
            dataset_id: "COPERNICUS/S2_SR_HARMONIZED".to_owned(),
            operation: "index".to_owned(),
            bbox: [116.0, 39.8, 116.5, 40.2],
            start_date: Some("2025-06-01".to_owned()),
            end_date: Some("2025-06-30".to_owned()),
            preview_data_url: Some("data:image/png;base64,AAA".to_owned()),
            before_preview_data_url: None,
            after_preview_data_url: None,
            tile_url_template: Some("/mock-tiles/{z}/{x}/{y}.png".to_owned()),
            before_tile_url_template: None,
            after_tile_url_template: None,
            output_path: None,
            size_bytes: None,
            vis_min: -0.2,
            vis_max: 0.8,
            palette: vec!["#d73027".to_owned(), "#1a9850".to_owned()],
            unit: "NDVI".to_owned(),
            stats: json!({"mean": 0.42}),
            data_layer_record: None,
            reproducible_script: None,
            reproducible_script_sha256: None,
            healing_log: Vec::new(),
            estimated_eecu_seconds: None,
            expression_dag: None,
            qa_mask_method: None,
            scale_m: None,
            vector_geojson: None,
            created_at: 1_750_000_000,
        }
    }

    #[test]
    fn session_artifact_store_isolation_delete_truncate_cleanup_and_manual_flow() {
        let tmp = std::env::temp_dir().join(format!(
            "eostage_gee_session_art_test_{}_{}",
            std::process::id(),
            now_epoch_secs()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let rec_a = sample_artifact("gee-art-sess-a-001", "Session A NDVI");
        let stored_id = store_session_gee_artifact(&tmp, "sess-alpha", rec_a.clone())
            .expect("store session artifact");
        assert_eq!(stored_id, "gee-art-sess-a-001");
        assert!(tmp
            .join("sessions")
            .join("sess-alpha")
            .join("artifacts")
            .join("gee-art-sess-a-001.json")
            .is_file());

        // Session A reads its own artifact cleanly
        let loaded_a = load_session_gee_artifact(&tmp, "sess-alpha", "gee-art-sess-a-001")
            .expect("load session A artifact");
        assert_eq!(loaded_a.title, "Session A NDVI");
        assert_eq!(
            loaded_a.tile_url_template.as_deref(),
            Some("/mock-tiles/{z}/{x}/{y}.png")
        );

        // Session B cannot read Session A's artifact
        assert!(load_session_gee_artifact(&tmp, "sess-beta", "gee-art-sess-a-001").is_err());

        // Manual (non-agent) flows keep using the global store, but an agent session
        // loader must NEVER fall back to a global artifact id (cross-session isolation).
        let global = sample_artifact("gee-art-global-001", "Manual Global Artifact");
        store_gee_artifact(&tmp, global);
        let loaded_global =
            load_gee_artifact(&tmp, "gee-art-global-001").expect("manual global load");
        assert_eq!(loaded_global.title, "Manual Global Artifact");
        assert!(
            load_session_gee_artifact(&tmp, "sess-beta", "gee-art-global-001").is_err(),
            "session loader must not fall back to global gee_artifacts store"
        );

        // Scoped storage writes agent artifacts only under sessions/{sid}/artifacts.
        let scoped_id = store_artifact_for_scope(
            &tmp,
            Some("sess-scope"),
            sample_artifact("gee-art-scoped-001", "Scoped Session Artifact"),
        );
        assert_eq!(scoped_id, "gee-art-scoped-001");
        assert!(tmp
            .join("sessions")
            .join("sess-scope")
            .join("artifacts")
            .join("gee-art-scoped-001.json")
            .is_file());
        assert!(!tmp
            .join("gee_artifacts")
            .join("gee-art-scoped-001.json")
            .exists());
        assert!(
            load_gee_artifact(&tmp, "gee-art-scoped-001").is_err(),
            "global loader must not see agent-session artifacts"
        );
        assert!(
            load_session_gee_artifact(&tmp, "sess-other", "gee-art-scoped-001").is_err(),
            "other sessions must not read scoped artifacts"
        );
        // Manual scoped=None writes only the global store.
        let manual_id = store_artifact_for_scope(
            &tmp,
            None,
            sample_artifact("gee-art-manual-001", "Manual Flow Artifact"),
        );
        assert_eq!(manual_id, "gee-art-manual-001");
        assert!(tmp
            .join("gee_artifacts")
            .join("gee-art-manual-001.json")
            .is_file());
        assert!(
            load_session_gee_artifact(&tmp, "sess-manual", "gee-art-manual-001").is_err(),
            "manual global artifact must not hydrate into an agent session"
        );

        // Simulate turn truncation / session delete: the host removes the session
        // artifact file and clears the session-scoped cache entries.
        let session_file = tmp
            .join("sessions")
            .join("sess-alpha")
            .join("artifacts")
            .join("gee-art-sess-a-001.json");
        assert!(session_file.is_file());
        fs::remove_file(&session_file).unwrap();
        clear_session_artifact_cache("sess-alpha");
        assert!(
            load_session_gee_artifact(&tmp, "sess-alpha", "gee-art-sess-a-001").is_err(),
            "deleted/truncated session artifact must not resolve from disk or cache"
        );

        // Late card completion cleanup removes the already-written session artifact too.
        let removed_id = store_session_gee_artifact(
            &tmp,
            "sess-late",
            sample_artifact("gee-art-late-001", "Late Reverted Turn"),
        )
        .expect("store late artifact");
        assert!(remove_session_gee_artifact(&tmp, "sess-late", &removed_id));
        assert!(
            load_session_gee_artifact(&tmp, "sess-late", "gee-art-late-001").is_err(),
            "removed stale-turn artifact must not resolve from disk or cache"
        );
        let cache_empty = ARTIFACT_CACHE
            .lock()
            .map(|guard| {
                !guard
                    .entries
                    .keys()
                    .any(|key| key.starts_with("sess-alpha::"))
            })
            .unwrap_or(false);
        assert!(cache_empty, "session cache entries must be cleared");

        // Path traversal guards reject unsafe session_id and artifact_id
        for bad in ["../escape", "a/b", "a\\b", "", "sess.dot", "sess space"] {
            assert!(
                store_session_gee_artifact(&tmp, bad, rec_a.clone()).is_err(),
                "must reject bad session_id {bad:?}"
            );
            assert!(
                load_session_gee_artifact(&tmp, bad, "gee-art-sess-a-001").is_err(),
                "must reject bad session_id {bad:?}"
            );
            assert!(
                load_session_gee_artifact(&tmp, "sess-alpha", bad).is_err(),
                "must reject bad artifact_id {bad:?}"
            );
        }

        let _ = fs::remove_dir_all(&tmp);
    }

    fn find_fn_nodes<'a>(dag: &'a Value, fn_name: &str) -> Vec<&'a Value> {
        dag["values"]
            .as_object()
            .into_iter()
            .flat_map(|m| m.values())
            .filter(|node| node["functionInvocationValue"]["functionName"] == fn_name)
            .collect()
    }

    fn has_constant_f64(dag: &Value, target: f64) -> bool {
        dag["values"]
            .as_object()
            .into_iter()
            .flat_map(|m| m.values())
            .any(|node| {
                node["constantValue"]
                    .as_f64()
                    .is_some_and(|v| (v - target).abs() < 1e-12)
            })
    }

    fn has_constant_i64(dag: &Value, target: i64) -> bool {
        dag["values"]
            .as_object()
            .into_iter()
            .flat_map(|m| m.values())
            .any(|node| node["constantValue"].as_i64() == Some(target))
    }

    #[test]
    fn p2_s1_s2_cloud_masking_cs_plus_scl_fallback_and_none() {
        let bbox = [117.20, 31.78, 117.34, 31.89];
        let s2_id = "COPERNICUS/S2_SR_HARMONIZED";
        let s2_profile = lookup_dataset_profile(s2_id);

        // 1. auto on >=2018-01-01 uses Cloud Score+ (linkCollection + cs_cdf >= 0.60)
        let (st_auto, method_auto) =
            resolve_cloud_mask_strategy(s2_id, None, Some("2024-06-01")).unwrap();
        assert_eq!(st_auto, CloudMaskStrategy::S2CloudScorePlus);
        assert_eq!(method_auto, "cs_plus_cdf>=0.60");
        let mut eb = ExprBuilder::new();
        let geom = eb.rectangle(bbox);
        let comp = build_source_image_node(
            &mut eb,
            s2_profile.as_ref(),
            s2_id,
            &geom,
            Some("2024-06-01"),
            Some("2024-09-01"),
            Some(30.0),
            "median",
            &["B8".into(), "B4".into()],
            st_auto,
            false,
        );
        let dag = eb.build(&comp);
        let dag_str = dag.to_string();
        assert!(dag_str.contains("Image.linkCollection"));
        assert!(dag_str.contains("GOOGLE/CLOUD_SCORE_PLUS/V1/S2_HARMONIZED"));
        assert!(dag_str.contains("cs_cdf"));
        assert!(has_constant_f64(&dag, 0.60));
        assert_eq!(find_fn_nodes(&dag, "Image.linkCollection").len(), 1);
        let link_node = find_fn_nodes(&dag, "Image.linkCollection")[0];
        let link_args = link_node["functionInvocationValue"]["arguments"]
            .as_object()
            .expect("Image.linkCollection arguments");
        for req_arg in [
            "input",
            "imageCollection",
            "linkedBands",
            "matchPropertyName",
        ] {
            assert!(
                link_args.contains_key(req_arg),
                "Image.linkCollection missing verified REST v1 arg {req_arg}"
            );
        }
        assert!(!link_args.contains_key("image"));
        assert_eq!(find_fn_nodes(&dag, "Collection.map").len(), 1);
        assert_eq!(find_fn_nodes(&dag, "Image.gte").len(), 1);
        assert_eq!(find_fn_nodes(&dag, "Image.updateMask").len(), 1);

        // 2. auto on pre-2018 date falls back to SCL
        let (st_pre, method_pre) =
            resolve_cloud_mask_strategy(s2_id, Some("auto"), Some("2017-06-01")).unwrap();
        assert_eq!(st_pre, CloudMaskStrategy::S2Scl);
        assert_eq!(method_pre, "s2_scl");
        let mut eb_scl = ExprBuilder::new();
        let geom_scl = eb_scl.rectangle(bbox);
        let comp_scl = build_source_image_node(
            &mut eb_scl,
            s2_profile.as_ref(),
            s2_id,
            &geom_scl,
            Some("2017-06-01"),
            Some("2017-09-01"),
            Some(30.0),
            "median",
            &["B8".into(), "B4".into()],
            st_pre,
            false,
        );
        let dag_scl = eb_scl.build(&comp_scl);
        let dag_scl_str = dag_scl.to_string();
        assert!(!dag_scl_str.contains("GOOGLE/CLOUD_SCORE_PLUS"));
        assert!(dag_scl_str.contains("\"SCL\""));
        assert_eq!(find_fn_nodes(&dag_scl, "Image.neq").len(), 5);
        assert_eq!(find_fn_nodes(&dag_scl, "Image.and").len(), 4);
        for excluded_cls in [1_i64, 3, 8, 9, 10] {
            assert!(
                has_constant_i64(&dag_scl, excluded_cls),
                "missing excluded SCL class {excluded_cls}"
            );
        }

        // 3. Explicit "scl" on 2024 date uses SCL (no linkCollection)
        let (st_exp_scl, method_exp_scl) =
            resolve_cloud_mask_strategy(s2_id, Some("scl"), Some("2024-06-01")).unwrap();
        assert_eq!(st_exp_scl, CloudMaskStrategy::S2Scl);
        assert_eq!(method_exp_scl, "s2_scl");

        // 4. Explicit "cs_plus" works on S2 (legacy non-harmonized ID too)
        let (st_cs, method_cs) =
            resolve_cloud_mask_strategy("COPERNICUS/S2_SR", Some("cs_plus"), Some("2023-06-01"))
                .unwrap();
        assert_eq!(st_cs, CloudMaskStrategy::S2CloudScorePlus);
        assert_eq!(method_cs, "cs_plus_cdf>=0.60");

        // 5. "none" bypasses masking completely
        let (st_none, method_none) =
            resolve_cloud_mask_strategy(s2_id, Some("none"), Some("2024-06-01")).unwrap();
        assert_eq!(st_none, CloudMaskStrategy::None);
        assert_eq!(method_none, "none");
        let mut eb_none = ExprBuilder::new();
        let geom_none = eb_none.rectangle(bbox);
        let comp_none = build_source_image_node(
            &mut eb_none,
            s2_profile.as_ref(),
            s2_id,
            &geom_none,
            Some("2024-06-01"),
            Some("2024-09-01"),
            Some(30.0),
            "median",
            &["B8".into(), "B4".into()],
            st_none,
            false,
        );
        let dag_none = eb_none.build(&comp_none);
        assert!(find_fn_nodes(&dag_none, "Image.linkCollection").is_empty());
        assert!(find_fn_nodes(&dag_none, "Collection.map").is_empty());
        assert!(find_fn_nodes(&dag_none, "Image.updateMask").is_empty());

        // 6. Incompatible explicit mode and invalid mode fail closed
        assert!(resolve_cloud_mask_strategy(s2_id, Some("qa_pixel"), None).is_err());
        assert!(resolve_cloud_mask_strategy(s2_id, Some("bogus_mode"), None).is_err());
        assert!(resolve_cloud_mask_strategy("COPERNICUS/S1_GRD", Some("cs_plus"), None).is_err());
        assert!(resolve_cloud_mask_strategy("COPERNICUS/S1_GRD", Some("scl"), None).is_err());
    }

    #[test]
    fn p2_s1_landsat_qa_pixel_optical_scaling_and_thermal_lst_c() {
        let bbox = [114.20, 30.50, 114.40, 30.65];

        // 1. Landsat 8/9 C2 L2 uses QA_PIXEL bitmask 30 (bits 1,2,3,4)
        let l9_id = "LANDSAT/LC09/C02/T1_L2";
        let l9_profile = lookup_dataset_profile(l9_id);
        let (st_l9, method_l9) =
            resolve_cloud_mask_strategy(l9_id, None, Some("2024-07-01")).unwrap();
        assert_eq!(
            st_l9,
            CloudMaskStrategy::LandsatQaPixel {
                has_cirrus_bit: true
            }
        );
        assert_eq!(method_l9, "landsat_qa_pixel");

        let ndvi_spec = resolve_index_spec(l9_id, "NDVI").unwrap();
        let mut eb_l9 = ExprBuilder::new();
        let geom = eb_l9.rectangle(bbox);
        let comp_l9 = build_source_image_node(
            &mut eb_l9,
            l9_profile.as_ref(),
            l9_id,
            &geom,
            Some("2024-07-01"),
            Some("2024-08-31"),
            Some(20.0),
            "median",
            &ndvi_spec.required_bands,
            st_l9,
            false,
        );
        let ndvi_l9 = build_index_node(&mut eb_l9, l9_id, &comp_l9, &ndvi_spec);
        let dag_l9 = eb_l9.build(&ndvi_l9);
        assert!(dag_l9.to_string().contains("\"QA_PIXEL\""));
        assert_eq!(find_fn_nodes(&dag_l9, "Image.bitwiseAnd").len(), 1);
        assert!(has_constant_i64(&dag_l9, 30)); // bits 1|2|3|4
        assert!(has_constant_f64(&dag_l9, 0.0000275));
        assert!(has_constant_f64(&dag_l9, -0.2));

        // 2. Landsat 5/7 C2 L2 uses QA_PIXEL bitmask 26 (bits 1,3,4; no cirrus bit)
        for id in ["LANDSAT/LT05/C02/T1_L2", "LANDSAT/LE07/C02/T1_L2"] {
            let (st_old, method_old) =
                resolve_cloud_mask_strategy(id, Some("qa_pixel"), Some("2005-07-01")).unwrap();
            assert_eq!(
                st_old,
                CloudMaskStrategy::LandsatQaPixel {
                    has_cirrus_bit: false
                }
            );
            assert_eq!(method_old, "landsat_qa_pixel");
            let mut eb_old = ExprBuilder::new();
            let col_old = eb_old.constant(json!(0));
            let masked_old = eb_old.apply_cloud_mask(&col_old, st_old);
            let dag_old = eb_old.build(&masked_old);
            assert!(has_constant_i64(&dag_old, 26));
        }

        // 3. Landsat 8/9 LST_C thermal calibration: ST_B10 * 0.00341802 + 149.0 - 273.15
        let lst_spec = resolve_index_spec(l9_id, "LST_C").unwrap();
        assert_eq!(lst_spec.index_name, "LST_C");
        assert_eq!(lst_spec.required_bands, vec!["ST_B10"]);
        assert_eq!(lst_spec.unit, "°C");
        let mut eb_lst = ExprBuilder::new();
        let comp_lst = eb_lst.constant(json!(0));
        let lst_node = build_index_node(&mut eb_lst, l9_id, &comp_lst, &lst_spec);
        let dag_lst = eb_lst.build(&lst_node);
        assert!(dag_lst.to_string().contains("\"ST_B10\""));
        assert!(has_constant_f64(&dag_lst, 0.00341802));
        assert!(has_constant_f64(&dag_lst, 149.0));
        assert!(has_constant_f64(&dag_lst, 273.15));
        assert_eq!(find_fn_nodes(&dag_lst, "Image.subtract").len(), 1);
    }

    #[test]
    fn p2_s1_sentinel1_linear_power_compositing_and_flood_index() {
        let bbox = [115.80, 28.80, 116.20, 29.20];
        let s1_id = "COPERNICUS/S1_GRD";
        let s1_profile = lookup_dataset_profile(s1_id);
        assert!(resolve_sar_linear_power(s1_id, None));
        assert!(resolve_sar_linear_power(s1_id, Some(true)));
        assert!(!resolve_sar_linear_power(s1_id, Some(false)));
        assert!(!resolve_sar_linear_power(
            "COPERNICUS/S2_SR_HARMONIZED",
            None
        ));

        // 1. Default sar_linear_power=true builds 10^(dB/10) -> reduce -> 10*log10(power)
        let mut eb_lin = ExprBuilder::new();
        let geom = eb_lin.rectangle(bbox);
        let comp_lin = build_source_image_node(
            &mut eb_lin,
            s1_profile.as_ref(),
            s1_id,
            &geom,
            Some("2024-07-01"),
            Some("2024-07-31"),
            None,
            "mean",
            &["VV".into(), "VH".into()],
            CloudMaskStrategy::None,
            true,
        );
        let dag_lin = eb_lin.build(&comp_lin);
        assert_eq!(find_fn_nodes(&dag_lin, "Collection.map").len(), 1);
        assert_eq!(find_fn_nodes(&dag_lin, "Image.pow").len(), 1);
        assert_eq!(find_fn_nodes(&dag_lin, "Image.log10").len(), 1);
        assert!(has_constant_f64(&dag_lin, 10.0));

        // 2. Explicit sar_linear_power=false skips linear-power conversion
        let mut eb_db = ExprBuilder::new();
        let geom_db = eb_db.rectangle(bbox);
        let comp_db = build_source_image_node(
            &mut eb_db,
            s1_profile.as_ref(),
            s1_id,
            &geom_db,
            Some("2024-07-01"),
            Some("2024-07-31"),
            None,
            "mean",
            &["VV".into(), "VH".into()],
            CloudMaskStrategy::None,
            false,
        );
        let dag_db = eb_db.build(&comp_db);
        assert!(find_fn_nodes(&dag_db, "Image.pow").is_empty());
        assert!(find_fn_nodes(&dag_db, "Image.log10").is_empty());

        // 3. S1_FLOOD change_detect builds two linear-power composites and subtracts post.VV - pre.VV
        let flood_spec = resolve_index_spec(s1_id, "S1_FLOOD").unwrap();
        assert_eq!(flood_spec.index_name, "S1_FLOOD");
        assert_eq!(flood_spec.unit, "dB");
        assert!(resolve_index_spec("COPERNICUS/S2_SR_HARMONIZED", "S1_FLOOD").is_err());

        let mut eb_fl = ExprBuilder::new();
        let geom_fl = eb_fl.rectangle(bbox);
        let pre = build_source_image_node(
            &mut eb_fl,
            s1_profile.as_ref(),
            s1_id,
            &geom_fl,
            Some("2024-05-01"),
            Some("2024-06-15"),
            None,
            "median",
            &flood_spec.required_bands,
            CloudMaskStrategy::None,
            true,
        );
        let post = build_source_image_node(
            &mut eb_fl,
            s1_profile.as_ref(),
            s1_id,
            &geom_fl,
            Some("2024-07-01"),
            Some("2024-07-20"),
            None,
            "median",
            &flood_spec.required_bands,
            CloudMaskStrategy::None,
            true,
        );
        let chg = build_change_detect_image_nodes(&mut eb_fl, s1_id, &pre, &post, &flood_spec);
        assert_eq!(chg.diff_band_name, "S1_FLOOD");
        assert_eq!(chg.default_threshold, (-3.0, "lt"));
        let dag_fl = eb_fl.build(&chg.diff_node);
        assert_eq!(find_fn_nodes(&dag_fl, "Image.pow").len(), 2);
        assert_eq!(find_fn_nodes(&dag_fl, "Image.log10").len(), 2);
        assert_eq!(find_fn_nodes(&dag_fl, "Image.subtract").len(), 1);

        // Two distinct mapping var names so pre/post do not collide
        let map_vars: std::collections::HashSet<String> = dag_fl["values"]
            .as_object()
            .unwrap()
            .values()
            .filter_map(|v| {
                v["functionDefinitionValue"]["argumentNames"][0]
                    .as_str()
                    .map(str::to_owned)
            })
            .collect();
        assert_eq!(map_vars.len(), 2);
    }

    #[test]
    fn p2_s1_modis_calibration_and_all_new_scientific_indices() {
        // 1. MODIS/061/MOD13Q1 NDVI & EVI use 0.0001 scaling and native band names
        let m13 = "MODIS/061/MOD13Q1";
        let m13_ndvi = resolve_index_spec(m13, "NDVI").unwrap();
        assert_eq!(m13_ndvi.required_bands, vec!["NDVI"]);
        let mut eb_m13 = ExprBuilder::new();
        let src_m13 = eb_m13.constant(json!(0));
        let ndvi_m13 = build_index_node(&mut eb_m13, m13, &src_m13, &m13_ndvi);
        let dag_m13 = eb_m13.build(&ndvi_m13);
        assert!(has_constant_f64(&dag_m13, 0.0001));

        let m13_evi = resolve_index_spec(m13, "EVI").unwrap();
        assert_eq!(m13_evi.required_bands, vec!["EVI"]);
        let mut eb_evi = ExprBuilder::new();
        let src_evi = eb_evi.constant(json!(0));
        let evi_m13 = build_index_node(&mut eb_evi, m13, &src_evi, &m13_evi);
        assert!(has_constant_f64(&eb_evi.build(&evi_m13), 0.0001));

        // MODIS composite helper calibrates LST & NDVI/EVI
        let mut eb_mc = ExprBuilder::new();
        let raw_mc = eb_mc.constant(json!(0));
        let (cal_mc, vis_mc) = eb_mc.calibrate_modis_composite_node(m13, &raw_mc, &["NDVI".into()]);
        assert_eq!(vis_mc, Some((-0.2, 0.85, "NDVI")));
        assert!(has_constant_f64(&eb_mc.build(&cal_mc), 0.0001));

        // 2. MODIS/061/MOD11A1 and MYD11A1 LST_C use 0.02 - 273.15
        for lst_id in ["MODIS/061/MOD11A1", "MODIS/061/MYD11A1"] {
            assert!(lookup_dataset_profile(lst_id).is_some());
            let spec = resolve_index_spec(lst_id, "LST_C").unwrap();
            assert_eq!(spec.required_bands, vec!["LST_Day_1km"]);
            assert_eq!(spec.unit, "°C");
            let mut eb = ExprBuilder::new();
            let src = eb.constant(json!(0));
            let node = build_index_node(&mut eb, lst_id, &src, &spec);
            let dag = eb.build(&node);
            assert!(has_constant_f64(&dag, 0.02));
            assert!(has_constant_f64(&dag, 273.15));
            assert!(dag.to_string().contains("\"LST_Day_1km\""));

            let mut eb_comp = ExprBuilder::new();
            let raw_comp = eb_comp.constant(json!(0));
            let (cal_comp, vis_comp) =
                eb_comp.calibrate_modis_composite_node(lst_id, &raw_comp, &["LST_Day_1km".into()]);
            assert_eq!(vis_comp, Some((5.0, 45.0, "°C")));
            let dag_comp = eb_comp.build(&cal_comp);
            assert!(has_constant_f64(&dag_comp, 0.02));
            assert!(has_constant_f64(&dag_comp, 273.15));
        }

        // LST_C rejects Sentinel-2 and Sentinel-1
        assert!(resolve_index_spec("COPERNICUS/S2_SR_HARMONIZED", "LST_C").is_err());
        assert!(resolve_index_spec("COPERNICUS/S1_GRD", "LST_C").is_err());

        // 3. FVC works on S2, Landsat, and MODIS MOD13Q1 with clamp [0, 1]
        for fvc_id in [
            "COPERNICUS/S2_SR_HARMONIZED",
            "LANDSAT/LC08/C02/T1_L2",
            "MODIS/061/MOD13Q1",
        ] {
            let spec = resolve_index_spec(fvc_id, "FVC").unwrap();
            assert_eq!(spec.index_name, "FVC");
            assert_eq!(spec.vis_min, 0.0);
            assert_eq!(spec.vis_max, 1.0);
            assert_eq!(spec.unit, "fraction");
            let mut eb = ExprBuilder::new();
            let src = eb.constant(json!(0));
            let node = build_index_node(&mut eb, fvc_id, &src, &spec);
            let dag = eb.build(&node);
            assert_eq!(find_fn_nodes(&dag, "Image.clamp").len(), 1);
            assert!(has_constant_f64(&dag, 0.05));
            assert!(has_constant_f64(&dag, 0.80));
            assert!(has_constant_f64(&dag, 0.0));
            assert!(has_constant_f64(&dag, 1.0));
        }
        assert!(resolve_index_spec("COPERNICUS/S1_GRD", "FVC").is_err());

        // 4. dNBR & RdNBR (case-insensitive resolution, burn severity math)
        let s2_id = "COPERNICUS/S2_SR_HARMONIZED";
        let dnbr_spec = resolve_index_spec(s2_id, "dnbr").unwrap();
        assert_eq!(dnbr_spec.index_name, "dNBR");
        assert_eq!(dnbr_spec.required_bands, vec!["B8", "B12"]);
        let mut eb_dnbr = ExprBuilder::new();
        let pre = eb_dnbr.constant(json!(0));
        let post = eb_dnbr.constant(json!(1));
        let chg_dnbr =
            build_change_detect_image_nodes(&mut eb_dnbr, s2_id, &pre, &post, &dnbr_spec);
        assert_eq!(chg_dnbr.diff_band_name, "dNBR");
        assert_eq!(chg_dnbr.default_threshold, (0.27, "gt"));
        let dag_dnbr = eb_dnbr.build(&chg_dnbr.diff_node);
        // Verify dNBR = NBR_pre - NBR_post (not post - pre)
        let sub_node = dag_dnbr["values"].as_object().unwrap().values().find(|v| {
            v["functionInvocationValue"]["functionName"] == "Image.subtract"
                && v["functionInvocationValue"]["arguments"]["image1"]["valueReference"]
                    == chg_dnbr.before_node
                && v["functionInvocationValue"]["arguments"]["image2"]["valueReference"]
                    == chg_dnbr.after_node
        });
        assert!(sub_node.is_some(), "dNBR must compute NBR_pre - NBR_post");

        let rdnbr_spec = resolve_index_spec(s2_id, "rdnbr").unwrap();
        assert_eq!(rdnbr_spec.index_name, "RdNBR");
        let mut eb_rdnbr = ExprBuilder::new();
        let pre_r = eb_rdnbr.constant(json!(0));
        let post_r = eb_rdnbr.constant(json!(1));
        let chg_rdnbr =
            build_change_detect_image_nodes(&mut eb_rdnbr, s2_id, &pre_r, &post_r, &rdnbr_spec);
        assert_eq!(chg_rdnbr.diff_band_name, "RdNBR");
        assert_eq!(chg_rdnbr.default_threshold, (0.316, "gt"));
        let dag_rdnbr = eb_rdnbr.build(&chg_rdnbr.diff_node);
        assert_eq!(find_fn_nodes(&dag_rdnbr, "Image.abs").len(), 1);
        assert_eq!(find_fn_nodes(&dag_rdnbr, "Image.clamp").len(), 1);
        assert_eq!(find_fn_nodes(&dag_rdnbr, "Image.sqrt").len(), 1);
        assert!(has_constant_f64(&dag_rdnbr, 0.001));

        // 5. Fail-closed outer-entry rejection (zero HTTP/token side effects) for bad cloud_mask_mode
        //    and two-period-only indices on single-period operations.
        let tmp = std::env::temp_dir().join(format!(
            "eostage-gee-p2s1-reject-{}-{}",
            std::process::id(),
            now_epoch_secs()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let _guard = TempDirGuard(tmp.clone());

        let err_mode = execute_gee_cloud_analyze(
            &tmp,
            &GeeCloudAnalyzeParams {
                asset_id: Some(s2_id.into()),
                operation: Some("index".into()),
                index_name: Some("NDVI".into()),
                cloud_mask_mode: Some("invalid_mask".into()),
                ..Default::default()
            },
        )
        .expect_err("invalid cloud_mask_mode must reject before credentials/network");
        assert!(err_mode.contains("INVALID_CLOUD_MASK_MODE"), "{err_mode}");

        for two_period_idx in ["dNBR", "RdNBR", "S1_FLOOD"] {
            let asset = if two_period_idx == "S1_FLOOD" {
                "COPERNICUS/S1_GRD"
            } else {
                s2_id
            };
            let err_op = execute_gee_cloud_analyze(
                &tmp,
                &GeeCloudAnalyzeParams {
                    asset_id: Some(asset.into()),
                    operation: Some("index".into()),
                    index_name: Some(two_period_idx.into()),
                    ..Default::default()
                },
            )
            .expect_err("two-period index must reject single-period index op");
            assert!(err_op.contains("INVALID_INDEX_OPERATION"), "{err_op}");
        }

        // 6. qa_mask_method metadata emission in data_layer_record & safe_value compliance
        let dlr = build_data_layer_record(
            s2_id,
            lookup_dataset_profile(s2_id).as_ref(),
            Some("NDVI"),
            Some("2024-06-01"),
            Some("2024-09-01"),
            Some("median"),
            Some([117.2, 31.8, 117.3, 31.9]),
            "working_or_request_bbox",
            Some(10.0),
            Some("EPSG:4326"),
            &["B8".into(), "B4".into()],
            Some("cs_plus_cdf>=0.60"),
            "cloud_map_layer",
            Some("NDVI"),
        );
        assert_eq!(dlr["qa_mask_method"], "cs_plus_cdf>=0.60");
        insar_agent::run::safe_value(&sanitize_for_agent_trace(&dlr))
            .expect("data_layer_record with qa_mask_method passes safe_value");

        // 7. Existing indices remain backward-compatible and Landsat C2 L2 uses SR_B* bands
        for idx in ["NDVI", "EVI", "NDWI", "MNDWI", "NDBI", "NBR", "BSI"] {
            let s2_spec = resolve_index_spec(s2_id, idx).expect(idx);
            assert_eq!(s2_spec.index_name, idx);
            let l8_spec = resolve_index_spec("LANDSAT/LC08/C02/T1_L2", idx).expect(idx);
            assert!(l8_spec.required_bands.iter().all(|b| b.starts_with("SR_B")));
        }
        assert_eq!(
            resolve_index_spec("COPERNICUS/S1_GRD", "SAR_DIFF")
                .unwrap()
                .index_name,
            "SAR_DIFF"
        );
        assert_eq!(
            resolve_index_spec("COPERNICUS/S1_GRD", "VV_VH_DIFF")
                .unwrap()
                .index_name,
            "SAR_DIFF"
        );
    }

    #[test]
    #[ignore = "requires EOSTAGE_GEE_LIVE_APP_DATA_DIR"]
    fn live_p2_s1_verify_all_six_pipelines() {
        let raw_vault_dir = std::env::var("EOSTAGE_GEE_LIVE_APP_DATA_DIR")
            .expect("EOSTAGE_GEE_LIVE_APP_DATA_DIR must be set");
        let src_app_dir = PathBuf::from(raw_vault_dir.trim());
        let src_vault = src_app_dir.join("credentials-vault.v1.json");
        assert!(src_vault.is_file(), "credentials-vault.v1.json not found");

        let tmp_out = std::env::temp_dir().join(format!(
            "eostage-gee-p2s1-live-{}-{}",
            std::process::id(),
            now_epoch_secs()
        ));
        let _ = fs::remove_dir_all(&tmp_out);
        fs::create_dir_all(&tmp_out).unwrap();
        let _cleanup_guard = TempDirGuard(tmp_out.clone());

        let decrypted_vault = insar_download::read_local_vault_map_readonly(&src_vault)
            .expect("read source vault")
            .expect("source vault non-empty");
        let dst_vault = tmp_out.join("credentials-vault.v1.json");
        let serialized_vault = serde_json::to_vec_pretty(&decrypted_vault).unwrap();
        #[cfg(unix)]
        {
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;
            let mut file = fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&dst_vault)
                .unwrap();
            file.write_all(&serialized_vault).unwrap();
        }
        #[cfg(not(unix))]
        {
            fs::write(&dst_vault, &serialized_vault).unwrap();
        }
        let src_meta = src_app_dir.join("gee_credentials.json");
        if src_meta.is_file() {
            let _ = fs::copy(&src_meta, tmp_out.join("gee_credentials.json"));
        }

        let mat = load_saved_gee_credentials(&tmp_out)
            .expect("parse live GEE credentials")
            .expect("live GEE credentials present");
        assert!(!mat.project_id.trim().is_empty());

        let hefei_bbox = [117.26, 31.81, 117.31, 31.85];
        let beijing_bbox = [116.32, 39.88, 116.46, 39.98];
        let park_fire_bbox = [-121.82, 39.88, -121.70, 39.98];
        let poyang_bbox = [116.05, 29.00, 116.20, 29.15];

        let mut failures: Vec<String> = Vec::new();
        let mut run_case =
            |label: &str,
             params: GeeCloudAnalyzeParams,
             check_fn: &dyn Fn(&Value) -> Result<(), String>| {
                let t0 = std::time::Instant::now();
                match execute_gee_cloud_analyze(&tmp_out, &params) {
                    Ok(res) => {
                        let ms = t0.elapsed().as_millis();
                        let qa = res["qa_mask_method"].as_str().unwrap_or("<missing>");
                        let has_tile = res["tile_url_template"]
                            .as_str()
                            .is_some_and(|s| s.contains("/tiles/{z}/{x}/{y}"));
                        let stats_view = if res["operation"] == "change_detect" {
                            json!({
                                "before": res["stats"]["before"],
                                "after": res["stats"]["after"],
                                "diff": res["stats"]["diff"],
                            })
                        } else {
                            res["stats"].clone()
                        };
                        let safe_res = sanitize_for_agent_trace(&res);
                        if let Err(e) = insar_agent::run::safe_value(&safe_res) {
                            failures.push(format!("{label}: safe_value failed: {e}"));
                            println!("[FAIL] {label} ({ms} ms) qa={qa} safe_value={e}");
                            return;
                        }
                        match check_fn(&res) {
                            Ok(()) => {
                                println!(
                                "[PASS] {label} ({ms} ms) qa={qa} tile={has_tile} stats={stats_view}"
                            );
                            }
                            Err(e) => {
                                failures.push(format!("{label}: check failed: {e}"));
                                println!(
                                "[FAIL] {label} ({ms} ms) qa={qa} tile={has_tile} err={e} stats={stats_view}"
                            );
                            }
                        }
                    }
                    Err(err) => {
                        let ms = t0.elapsed().as_millis();
                        failures.push(format!("{label}: {err}"));
                        println!("[FAIL] {label} ({ms} ms) err={err}");
                    }
                }
            };

        // 1a. S2 Cloud Score+ (auto on 2024) + NDVI
        run_case(
            "1a_s2_cs_plus_ndvi",
            GeeCloudAnalyzeParams {
                asset_id: Some("COPERNICUS/S2_SR_HARMONIZED".into()),
                operation: Some("index".into()),
                index_name: Some("NDVI".into()),
                reducer: Some("median".into()),
                bbox: Some(hefei_bbox),
                start_date: Some("2024-07-01".into()),
                end_date: Some("2024-08-01".into()),
                max_cloud: Some(50.0),
                scale_m: Some(30.0),
                cloud_mask_mode: Some("cs_plus".into()),
                ..Default::default()
            },
            &|r| {
                let m = r["stats"]["mean"].as_f64().ok_or("missing mean")?;
                if !m.is_finite() || !(-1.0..=1.0).contains(&m) {
                    return Err(format!("invalid NDVI mean {m}"));
                }
                if r["qa_mask_method"] != "cs_plus_cdf>=0.60" {
                    return Err(format!("unexpected qa_mask_method {}", r["qa_mask_method"]));
                }
                if r["tile_url_template"].as_str().is_none() {
                    return Err("missing tile_url_template".into());
                }
                Ok(())
            },
        );

        // 1b. S2 auto (2024 -> CS+) + FVC (clamp)
        run_case(
            "1b_s2_auto_cs_plus_fvc",
            GeeCloudAnalyzeParams {
                asset_id: Some("COPERNICUS/S2_SR_HARMONIZED".into()),
                operation: Some("index".into()),
                index_name: Some("FVC".into()),
                reducer: Some("median".into()),
                bbox: Some(hefei_bbox),
                start_date: Some("2024-07-01".into()),
                end_date: Some("2024-08-01".into()),
                max_cloud: Some(50.0),
                scale_m: Some(30.0),
                ..Default::default()
            },
            &|r| {
                let m = r["stats"]["mean"].as_f64().ok_or("missing mean")?;
                let mn = r["stats"]["min"].as_f64().ok_or("missing min")?;
                let mx = r["stats"]["max"].as_f64().ok_or("missing max")?;
                if !m.is_finite() || !(0.0..=1.0).contains(&m) || mn < -1e-6 || mx > 1.0 + 1e-6 {
                    return Err(format!("FVC out of [0,1]: mean={m} min={mn} max={mx}"));
                }
                if r["qa_mask_method"] != "cs_plus_cdf>=0.60" {
                    return Err(format!("unexpected qa_mask_method {}", r["qa_mask_method"]));
                }
                Ok(())
            },
        );

        // 2a. S2 explicit SCL (2024)
        run_case(
            "2a_s2_explicit_scl_ndvi",
            GeeCloudAnalyzeParams {
                asset_id: Some("COPERNICUS/S2_SR_HARMONIZED".into()),
                operation: Some("index".into()),
                index_name: Some("NDVI".into()),
                reducer: Some("median".into()),
                bbox: Some(hefei_bbox),
                start_date: Some("2024-07-01".into()),
                end_date: Some("2024-08-01".into()),
                max_cloud: Some(50.0),
                scale_m: Some(30.0),
                cloud_mask_mode: Some("scl".into()),
                ..Default::default()
            },
            &|r| {
                let m = r["stats"]["mean"].as_f64().ok_or("missing mean")?;
                if !m.is_finite() || !(-1.0..=1.0).contains(&m) {
                    return Err(format!("invalid NDVI mean {m}"));
                }
                if r["qa_mask_method"] != "s2_scl" {
                    return Err(format!("unexpected qa_mask_method {}", r["qa_mask_method"]));
                }
                Ok(())
            },
        );

        // 2b. S2 auto pre-2018 -> SCL fallback
        run_case(
            "2b_s2_auto_pre2018_scl_fallback",
            GeeCloudAnalyzeParams {
                asset_id: Some("COPERNICUS/S2_SR_HARMONIZED".into()),
                operation: Some("index".into()),
                index_name: Some("NDVI".into()),
                reducer: Some("median".into()),
                bbox: Some(beijing_bbox),
                start_date: Some("2017-07-01".into()),
                end_date: Some("2017-09-01".into()),
                max_cloud: Some(60.0),
                scale_m: Some(60.0),
                ..Default::default()
            },
            &|r| {
                let m = r["stats"]["mean"].as_f64().ok_or("missing mean")?;
                if !m.is_finite() || !(-1.0..=1.0).contains(&m) {
                    return Err(format!("invalid NDVI mean {m}"));
                }
                if r["qa_mask_method"] != "s2_scl" {
                    return Err(format!(
                        "expected s2_scl fallback, got {}",
                        r["qa_mask_method"]
                    ));
                }
                Ok(())
            },
        );

        // 3. Landsat 8 C2 L2 QA_PIXEL + LST_C
        run_case(
            "3_landsat8_qa_pixel_lst_c",
            GeeCloudAnalyzeParams {
                asset_id: Some("LANDSAT/LC08/C02/T1_L2".into()),
                operation: Some("index".into()),
                index_name: Some("LST_C".into()),
                reducer: Some("median".into()),
                bbox: Some(beijing_bbox),
                start_date: Some("2024-07-01".into()),
                end_date: Some("2024-08-31".into()),
                max_cloud: Some(50.0),
                scale_m: Some(60.0),
                cloud_mask_mode: Some("qa_pixel".into()),
                ..Default::default()
            },
            &|r| {
                let m = r["stats"]["mean"].as_f64().ok_or("missing mean")?;
                if !m.is_finite() || !(-20.0..=65.0).contains(&m) {
                    return Err(format!("unrealistic LST_C mean {m} C"));
                }
                if r["qa_mask_method"] != "landsat_qa_pixel" {
                    return Err(format!("unexpected qa_mask_method {}", r["qa_mask_method"]));
                }
                Ok(())
            },
        );

        // 4a. Burn severity dNBR (California Park Fire, July 2024)
        run_case(
            "4a_s2_dnbr_park_fire",
            GeeCloudAnalyzeParams {
                asset_id: Some("COPERNICUS/S2_SR_HARMONIZED".into()),
                operation: Some("change_detect".into()),
                index_name: Some("dNBR".into()),
                reducer: Some("median".into()),
                bbox: Some(park_fire_bbox),
                before_start_date: Some("2024-06-15".into()),
                before_end_date: Some("2024-07-15".into()),
                after_start_date: Some("2024-08-15".into()),
                after_end_date: Some("2024-09-15".into()),
                max_cloud: Some(30.0),
                scale_m: Some(60.0),
                cloud_mask_mode: Some("cs_plus".into()),
                ..Default::default()
            },
            &|r| {
                let m = r["stats"]["diff"]["mean"]
                    .as_f64()
                    .ok_or("missing diff mean")?;
                if !m.is_finite() || !(-2.0..=2.0).contains(&m) {
                    return Err(format!("invalid dNBR mean {m}"));
                }
                if r["qa_mask_method"] != "cs_plus_cdf>=0.60" {
                    return Err(format!("unexpected qa_mask_method {}", r["qa_mask_method"]));
                }
                Ok(())
            },
        );

        // 4b. Burn severity RdNBR (California Park Fire, July 2024)
        run_case(
            "4b_s2_rdnbr_park_fire",
            GeeCloudAnalyzeParams {
                asset_id: Some("COPERNICUS/S2_SR_HARMONIZED".into()),
                operation: Some("change_detect".into()),
                index_name: Some("RdNBR".into()),
                reducer: Some("median".into()),
                bbox: Some(park_fire_bbox),
                before_start_date: Some("2024-06-15".into()),
                before_end_date: Some("2024-07-15".into()),
                after_start_date: Some("2024-08-15".into()),
                after_end_date: Some("2024-09-15".into()),
                max_cloud: Some(30.0),
                scale_m: Some(60.0),
                cloud_mask_mode: Some("cs_plus".into()),
                ..Default::default()
            },
            &|r| {
                let m = r["stats"]["diff"]["mean"]
                    .as_f64()
                    .ok_or("missing diff mean")?;
                if !m.is_finite() {
                    return Err(format!("invalid RdNBR mean {m}"));
                }
                Ok(())
            },
        );

        // 5. Sentinel-1 GRD linear-power + S1_FLOOD (Poyang Lake)
        run_case(
            "5_s1_linear_power_flood",
            GeeCloudAnalyzeParams {
                asset_id: Some("COPERNICUS/S1_GRD".into()),
                operation: Some("change_detect".into()),
                index_name: Some("S1_FLOOD".into()),
                reducer: Some("median".into()),
                bbox: Some(poyang_bbox),
                before_start_date: Some("2024-05-01".into()),
                before_end_date: Some("2024-06-01".into()),
                after_start_date: Some("2024-07-01".into()),
                after_end_date: Some("2024-08-01".into()),
                scale_m: Some(60.0),
                sar_linear_power: Some(true),
                ..Default::default()
            },
            &|r| {
                let pre_m = r["stats"]["before"]["mean"]
                    .as_f64()
                    .ok_or("missing pre VV mean")?;
                let diff_m = r["stats"]["diff"]["mean"]
                    .as_f64()
                    .ok_or("missing S1_FLOOD mean")?;
                if !pre_m.is_finite() || !(-40.0..=10.0).contains(&pre_m) {
                    return Err(format!("unrealistic S1 VV dB mean {pre_m}"));
                }
                if !diff_m.is_finite() || !(-30.0..=30.0).contains(&diff_m) {
                    return Err(format!("unrealistic S1_FLOOD dB diff {diff_m}"));
                }
                if r["sar_linear_power"] != true {
                    return Err("expected sar_linear_power=true".into());
                }
                Ok(())
            },
        );

        // 6. MODIS MOD11A1 LST_C
        run_case(
            "6_modis_mod11a1_lst_c",
            GeeCloudAnalyzeParams {
                asset_id: Some("MODIS/061/MOD11A1".into()),
                operation: Some("index".into()),
                index_name: Some("LST_C".into()),
                reducer: Some("median".into()),
                bbox: Some(beijing_bbox),
                start_date: Some("2024-07-01".into()),
                end_date: Some("2024-08-01".into()),
                scale_m: Some(1000.0),
                ..Default::default()
            },
            &|r| {
                let m = r["stats"]["mean"].as_f64().ok_or("missing mean")?;
                if !m.is_finite() || !(-20.0..=65.0).contains(&m) {
                    return Err(format!("unrealistic MODIS LST_C mean {m} C"));
                }
                Ok(())
            },
        );

        // 6b. MODIS MYD11A1 LST_C
        run_case(
            "6b_modis_myd11a1_lst_c",
            GeeCloudAnalyzeParams {
                asset_id: Some("MODIS/061/MYD11A1".into()),
                operation: Some("index".into()),
                index_name: Some("LST_C".into()),
                reducer: Some("median".into()),
                bbox: Some(beijing_bbox),
                start_date: Some("2024-07-01".into()),
                end_date: Some("2024-08-01".into()),
                scale_m: Some(1000.0),
                ..Default::default()
            },
            &|r| {
                let m = r["stats"]["mean"].as_f64().ok_or("missing mean")?;
                if !m.is_finite() || !(-20.0..=65.0).contains(&m) {
                    return Err(format!("unrealistic MODIS MYD11A1 LST_C mean {m} C"));
                }
                Ok(())
            },
        );

        assert!(
            failures.is_empty(),
            "P2-S1 live GEE verification failures ({}):\n{}",
            failures.len(),
            failures.join("\n")
        );
    }

    #[test]
    #[ignore = "requires EOSTAGE_GEE_LIVE_APP_DATA_DIR"]
    fn live_p2_s2_empty_collection_self_healing() {
        let raw_vault_dir = std::env::var("EOSTAGE_GEE_LIVE_APP_DATA_DIR")
            .expect("EOSTAGE_GEE_LIVE_APP_DATA_DIR must be set");
        let src_app_dir = PathBuf::from(raw_vault_dir.trim());
        let src_vault = src_app_dir.join("credentials-vault.v1.json");
        assert!(src_vault.is_file(), "credentials-vault.v1.json not found");

        let tmp_out = std::env::temp_dir().join(format!(
            "eostage-gee-p2s2-live-{}-{}",
            std::process::id(),
            now_epoch_secs()
        ));
        let _ = fs::remove_dir_all(&tmp_out);
        fs::create_dir_all(&tmp_out).unwrap();
        let _cleanup_guard = TempDirGuard(tmp_out.clone());

        let decrypted_vault = insar_download::read_local_vault_map_readonly(&src_vault)
            .expect("read source vault")
            .expect("source vault non-empty");
        let dst_vault = tmp_out.join("credentials-vault.v1.json");
        let serialized_vault = serde_json::to_vec_pretty(&decrypted_vault).unwrap();
        #[cfg(unix)]
        {
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;
            let mut file = fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&dst_vault)
                .unwrap();
            file.write_all(&serialized_vault).unwrap();
        }
        #[cfg(not(unix))]
        {
            fs::write(&dst_vault, &serialized_vault).unwrap();
        }
        let src_meta = src_app_dir.join("gee_credentials.json");
        if src_meta.is_file() {
            let _ = fs::copy(&src_meta, tmp_out.join("gee_credentials.json"));
        }

        // Intentionally narrow 3-day window with <5% cloud over Hangzhou during rainy season (June 2024)
        let hangzhou_bbox = [120.10, 30.20, 120.22, 30.30];
        let t0 = std::time::Instant::now();
        let res = execute_gee_cloud_analyze(
            &tmp_out,
            &GeeCloudAnalyzeParams {
                asset_id: Some("COPERNICUS/S2_SR_HARMONIZED".into()),
                operation: Some("index".into()),
                index_name: Some("NDVI".into()),
                reducer: Some("median".into()),
                bbox: Some(hangzhou_bbox),
                start_date: Some("2024-06-20".into()),
                end_date: Some("2024-06-23".into()),
                max_cloud: Some(5.0),
                scale_m: Some(60.0),
                cloud_mask_mode: Some("auto".into()),
                ..Default::default()
            },
        )
        .expect("narrow cloudy S2 window should self-heal cleanly");
        let elapsed_ms = t0.elapsed().as_millis();
        let healing_log = res["healing_log"].as_array().expect("healing_log array");
        println!(
            "[PASS] live_p2_s2_empty_collection_self_healing ({elapsed_ms} ms) qa={} eecu_est={} stats={} healing_log={}",
            res["qa_mask_method"],
            res["estimated_eecu_seconds"],
            res["stats"],
            serde_json::to_string(healing_log).unwrap_or_default()
        );
        assert!(
            !healing_log.is_empty(),
            "expected non-empty healing_log on narrow 3-day <5% cloud window"
        );
        assert!(res["estimated_eecu_seconds"]
            .as_f64()
            .is_some_and(|v| v > 0.0));
        assert!(res["stats"]["mean"].as_f64().is_some_and(f64::is_finite));
        insar_agent::run::safe_value(&sanitize_for_agent_trace(&res))
            .expect("self-healed live response must pass safe_value");
    }

    #[test]
    fn p2_s4_restyle_validation_probe_dag_and_trace_sanitization() {
        // 1. Hex palette validation
        let norm = validate_hex_palette(&["#F00".to_owned(), "#00FF88".to_owned()])
            .expect("valid #RGB/#RRGGBB accepted");
        assert_eq!(norm, vec!["#f00", "#00ff88"]);
        assert!(validate_hex_palette(&["#fff".to_owned()]).is_err());
        assert!(validate_hex_palette(&["red".to_owned(), "#00ff00".to_owned()]).is_err());
        assert!(validate_hex_palette(&["#12345".to_owned(), "#00ff00".to_owned()]).is_err());

        // 2. Stretch range validation
        assert!(validate_restyle_range(-0.2, 0.8).is_ok());
        assert!(validate_restyle_range(0.8, 0.8).is_err());
        assert!(validate_restyle_range(1.0, 0.2).is_err());
        assert!(validate_restyle_range(f64::NAN, 1.0).is_err());

        // 3. Probe coordinate bounds validation
        assert!(validate_probe_coords(117.25, 31.85).is_ok());
        assert!(validate_probe_coords(181.0, 31.85).is_err());
        assert!(validate_probe_coords(117.25, -91.0).is_err());
        assert!(validate_probe_coords(f64::INFINITY, 31.85).is_err());

        // 4. Point probe DAG embeds cached expression_dag verbatim without breaking `functionDefinitionValue.body`
        let cached = json!({
            "result": "34",
            "values": {
                "33": { "constantValue": 0.42 },
                "34": {
                    "functionDefinitionValue": {
                        "argumentNames": ["_img"],
                        "body": "33"
                    }
                }
            }
        });
        let probe = build_point_probe_expression(&cached, 117.25, 31.85, 10.0)
            .expect("build point probe DAG");
        let probe_str = probe.to_string();
        assert!(probe_str.contains("GeometryConstructors.Point"));
        assert!(probe_str.contains("Reducer.first"));
        assert!(probe_str.contains("Image.reduceRegion"));
        assert_eq!(
            probe["values"]["34"]["functionDefinitionValue"]["body"],
            "33"
        );
        assert!(probe["result"].as_str().unwrap().parse::<usize>().unwrap() > 34);
        assert!(probe_str.contains("117.25"));
        assert!(probe_str.contains("31.85"));

        // 5. sanitize_for_agent_trace strips cached expression_dag and vector_geojson
        let sanitized = sanitize_for_agent_trace(&json!({
            "ok": true,
            "artifact_id": "gee-1",
            "expression_dag": cached,
            "vector_geojson": { "type": "FeatureCollection", "features": [] },
        }));
        assert!(sanitized.get("expression_dag").is_none());
        assert!(sanitized.get("vector_geojson").is_none());
        assert_eq!(sanitized["artifact_id"], "gee-1");

        // 5b. BoundedArtifactCache evicts LRU entries at MAX_ARTIFACT_CACHE_ENTRIES and skips session writes
        {
            let mut cache = BoundedArtifactCache::default();
            for i in 0..(MAX_ARTIFACT_CACHE_ENTRIES + 10) {
                cache.insert(
                    format!("global-{i}"),
                    sample_artifact(&format!("global-{i}"), "T"),
                );
            }
            assert_eq!(cache.len(), MAX_ARTIFACT_CACHE_ENTRIES);
            assert!(cache.get("global-0").is_none());
            assert!(cache
                .get(&format!("global-{}", MAX_ARTIFACT_CACHE_ENTRIES + 9))
                .is_some());
        }

        // 5c. 1-band Sentinel-1 linear power preserves band name (never renames to "constant")
        let mut eb_s1 = ExprBuilder::new();
        let col_s1 = eb_s1.call("ImageCollection.load", &[("id", "0")]);
        let lin_s1 = eb_s1.composite_s1_linear_power(&col_s1, "median", &["VV".to_owned()]);
        let dag_s1 = eb_s1.build(&lin_s1);
        let dag_s1_str = dag_s1.to_string();
        assert!(
            dag_s1_str.contains("\"Image.rename\""),
            "1-band S1 pow must rename back to VV"
        );
        let root_node =
            &dag_s1["values"][dag_s1["result"].as_str().unwrap()]["functionInvocationValue"];
        assert_eq!(root_node["functionName"], "Image.multiply");
        let img1_ref = root_node["arguments"]["image1"]["valueReference"]
            .as_str()
            .unwrap();
        assert_eq!(
            dag_s1["values"][img1_ref]["functionInvocationValue"]["functionName"], "Image.log10",
            "log10 must be image1 in outer multiply so output keeps VV band name"
        );

        // 5d. MOD13Q1 EVI-only composite emits EVI unit instead of hardcoded NDVI
        let mut eb_mod = ExprBuilder::new();
        let mod_src = eb_mod.call("Image.constant", &[("value", "0")]);
        let (_cal_mod, mod_vis) = eb_mod.calibrate_modis_composite_node(
            "MODIS/061/MOD13Q1",
            &mod_src,
            &["EVI".to_owned()],
        );
        assert_eq!(mod_vis.map(|(_, _, u)| u), Some("EVI"));

        // 6. Restyle / probe reject artifacts missing expression_dag
        let tmp = std::env::temp_dir().join(format!(
            "eostage_p2s4_test_{}_{}",
            std::process::id(),
            now_epoch_secs()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let legacy = sample_artifact("p2s4-legacy", "Legacy");
        store_gee_artifact(&tmp, legacy);
        let restyle_err = execute_gee_restyle_layer(
            &tmp,
            None,
            "p2s4-legacy",
            Some(0.0),
            Some(1.0),
            Some(&["#000000".to_owned(), "#ffffff".to_owned()]),
        )
        .expect_err("missing DAG must return explicit error");
        assert!(restyle_err.contains("GEE_ARTIFACT_MISSING_DAG"));
        let probe_err = execute_gee_probe_pixel(&tmp, None, "p2s4-legacy", 117.2, 31.8)
            .expect_err("missing DAG must fail probe loudly");
        assert!(probe_err.contains("GEE_ARTIFACT_MISSING_DAG"));
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    #[ignore = "requires EOSTAGE_GEE_LIVE_APP_DATA_DIR"]
    fn live_p2_s4_restyle_and_probe_pixel() {
        let Some(live_dir) = std::env::var_os("EOSTAGE_GEE_LIVE_APP_DATA_DIR") else {
            return;
        };
        let app_dir = PathBuf::from(live_dir);
        let hefei_bbox = [117.18, 31.78, 117.32, 31.90];
        let t0 = std::time::Instant::now();
        let analyzed = execute_gee_cloud_analyze(
            &app_dir,
            &GeeCloudAnalyzeParams {
                asset_id: Some("COPERNICUS/S2_SR_HARMONIZED".into()),
                operation: Some("index".into()),
                index_name: Some("NDVI".into()),
                reducer: Some("median".into()),
                bbox: Some(hefei_bbox),
                start_date: Some("2024-07-01".into()),
                end_date: Some("2024-08-31".into()),
                max_cloud: Some(30.0),
                scale_m: Some(30.0),
                cloud_mask_mode: Some("auto".into()),
                ..Default::default()
            },
        )
        .expect("live analyze for P2-S4");
        let art_id = analyzed["artifact_id"].as_str().expect("artifact_id");
        let orig_tile = analyzed["tile_url_template"].as_str().unwrap_or("");

        let t_restyle = std::time::Instant::now();
        let viridis = vec![
            "#440154".to_owned(),
            "#31688e".to_owned(),
            "#35b779".to_owned(),
            "#fde725".to_owned(),
        ];
        let restyled = execute_gee_restyle_layer(
            &app_dir,
            None,
            art_id,
            Some(0.0),
            Some(0.85),
            Some(&viridis),
        )
        .expect("live gee_restyle_layer");
        let restyle_ms = t_restyle.elapsed().as_millis();
        let new_tile = restyled["tile_url_template"]
            .as_str()
            .expect("new tile URL");
        assert!(new_tile.starts_with("https://earthengine.googleapis.com/v1/"));
        assert!(new_tile.contains("/tiles/{z}/{x}/{y}"));
        assert_ne!(new_tile, orig_tile);

        let t_probe = std::time::Instant::now();
        let probed = execute_gee_probe_pixel(&app_dir, None, art_id, 117.25, 31.84)
            .expect("live gee_probe_pixel");
        let probe_ms = t_probe.elapsed().as_millis();
        let values = probed["values"].as_object().expect("values map");
        assert!(
            !values.is_empty(),
            "expected finite pixel value at Hefei center"
        );
        let ndvi_val = values
            .get("NDVI")
            .and_then(Value::as_f64)
            .expect("NDVI value");
        assert!((-1.0..=1.0).contains(&ndvi_val));

        println!(
            "[PASS] live_p2_s4_restyle_and_probe_pixel total={}ms restyle={}ms probe={}ms qa={} ndvi={} legend={}",
            t0.elapsed().as_millis(),
            restyle_ms,
            probe_ms,
            probed["qa_mask_method"],
            ndvi_val,
            restyled["legend_label"]
        );
    }

    #[test]
    fn unit_empty_collection_healing_persists_effective_dates_on_artifact() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let tmp = std::env::temp_dir().join(format!(
            "eostage-gee-heal-dates-{}-{}",
            std::process::id(),
            now_epoch_secs()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let _guard = TempDirGuard(tmp.clone());

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();

        fs::write(
            tmp.join("network-settings.json"),
            r#"{"mode":"direct","source_overrides":{"gee":"direct"}}"#,
        )
        .unwrap();
        fs::write(
            tmp.join("gee_credentials.json"),
            json!({
                "project_id": "mock-unit-proj-heal",
                "api_base_url": format!("http://{addr}"),
            })
            .to_string(),
        )
        .unwrap();
        let cred_env = json!({
            "project_id": "mock-unit-proj-heal",
            "auth_mode": "oauth_token",
            "secret": "mock-token-heal",
        })
        .to_string();
        fs::write(
            tmp.join("credentials-vault.v1.json"),
            json!({
                "eostage:earthengine": {
                    "project_id": "mock-unit-proj-heal",
                    "secret": cred_env,
                }
            })
            .to_string(),
        )
        .unwrap();

        let srv = std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut stream = stream;
                let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                loop {
                    match stream.read(&mut chunk) {
                        Ok(0) => break,
                        Ok(n) => {
                            buf.extend_from_slice(&chunk[..n]);
                            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                let hdr = String::from_utf8_lossy(&buf[..pos]);
                                let content_len = hdr
                                    .lines()
                                    .find_map(|l| {
                                        let lower = l.to_ascii_lowercase();
                                        lower
                                            .strip_prefix("content-length:")
                                            .and_then(|v| v.trim().parse::<usize>().ok())
                                    })
                                    .unwrap_or(0);
                                if buf.len() >= pos + 4 + content_len {
                                    break;
                                }
                            }
                        }
                        Err(_) => break,
                    }
                }
                let req_str = String::from_utf8_lossy(&buf);
                let first_line = req_str.lines().next().unwrap_or("");
                let body = req_str.split("\r\n\r\n").nth(1).unwrap_or("");

                let resp_json = if first_line.contains("value:compute") {
                    if body.contains("\"Collection.size\"") {
                        // Empty for the original narrow window (2024-06-10..2024-06-13);
                        // non-empty after symmetric +/-7d expansion (2024-06-03..2024-06-20).
                        if body.contains("2024-06-03") && body.contains("2024-06-20") {
                            json!({ "result": 4 })
                        } else {
                            json!({ "result": 0 })
                        }
                    } else if body.contains("\"Image.reduceRegion\"") {
                        json!({
                            "result": {
                                "NDVI_mean": 0.42,
                                "NDVI_min": 0.12,
                                "NDVI_max": 0.78,
                                "NDVI_stdDev": 0.15,
                                "NDVI_count": 100
                            }
                        })
                    } else {
                        json!({ "result": 0 })
                    }
                } else if first_line.contains("/maps") {
                    json!({ "name": "projects/mock-unit-proj-heal/maps/healed-map-1" })
                } else if first_line.contains("computePixels") {
                    let png_bytes: &[u8] = b"\x89PNG\r\n\x1a\n";
                    let resp_hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        png_bytes.len()
                    );
                    let _ = stream.write_all(resp_hdr.as_bytes());
                    let _ = stream.write_all(png_bytes);
                    let _ = stream.flush();
                    continue;
                } else {
                    json!({ "result": {} })
                };

                let resp_body = resp_json.to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    resp_body.len(),
                    resp_body
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });

        let res = execute_gee_cloud_analyze(
            &tmp,
            &GeeCloudAnalyzeParams {
                asset_id: Some("COPERNICUS/S2_SR_HARMONIZED".to_owned()),
                operation: Some("index".to_owned()),
                index_name: Some("NDVI".to_owned()),
                bbox: Some([117.20, 31.78, 117.30, 31.86]),
                start_date: Some("2024-06-10".to_owned()),
                end_date: Some("2024-06-13".to_owned()),
                max_cloud: Some(20.0),
                scale_m: Some(30.0),
                cloud_mask_mode: Some("auto".to_owned()),
                session_scope: Some("sess-heal-dates".to_owned()),
                ..Default::default()
            },
        )
        .expect("healed cloud analyze must succeed");

        assert_eq!(res["start_date"], "2024-06-03");
        assert_eq!(res["end_date"], "2024-06-20");
        let art_id = res["artifact_id"].as_str().expect("artifact_id");
        let persisted = load_session_gee_artifact(&tmp, "sess-heal-dates", art_id)
            .expect("persisted healed artifact");
        assert_eq!(persisted.start_date.as_deref(), Some("2024-06-03"));
        assert_eq!(persisted.end_date.as_deref(), Some("2024-06-20"));
        assert_eq!(
            persisted
                .data_layer_record
                .as_ref()
                .and_then(|d| d.get("time_range"))
                .and_then(|t| t.get("start_date"))
                .and_then(Value::as_str),
            Some("2024-06-03")
        );
        assert_eq!(
            persisted
                .data_layer_record
                .as_ref()
                .and_then(|d| d.get("time_range"))
                .and_then(|t| t.get("end_date"))
                .and_then(Value::as_str),
            Some("2024-06-20")
        );
        drop(srv);
    }

    #[test]
    fn unit_restyle_update_never_resurrects_deleted_or_rolled_back_artifact() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let tmp = std::env::temp_dir().join(format!(
            "eostage-gee-restyle-guard-{}-{}",
            std::process::id(),
            now_epoch_secs()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let _guard = TempDirGuard(tmp.clone());

        let mut rec = sample_artifact("art-race-1", "NDVI");
        rec.expression_dag = Some(json!({
            "result": "0",
            "values": { "0": { "constantValue": 0.5 } }
        }));
        rec.vis_min = 0.0;
        rec.vis_max = 1.0;
        rec.palette = vec!["#000000".to_owned(), "#ffffff".to_owned()];

        // 1. Direct helper: guard rejecting stale session epoch leaves file untouched.
        store_session_gee_artifact(&tmp, "sess-guard", rec.clone()).unwrap();
        let mut updated = rec.clone();
        updated.vis_max = 0.8;
        let epoch_err = update_existing_artifact_for_scope(
            &tmp,
            Some("sess-guard"),
            updated.clone(),
            Some(&|| false),
        )
        .expect_err("stale session epoch must abort restyle persistence");
        assert!(epoch_err.contains("GEE_RESTYLE_SESSION_CHANGED"));
        let still_old = load_session_gee_artifact(&tmp, "sess-guard", "art-race-1").unwrap();
        assert_eq!(still_old.vis_max, 1.0);

        // 2. Direct helper: deleted artifact file inside existing session dir is never recreated.
        assert!(remove_session_gee_artifact(
            &tmp,
            "sess-guard",
            "art-race-1"
        ));
        let missing_err =
            update_existing_artifact_for_scope(&tmp, Some("sess-guard"), updated.clone(), None)
                .expect_err("deleted session artifact must not be recreated");
        assert!(missing_err.contains("GEE_ARTIFACT_NOT_FOUND"));
        assert!(load_session_gee_artifact(&tmp, "sess-guard", "art-race-1").is_err());

        // 3. Direct helper: deleted global artifact is never recreated or re-cached.
        let global_id = store_gee_artifact(&tmp, rec.clone());
        let global_path = tmp.join("gee_artifacts").join(format!("{global_id}.json"));
        fs::remove_file(&global_path).unwrap();
        let global_err = update_existing_artifact_for_scope(&tmp, None, updated.clone(), None)
            .expect_err("deleted global artifact must not be recreated");
        assert!(global_err.contains("GEE_ARTIFACT_NOT_FOUND"));
        assert!(!global_path.exists());
        assert!(load_gee_artifact(&tmp, &global_id).is_err());

        // 4. End-to-end in-flight restyle: deleting session directory during `/maps` must not resurrect it.
        let sid_race = "sess-restyle-race";
        store_session_gee_artifact(&tmp, sid_race, rec).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        fs::write(
            tmp.join("network-settings.json"),
            r#"{"mode":"direct","source_overrides":{"gee":"direct"}}"#,
        )
        .unwrap();
        fs::write(
            tmp.join("gee_credentials.json"),
            json!({
                "project_id": "mock-unit-proj-race",
                "api_base_url": format!("http://{addr}"),
            })
            .to_string(),
        )
        .unwrap();
        let cred_env = json!({
            "project_id": "mock-unit-proj-race",
            "auth_mode": "oauth_token",
            "secret": "mock-token-race",
        })
        .to_string();
        fs::write(
            tmp.join("credentials-vault.v1.json"),
            json!({
                "eostage:earthengine": {
                    "project_id": "mock-unit-proj-race",
                    "secret": cred_env,
                }
            })
            .to_string(),
        )
        .unwrap();

        let session_dir = tmp.join("sessions").join(sid_race);
        let session_dir_srv = session_dir.clone();
        listener.set_nonblocking(true).unwrap();
        let srv = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            loop {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let mut buf = [0u8; 4096];
                        let _ = stream.read(&mut buf);
                        // Simulate concurrent session deletion / rollback while `/maps` is in flight.
                        let _ = fs::remove_dir_all(&session_dir_srv);
                        clear_session_artifact_cache(sid_race);
                        let resp_body =
                            r#"{"name":"projects/mock-unit-proj-race/maps/late-map-1"}"#.to_owned();
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            resp_body.len(),
                            resp_body
                        );
                        let _ = stream.write_all(resp.as_bytes());
                        let _ = stream.flush();
                        return true;
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        if std::time::Instant::now() >= deadline {
                            return false;
                        }
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => return false,
                }
            }
        });

        let race_err = execute_gee_restyle_layer_guarded(
            &tmp,
            Some(sid_race),
            "art-race-1",
            Some(0.1),
            Some(0.9),
            Some(&["#111111".to_owned(), "#eeeeee".to_owned()]),
            Some(&|| true),
        )
        .expect_err("in-flight restyle after session delete must fail instead of resurrecting");
        assert!(
            srv.join().unwrap(),
            "mock /maps server must have received request"
        );
        assert!(race_err.contains("GEE_ARTIFACT_NOT_FOUND"));
        assert!(
            !session_dir.exists(),
            "deleted session directory must not be recreated by in-flight restyle"
        );
        assert!(load_session_gee_artifact(&tmp, sid_race, "art-race-1").is_err());
    }

    #[test]
    fn unit_compound_recipe_dags_and_exact_step_days_match_runtime_and_script() {
        let aoi = [117.15, 31.70, 117.45, 31.95];

        // 1. FloodMapping compound DAG includes JRC permanent water, DEM 30m slope, focalMedian, and area masks
        let flood_plan = recipes::plan_scientific_recipe(&recipes::RecipeRequest {
            recipe: "flood_mapping".into(),
            bbox: aoi,
            pre_start_date: Some("2025-05-01".into()),
            pre_end_date: Some("2025-06-15".into()),
            post_start_date: Some("2025-07-01".into()),
            post_end_date: Some("2025-07-15".into()),
            ..Default::default()
        })
        .unwrap();
        let flood_bundle = build_compound_recipe_dag(&flood_plan).unwrap();
        let flood_json = flood_bundle
            .eb
            .clone()
            .build(&flood_bundle.primary_node)
            .to_string();
        let flood_area_names: Vec<&str> = flood_bundle
            .area_masks
            .iter()
            .map(|(k, _)| k.as_str())
            .collect();
        let flood_mask_json = flood_bundle
            .eb
            .clone()
            .build(&flood_bundle.area_masks[0].1)
            .to_string();
        assert_eq!(
            flood_area_names,
            vec!["flooded_area_km2", "permanent_water_excluded_km2"]
        );
        assert!(flood_json.contains("Image.focalMedian"));
        assert!(flood_json.contains("transmitterReceiverPolarisation"));
        assert!(flood_mask_json.contains("JRC/GSW1_4/GlobalSurfaceWater"));
        assert!(flood_mask_json.contains("COPERNICUS/DEM/GLO30"));
        assert!(flood_mask_json.contains("Image.setDefaultProjection"));
        assert!(flood_mask_json.contains("Terrain.slope"));

        // 2. WildfireSeverity (RdNBR) masks invalid pixels and uses RdNBR area metrics
        let fire_plan = recipes::plan_scientific_recipe(&recipes::RecipeRequest {
            recipe: "wildfire_severity".into(),
            bbox: aoi,
            asset_id: Some("LANDSAT/LC09/C02/T1_L2".into()),
            pre_start_date: Some("2024-05-01".into()),
            pre_end_date: Some("2024-06-15".into()),
            post_start_date: Some("2024-08-01".into()),
            post_end_date: Some("2024-09-15".into()),
            use_rdnbr: Some(true),
            ..Default::default()
        })
        .unwrap();
        let fire_bundle = build_compound_recipe_dag(&fire_plan).unwrap();
        let fire_mask_json = fire_bundle
            .eb
            .clone()
            .build(&fire_bundle.area_masks[0].1)
            .to_string();
        assert_eq!(fire_bundle.primary_band, "RdNBR");
        assert!(fire_mask_json.contains("Image.mask"));
        assert!(fire_mask_json.contains("Image.updateMask"));
        assert!(fire_mask_json.contains("0.069"));
        assert!(fire_mask_json.contains("0.316"));
        assert!(fire_mask_json.contains("0.641"));
        assert!(fire_bundle
            .area_masks
            .iter()
            .any(|(k, _)| k == "moderate_severity_km2"));

        // 3. UrbanExpansion computes NDBI + NDVI built-up mask & expansion
        let urban_plan = recipes::plan_scientific_recipe(&recipes::RecipeRequest {
            recipe: "urban_expansion".into(),
            bbox: aoi,
            pre_start_date: Some("2020-05-01".into()),
            pre_end_date: Some("2020-09-30".into()),
            post_start_date: Some("2025-05-01".into()),
            post_end_date: Some("2025-09-30".into()),
            ..Default::default()
        })
        .unwrap();
        let urban_bundle = build_compound_recipe_dag(&urban_plan).unwrap();
        let urban_exp_json = urban_bundle
            .eb
            .clone()
            .build(&urban_bundle.area_masks[2].1)
            .to_string();
        assert_eq!(urban_bundle.primary_band, "delta_NDBI");
        assert!(urban_exp_json.contains("NDVI"));
        assert!(urban_exp_json.contains("NDBI"));

        // 4. DroughtNdviAnomaly applies DOY calendarRange + per-year seasonal median + stdDev
        let drought_plan = recipes::plan_scientific_recipe(&recipes::RecipeRequest {
            recipe: "drought_ndvi_anomaly".into(),
            bbox: aoi,
            baseline_start_date: Some("2019-06-01".into()),
            baseline_end_date: Some("2023-08-31".into()),
            start_date: Some("2024-06-01".into()),
            end_date: Some("2024-08-31".into()),
            ..Default::default()
        })
        .unwrap();
        let drought_bundle = build_compound_recipe_dag(&drought_plan).unwrap();
        let drought_json = drought_bundle
            .eb
            .clone()
            .build(&drought_bundle.primary_node)
            .to_string();
        assert_eq!(drought_bundle.primary_band, "NDVI_zscore");
        assert!(drought_json.contains("Filter.calendarRange"));
        assert!(drought_json.contains("day_of_year"));
        assert!(drought_json.contains("Reducer.stdDev"));
        assert!(drought_json.contains("scene_count"));

        // 5. CropPhenologyComposite builds multi-window collection filtered by scene_count > 0
        let crop_plan = recipes::plan_scientific_recipe(&recipes::RecipeRequest {
            recipe: "crop_phenology_composite".into(),
            bbox: aoi,
            start_date: Some("2025-03-01".into()),
            end_date: Some("2025-09-30".into()),
            phenology_index: Some("EVI".into()),
            ..Default::default()
        })
        .unwrap();
        let crop_bundle = build_compound_recipe_dag(&crop_plan).unwrap();
        let crop_json = crop_bundle
            .eb
            .clone()
            .build(&crop_bundle.primary_node)
            .to_string();
        assert!(crop_json.contains("ImageCollection.fromImages"));
        assert!(crop_json.contains("scene_count"));
        assert_eq!(crop_bundle.area_masks.len(), 2);

        // 6. SurfaceWaterChange uses DEM 30m slope mask and tracks gain/loss
        let water_plan = recipes::plan_scientific_recipe(&recipes::RecipeRequest {
            recipe: "surface_water_change".into(),
            bbox: aoi,
            pre_start_date: Some("2020-04-01".into()),
            pre_end_date: Some("2020-06-30".into()),
            post_start_date: Some("2025-04-01".into()),
            post_end_date: Some("2025-06-30".into()),
            water_index: Some("MNDWI".into()),
            ..Default::default()
        })
        .unwrap();
        let water_bundle = build_compound_recipe_dag(&water_plan).unwrap();
        let water_json = water_bundle
            .eb
            .clone()
            .build(&water_bundle.primary_node)
            .to_string();
        assert!(water_json.contains("COPERNICUS/DEM/GLO30"));
        assert!(water_json.contains("Terrain.slope"));
        assert!(water_json.contains("Image.setDefaultProjection"));

        // 7. build_time_series_windows honors exact step_days=30 on non-dividing 2025-01-01..2025-04-11
        let s = chrono::NaiveDate::from_ymd_opt(2025, 1, 1).unwrap();
        let e = chrono::NaiveDate::from_ymd_opt(2025, 4, 11).unwrap();
        assert_eq!(
            build_time_series_windows(s, e, Some(30), None),
            vec![
                ("2025-01-01".to_owned(), "2025-01-31".to_owned()),
                ("2025-01-31".to_owned(), "2025-03-02".to_owned()),
                ("2025-03-02".to_owned(), "2025-04-01".to_owned()),
                ("2025-04-01".to_owned(), "2025-04-11".to_owned()),
            ]
        );
    }

    #[test]
    fn parse_windows_registry_gee_proxy_supports_single_and_per_protocol_entries() {
        let disabled =
            "    ProxyEnable    REG_DWORD    0x0\n    ProxyServer    REG_SZ    127.0.0.1:7897\n";
        assert_eq!(
            parse_windows_registry_gee_proxy(disabled, "oauth2.googleapis.com"),
            None
        );

        let single =
            "    ProxyEnable    REG_DWORD    0x1\n    ProxyServer    REG_SZ    127.0.0.1:7897\n";
        assert_eq!(
            parse_windows_registry_gee_proxy(single, "oauth2.googleapis.com"),
            Some("http://127.0.0.1:7897".to_owned())
        );

        let per_proto = "    ProxyEnable    REG_DWORD    0x1\n    ProxyServer    REG_SZ    http=127.0.0.1:8080;https=127.0.0.1:7897\n";
        assert_eq!(
            parse_windows_registry_gee_proxy(per_proto, "oauth2.googleapis.com"),
            Some("http://127.0.0.1:7897".to_owned())
        );

        let http_only = "    ProxyEnable    REG_DWORD    0x1\n    ProxyServer    REG_SZ    http=127.0.0.1:8080\n";
        assert_eq!(
            parse_windows_registry_gee_proxy(http_only, "oauth2.googleapis.com"),
            Some("http://127.0.0.1:8080".to_owned())
        );

        let socks_only = "    ProxyEnable    REG_DWORD    0x1\n    ProxyServer    REG_SZ    socks=127.0.0.1:7897\n";
        assert_eq!(
            parse_windows_registry_gee_proxy(socks_only, "oauth2.googleapis.com"),
            Some("socks5h://127.0.0.1:7897".to_owned())
        );

        let with_override = "    ProxyEnable    REG_DWORD    0x1\n    ProxyServer    REG_SZ    127.0.0.1:7897\n    ProxyOverride    REG_SZ    <local>;*.googleapis.com\n";
        assert_eq!(
            parse_windows_registry_gee_proxy(with_override, "oauth2.googleapis.com"),
            None
        );
        assert_eq!(
            parse_windows_registry_gee_proxy(with_override, "accounts.google.com"),
            Some("http://127.0.0.1:7897".to_owned())
        );
        assert_eq!(
            parse_windows_registry_gee_proxy(with_override, "localhost"),
            None
        );
    }

    #[test]
    fn gee_oauth_proxy_sends_hostname_connect_without_local_dns_pinning() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock proxy");
        let proxy_addr = listener.local_addr().expect("mock proxy addr");
        let captured = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let captured_srv = std::sync::Arc::clone(&captured);
        let server = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 2048];
                let n = stream.read(&mut buf).unwrap_or(0);
                *captured_srv.lock().unwrap() = String::from_utf8_lossy(&buf[..n]).to_string();
                let _ = stream.write_all(b"HTTP/1.1 502 Bad Gateway\r\nConnection: close\r\n\r\n");
            }
        });

        let tmp = std::env::temp_dir().join(format!(
            "eostage-gee-proxy-connect-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        std::fs::create_dir_all(&tmp).expect("create temp dir");
        std::fs::write(
            tmp.join("network-settings.json"),
            format!(
                r#"{{"global_mode":"direct","proxy_enabled":true,"proxy_url":"http://{proxy_addr}","source_overrides":{{"gee":"manual"}}}}"#
            ),
        )
        .expect("write network settings");

        let client = build_gee_http_client(&tmp, 10).expect("build gee client");
        let _ = client
            .post("https://oauth2.googleapis.com/token")
            .form(&[("grant_type", "refresh_token")])
            .send();
        drop(client);
        let _ = server.join();
        let _ = std::fs::remove_dir_all(&tmp);

        let wire = captured.lock().unwrap().clone();
        assert!(
            wire.starts_with("CONNECT oauth2.googleapis.com:443 HTTP/1.1"),
            "GEE OAuth2 proxy request must preserve hostname for remote DNS/split-routing, got: {wire}"
        );
    }

    #[test]
    fn gee_diagnose_connection_redacts_proxy_and_runs_3_step_short_circuit_and_rpc() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        assert_eq!(
            redact_proxy_url_credentials("http://alice:supersecret@127.0.0.1:7890"),
            "http://<redacted>@127.0.0.1:7890"
        );
        assert_eq!(
            redact_proxy_url_credentials("socks5h://bob:pass@proxy.local:10808/path"),
            "socks5h://<redacted>@proxy.local:10808/path"
        );
        // Multi-URL reqwest error must redact credentials in the SECOND URL too and respect ')'/space bounds
        let multi = redact_proxy_url_credentials(
            "error sending request for url (https://earthengine.googleapis.com/) via proxy (http://alice:topsecret@127.0.0.1:7890) and fallback socks5://bob:pw2@127.0.0.1:10808",
        );
        assert!(!multi.contains("alice"), "{multi}");
        assert!(!multi.contains("topsecret"), "{multi}");
        assert!(!multi.contains("bob"), "{multi}");
        assert!(!multi.contains("pw2"), "{multi}");
        assert!(
            multi.contains("https://earthengine.googleapis.com/")
                && multi.contains("http://<redacted>@127.0.0.1:7890)")
                && multi.contains("socks5://<redacted>@127.0.0.1:10808"),
            "{multi}"
        );

        // Path-traversal / query-injection project_id must be rejected before Step 3 RPC
        assert!(is_valid_gee_project_id("ee-my_project.1"));
        assert!(is_valid_gee_project_id("example.com:my-project"));
        for bad_pid in [
            "../other",
            "proj/evil",
            "proj?a=1",
            "proj#frag",
            "a..b",
            ".",
            "..",
            "proj with space",
        ] {
            assert!(
                !is_valid_gee_project_id(bad_pid),
                "must reject invalid project_id {bad_pid}"
            );
        }

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock gee rpc");
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_srv = std::sync::Arc::clone(&stop);
        let server = std::thread::spawn(move || {
            while !stop_srv.load(std::sync::atomic::Ordering::Acquire) {
                let mut stream = match listener.accept() {
                    Ok((s, _)) => s,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    Err(_) => break,
                };
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                if req.starts_with("HEAD ") {
                    let _ = stream.write_all(
                        b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
                    );
                } else if req.contains("proj-denied") {
                    let body =
                        r#"{"error":{"code":403,"message":"Caller does not have IAM permission"}}"#;
                    let _ = stream.write_all(
                        format!(
                            "HTTP/1.1 403 Forbidden\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                            body.len(),
                            body
                        )
                        .as_bytes(),
                    );
                } else {
                    let body = r#"{"result":1}"#;
                    let _ = stream.write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                            body.len(),
                            body
                        )
                        .as_bytes(),
                    );
                }
            }
        });

        let tmp = std::env::temp_dir().join(format!(
            "eostage-gee-diag-3step-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        std::fs::create_dir_all(&tmp).unwrap();
        let base = format!("http://{addr}");

        // Missing credentials short-circuits at step 2
        let missing = diagnose_gee_connection_with_base(&tmp, &base, None, None, false);
        assert_eq!(missing["ok"], false);
        assert_eq!(missing["failed_step"], "credentials");
        assert_eq!(missing["error_code"], "CREDENTIAL_MISSING");
        assert_eq!(missing["steps"].as_array().unwrap().len(), 2);

        // IAM permission denied short-circuits at step 3
        let denied = diagnose_gee_connection_with_base(
            &tmp,
            &base,
            Some("proj-denied"),
            Some("ya29.test-oauth-token"),
            false,
        );
        assert_eq!(denied["ok"], false);
        assert_eq!(denied["failed_step"], "gee_rpc");
        assert_eq!(denied["error_code"], "IAM_PERMISSION_DENIED");
        assert_eq!(denied["steps"].as_array().unwrap().len(), 3);

        // Invalid project_id short-circuits at step 2 before any RPC call
        let bad_proj = diagnose_gee_connection_with_base(
            &tmp,
            &base,
            Some("../evil/project?x=1"),
            Some("ya29.test-oauth-token"),
            false,
        );
        assert_eq!(bad_proj["ok"], false);
        assert_eq!(bad_proj["failed_step"], "credentials");
        assert_eq!(bad_proj["error_code"], "INVALID_PROJECT_ID");
        assert_eq!(bad_proj["steps"].as_array().unwrap().len(), 2);

        // Full 3-step success
        let ok = diagnose_gee_connection_with_base(
            &tmp,
            &base,
            Some("proj-ok"),
            Some("ya29.test-oauth-token"),
            false,
        );
        assert_eq!(ok["ok"], true);
        assert_eq!(ok["project_id"], "proj-ok");
        assert_eq!(ok["steps"].as_array().unwrap().len(), 3);

        stop.store(true, std::sync::atomic::Ordering::Release);
        let _ = server.join();
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn gee_48mib_payload_limit_triggers_recursive_2x2_subdivision_and_stitches_exact_pixels() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        assert!(is_gee_payload_size_limit_error(
            "GEE_API_ERROR (HTTP 400): Total request size (62914560 bytes) must be less than or equal to 50331648 bytes."
        ));
        assert!(!is_gee_payload_size_limit_error(
            "GEE_API_ERROR (HTTP 403): Permission denied"
        ));

        let root_spec = ChunkTileSpec {
            cw: 64,
            ch: 64,
            tile_translate_x: 117.0,
            tile_translate_y: 32.0,
        };
        let scale_x = 0.01;
        let scale_y = -0.01;
        let calls = AtomicUsize::new(0);
        let abort = AtomicBool::new(false);

        let tile = fetch_and_decode_chunk_with_subdivision(
            root_spec,
            scale_x,
            scale_y,
            0,
            &abort,
            &|spec| {
                calls.fetch_add(1, Ordering::Relaxed);
                if spec.cw > 32 || spec.ch > 32 {
                    return Err(
                        "Total request size must be less than or equal to 50331648 bytes"
                            .to_owned(),
                    );
                }
                let mut pixels = Vec::with_capacity(spec.cw * spec.ch);
                for r in 0..spec.ch {
                    for c in 0..spec.cw {
                        let gx = ((spec.tile_translate_x - 117.0) / scale_x).round() as usize + c;
                        let gy = ((spec.tile_translate_y - 32.0) / scale_y).round() as usize + r;
                        pixels.push((gy * 1000 + gx) as f32);
                    }
                }
                Ok(build_synthetic_npy_v1(
                    spec.cw,
                    spec.ch,
                    &[("NDVI", "<f4")],
                    &pixels,
                ))
            },
        )
        .expect("recursive 2x2 subdivision must succeed");

        assert_eq!(calls.load(Ordering::Relaxed), 5); // 1 rejected root + 4 quadrants
        assert_eq!(tile.width, 64);
        assert_eq!(tile.height, 64);
        assert_eq!(tile.band_names, vec!["NDVI"]);
        for gy in 0..64 {
            for gx in 0..64 {
                let actual = tile.pixels[gy * 64 + gx];
                let expected = (gy * 1000 + gx) as f32;
                assert_eq!(actual, expected, "mismatch at ({gx}, {gy})");
            }
        }
    }

    #[test]
    fn application_open_geodata_query_routes_gee_diagnose_connection_to_cloud_suite() {
        let root = std::env::temp_dir().join(format!(
            "eostage_cmd_gee_diag_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        // Obtain a guaranteed-closed loopback port so Step 1 fails fast offline without network I/O.
        let closed_port = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap().port()
        };
        std::fs::write(
            root.join("network-settings.json"),
            serde_json::json!({
                "global_mode": "manual",
                "proxy_url": format!("127.0.0.1:{closed_port}"),
                "source_overrides": {
                    "gee": "manual"
                }
            })
            .to_string(),
        )
        .unwrap();

        let req: crate::geodata_tools::OpenGeodataQueryRequest =
            serde_json::from_value(serde_json::json!({
                "dataset": "gee_diagnose_connection",
                "gee_params": {}
            }))
            .expect("valid OpenGeodataQueryRequest");

        let res = crate::commands::execute_open_geodata_query_for_desktop(
            &root,
            &req,
            &|| true,
            &|_| {},
        )
        .expect(
            "gee_diagnose_connection must route to gee_cloud_suite, not UNSUPPORTED_OPEN_GEODATA_DATASET",
        );
        assert_eq!(res["ok"], serde_json::json!(false), "{res}");
        assert_eq!(
            res["failed_step"],
            serde_json::json!("network_proxy"),
            "{res}"
        );
        assert!(
            res["effective_proxy_redacted"]
                .as_str()
                .is_some_and(|p| p.contains(&closed_port.to_string())),
            "effective proxy must be reported: {res}"
        );
        assert!(
            res["steps"].as_array().is_some_and(|s| !s.is_empty()),
            "diagnostic steps must be populated: {res}"
        );

        // Reject invalid session_id and unsupported tool_name consistently with geodata_tools.
        let bad_sid_req: crate::geodata_tools::OpenGeodataQueryRequest =
            serde_json::from_value(serde_json::json!({
                "dataset": "gee_diagnose_connection",
                "session_id": "../escape"
            }))
            .unwrap();
        let bad_sid_err = crate::commands::execute_open_geodata_query_for_desktop(
            &root,
            &bad_sid_req,
            &|| true,
            &|_| {},
        )
        .expect_err("invalid session_id must be rejected");
        assert!(
            bad_sid_err.contains("GEE_ARTIFACT_INVALID_SESSION_ID"),
            "{bad_sid_err}"
        );

        let bad_tool_req: crate::geodata_tools::OpenGeodataQueryRequest =
            serde_json::from_value(serde_json::json!({
                "dataset": "gee_diagnose_connection",
                "tool_name": "download"
            }))
            .unwrap();
        let bad_tool_err = crate::commands::execute_open_geodata_query_for_desktop(
            &root,
            &bad_tool_req,
            &|| true,
            &|_| {},
        )
        .expect_err("unsupported tool_name must be rejected");
        assert!(
            bad_tool_err.contains("UNSUPPORTED_OPEN_GEODATA_TOOL"),
            "{bad_tool_err}"
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}
