//! Controlled desktop Web Search & Web Fetch tools for the EOStage Agent.
//!
//! Pure desktop client implementation:
//! - Persistent `WebSearchSettings` (`<root>/agent/web-search-settings.json`, no secrets)
//! - BYOK API keys stored exclusively in the OS keyring (`eostage:agent-web-search:<provider>`)
//! - SSRF-safe `web_fetch` (scheme allowlist, DNS pre-resolution IP block, IP pinning,
//!   hop-by-hop redirect validation, 2 MiB streaming cap, pure-Rust HTML-to-Markdown,
//!   and per-call random-nonce untrusted envelope isolation)
//! - `web_search` supporting Tavily / Exa / Serper / Brave / SearXNG / DuckDuckGo / Bing
//!   with 15-minute in-memory TTL caching and zero-key automatic fallback.

use std::collections::BTreeMap;
use std::io::Read;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use insar_agent::web::{
    classify_web_domain_quality, decode_html_entities, extract_html_title,
    extract_relevance_tokens, generate_web_nonce, html_to_markdown, parse_and_validate_http_url,
    resolve_and_validate_socket_addr, truncate_web_text, wrap_untrusted_web_content, ParsedHttpUrl,
    SsrfPolicy, WebDomainQuality, WebPolicyError, WEB_FETCH_MAX_BYTES, WEB_FETCH_MAX_CHARS,
    WEB_FETCH_MAX_REDIRECTS, WEB_HTTP_TIMEOUT_SECS, WEB_SEARCH_CACHE_TTL_SECS,
    WEB_SEARCH_MAX_RESULTS,
};
use insar_core::ProxyPolicy;
use insar_download::{
    delete_desktop_web_search_api_key, desktop_web_search_api_key_ready,
    store_desktop_web_search_api_key, with_desktop_web_search_api_key,
};
use reqwest::blocking::Client;
use reqwest::redirect::Policy as RedirectPolicy;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const SETTINGS_FILENAME: &str = "web-search-settings.json";
const MAX_CACHE_ENTRIES: usize = 64;
const USER_AGENT: &str = "EOStage-Desktop/1.0 (+https://eostage.org)";
const BING_MAX_REDIRECTS: usize = 3;
const BING_ALLOWED_REDIRECT_HOSTS: &[&str] = &["www.bing.com", "cn.bing.com", "global.bing.com"];

pub const BYOK_PROVIDERS: [&str; 4] = ["tavily", "exa", "serper", "brave"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum WebSearchProvider {
    #[default]
    Auto,
    Tavily,
    Exa,
    Serper,
    Brave,
    Searxng,
}

impl WebSearchProvider {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Tavily => "tavily",
            Self::Exa => "exa",
            Self::Serper => "serper",
            Self::Brave => "brave",
            Self::Searxng => "searxng",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WebSearchSettings {
    pub enabled: bool,
    pub provider: WebSearchProvider,
    pub searxng_url: String,
    pub allow_local_searxng: bool,
}

impl Default for WebSearchSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            provider: WebSearchProvider::Auto,
            searxng_url: String::new(),
            allow_local_searxng: false,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebSearchApiKeysReady {
    pub tavily: bool,
    pub exa: bool,
    pub serper: bool,
    pub brave: bool,
}

impl WebSearchApiKeysReady {
    pub fn load_from_keyring() -> Self {
        Self {
            tavily: desktop_web_search_api_key_ready("tavily").unwrap_or(false),
            exa: desktop_web_search_api_key_ready("exa").unwrap_or(false),
            serper: desktop_web_search_api_key_ready("serper").unwrap_or(false),
            brave: desktop_web_search_api_key_ready("brave").unwrap_or(false),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebSearchSettingsView {
    pub enabled: bool,
    pub provider: WebSearchProvider,
    pub searxng_url: String,
    pub allow_local_searxng: bool,
    pub api_keys_ready: WebSearchApiKeysReady,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebSearchSettingsSave {
    pub enabled: bool,
    pub provider: WebSearchProvider,
    #[serde(default)]
    pub searxng_url: String,
    #[serde(default)]
    pub allow_local_searxng: bool,
    /// Map of BYOK provider (`tavily`, `exa`, `serper`, `brave`):
    /// - Key omitted: leave existing keyring entry unchanged
    /// - `Some(empty_or_whitespace)` or `None`: delete keyring entry
    /// - `Some(non_empty)`: save trimmed API key in OS keyring
    #[serde(default)]
    pub api_keys: BTreeMap<String, Option<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebSearchTestResult {
    pub ok: bool,
    pub provider: String,
    pub result_count: usize,
    pub latency_ms: u64,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchResultEntry {
    pub url: String,
    pub domain: String,
    pub title: String,
    pub snippet: String,
    pub provider: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchExecutionOutcome {
    pub ok: bool,
    pub provider: String,
    pub query: String,
    pub focus: String,
    pub cached: bool,
    pub results: Vec<SearchResultEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebFetchOutcome {
    pub url: String,
    pub final_url: String,
    pub title: String,
    pub snippet: String,
    pub content: String,
    pub bytes_read: usize,
    pub content_type: String,
    pub status: u16,
    pub truncated: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct SearchEndpoints {
    pub tavily_url: String,
    pub exa_url: String,
    pub serper_url: String,
    pub brave_url: String,
    pub duckduckgo_url: String,
    pub bing_rss_url: String,
}

impl Default for SearchEndpoints {
    fn default() -> Self {
        Self {
            tavily_url: "https://api.tavily.com/search".to_owned(),
            exa_url: "https://api.exa.ai/search".to_owned(),
            serper_url: "https://google.serper.dev/search".to_owned(),
            brave_url: "https://api.search.brave.com/res/v1/web/search".to_owned(),
            duckduckgo_url: "https://html.duckduckgo.com/html/".to_owned(),
            bing_rss_url: "https://www.bing.com/search".to_owned(),
        }
    }
}

#[derive(Debug, Clone)]
struct CachedSearchEntry {
    inserted_at: Instant,
    outcome: SearchExecutionOutcome,
}

#[derive(Default)]
struct WebSearchCache {
    entries: BTreeMap<String, CachedSearchEntry>,
}

impl WebSearchCache {
    fn get(&mut self, key: &str, now: Instant) -> Option<SearchExecutionOutcome> {
        let ttl = Duration::from_secs(WEB_SEARCH_CACHE_TTL_SECS);
        self.entries
            .retain(|_, v| now.duration_since(v.inserted_at) < ttl);
        self.entries.get(key).map(|entry| {
            let mut out = entry.outcome.clone();
            out.cached = true;
            out
        })
    }

    fn insert(&mut self, key: String, outcome: SearchExecutionOutcome, now: Instant) {
        let ttl = Duration::from_secs(WEB_SEARCH_CACHE_TTL_SECS);
        self.entries
            .retain(|_, v| now.duration_since(v.inserted_at) < ttl);
        if self.entries.len() >= MAX_CACHE_ENTRIES {
            if let Some(oldest_key) = self
                .entries
                .iter()
                .min_by_key(|(_, v)| v.inserted_at)
                .map(|(k, _)| k.clone())
            {
                self.entries.remove(&oldest_key);
            }
        }
        self.entries.insert(
            key,
            CachedSearchEntry {
                inserted_at: now,
                outcome,
            },
        );
    }
}

static GLOBAL_SEARCH_CACHE: OnceLock<Mutex<WebSearchCache>> = OnceLock::new();

fn global_cache() -> &'static Mutex<WebSearchCache> {
    GLOBAL_SEARCH_CACHE.get_or_init(|| Mutex::new(WebSearchCache::default()))
}

fn settings_path(root: &Path) -> PathBuf {
    root.join("agent").join(SETTINGS_FILENAME)
}

pub fn load_web_search_settings_at(root: &Path) -> WebSearchSettings {
    let path = settings_path(root);
    let Ok(bytes) = std::fs::read(&path) else {
        return WebSearchSettings::default();
    };
    let mut settings: WebSearchSettings = serde_json::from_slice(&bytes).unwrap_or_default();
    settings.searxng_url = settings.searxng_url.trim().to_owned();
    settings
}

pub fn save_web_search_settings_at(
    root: &Path,
    settings: &WebSearchSettings,
) -> Result<(), String> {
    let dir = root.join("agent");
    std::fs::create_dir_all(&dir).map_err(|e| format!("create agent settings dir failed: {e}"))?;
    let path = settings_path(root);
    let tmp = path.with_extension("json.tmp");
    let json_bytes =
        serde_json::to_vec_pretty(settings).map_err(|e| format!("serialize failed: {e}"))?;
    std::fs::write(&tmp, &json_bytes).map_err(|e| format!("write tmp settings failed: {e}"))?;
    std::fs::rename(&tmp, &path).map_err(|e| format!("rename settings failed: {e}"))?;
    Ok(())
}

pub fn get_web_search_settings_view(root: &Path) -> WebSearchSettingsView {
    let settings = load_web_search_settings_at(root);
    WebSearchSettingsView {
        enabled: settings.enabled,
        provider: settings.provider,
        searxng_url: settings.searxng_url,
        allow_local_searxng: settings.allow_local_searxng,
        api_keys_ready: WebSearchApiKeysReady::load_from_keyring(),
    }
}

pub fn save_web_search_settings_view(
    root: &Path,
    save: WebSearchSettingsSave,
) -> Result<WebSearchSettingsView, String> {
    let trimmed_searxng = save.searxng_url.trim().to_owned();
    if !trimmed_searxng.is_empty() {
        let policy = SsrfPolicy {
            allow_private_targets: save.allow_local_searxng,
        };
        parse_and_validate_http_url(&trimmed_searxng, policy)
            .map_err(|e| format!("SearXNG URL invalid: {e}"))?;
    }

    for (provider_id, secret_opt) in &save.api_keys {
        if !BYOK_PROVIDERS.contains(&provider_id.as_str()) {
            return Err(format!("unknown web search provider: {provider_id}"));
        }
        match secret_opt {
            Some(secret) if !secret.trim().is_empty() => {
                store_desktop_web_search_api_key(provider_id, secret)
                    .map_err(|e| format!("failed to store {provider_id} key: {e}"))?;
            }
            _ => {
                let _ = delete_desktop_web_search_api_key(provider_id)
                    .map_err(|e| format!("failed to remove {provider_id} key: {e}"))?;
            }
        }
    }

    let persisted = WebSearchSettings {
        enabled: save.enabled,
        provider: save.provider,
        searxng_url: trimmed_searxng,
        allow_local_searxng: save.allow_local_searxng,
    };
    save_web_search_settings_at(root, &persisted)?;
    if let Ok(mut cache) = global_cache().lock() {
        cache.entries.clear();
    }
    Ok(get_web_search_settings_view(root))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PublicHopRoute {
    pub active_proxy: Option<String>,
    pub resolved_addr: Option<SocketAddr>,
}

fn build_pinned_fetch_client(host: &str, resolved_addr: SocketAddr) -> Result<Client, String> {
    // Always bypass proxies on user-supplied fetch/SearXNG targets so an HTTP proxy can never
    // reach private or loopback hosts on our behalf after IP pinning.
    Client::builder()
        .timeout(Duration::from_secs(WEB_HTTP_TIMEOUT_SECS))
        .connect_timeout(Duration::from_secs(WEB_HTTP_TIMEOUT_SECS))
        .redirect(RedirectPolicy::none())
        .user_agent(USER_AGENT)
        .resolve(host, resolved_addr)
        .no_proxy()
        .build()
        .map_err(|e| format!("failed to build HTTP client: {e}"))
}

pub(crate) fn resolve_public_hop_route_with(
    parsed: &ParsedHttpUrl,
    proxy_policy: ProxyPolicy,
    ssrf_policy: SsrfPolicy,
    pinned_override: Option<(&str, SocketAddr)>,
    allow_private_test: bool,
    proxy_lookup: &impl Fn(&str, &str, u16) -> Result<Option<String>, String>,
    dns_lookup: &impl Fn(&ParsedHttpUrl, SsrfPolicy) -> Result<SocketAddr, WebPolicyError>,
) -> Result<PublicHopRoute, String> {
    if let Some((_host, addr)) = pinned_override {
        return Ok(PublicHopRoute {
            active_proxy: None,
            resolved_addr: Some(addr),
        });
    }
    let active_proxy = if allow_private_test {
        None
    } else {
        match proxy_policy {
            ProxyPolicy::Direct => None,
            ProxyPolicy::Manual(manual) => Some(manual.url().to_owned()),
            ProxyPolicy::System => {
                proxy_lookup(&parsed.scheme, parsed.host_for_lookup(), parsed.port)?
            }
        }
    };
    if active_proxy.is_some() {
        // An explicit or verified system HTTP proxy applies to this URL: the proxy resolves
        // the remote hostname itself, and local DNS may be unavailable, return TUN Fake-IP
        // (`198.18.0.0/15`), or be ISP-poisoned. URL-level validation (`parse_and_validate_http_url`)
        // has already blocked localhost/.local/.internal and literal private/reserved IPs, so
        // skip local DNS pinning rejection here.
        let _ = dns_lookup;
        Ok(PublicHopRoute {
            active_proxy,
            resolved_addr: None,
        })
    } else {
        // Direct route (Direct policy or System mode with no active proxy for this URL):
        // fail closed on any DNS lookup failure or forbidden IP and pin the resolved SocketAddr.
        let addr = dns_lookup(parsed, ssrf_policy)
            .map_err(|e| format!("SSRF_BLOCKED: DNS blocked: {e}"))?;
        Ok(PublicHopRoute {
            active_proxy: None,
            resolved_addr: Some(addr),
        })
    }
}

pub(crate) fn build_client_from_public_route(
    host: &str,
    route: &PublicHopRoute,
) -> Result<Client, String> {
    let mut builder = Client::builder()
        .timeout(Duration::from_secs(WEB_HTTP_TIMEOUT_SECS))
        .connect_timeout(Duration::from_secs(WEB_HTTP_TIMEOUT_SECS))
        .redirect(RedirectPolicy::none())
        .user_agent(USER_AGENT)
        .no_proxy();
    if let Some(ref proxy_url) = route.active_proxy {
        let proxy =
            reqwest::Proxy::all(proxy_url).map_err(|e| format!("invalid proxy URL: {e}"))?;
        builder = builder.proxy(proxy);
    } else if let Some(addr) = route.resolved_addr {
        builder = builder.resolve(host, addr);
    } else {
        return Err("HTTP_CLIENT_INIT_FAILED: missing pinned IP for direct route".to_owned());
    }
    builder
        .build()
        .map_err(|e| format!("failed to build search HTTP client: {e}"))
}

fn build_public_search_client_for_url(
    endpoint: &str,
    proxy_policy: ProxyPolicy,
    allow_private_test: bool,
    proxy_lookup: &impl Fn(&str, &str, u16) -> Result<Option<String>, String>,
    dns_lookup: &impl Fn(&ParsedHttpUrl, SsrfPolicy) -> Result<SocketAddr, WebPolicyError>,
) -> Result<(ParsedHttpUrl, Client), String> {
    let policy = SsrfPolicy {
        allow_private_targets: allow_private_test,
    };
    let parsed = parse_and_validate_http_url(endpoint, policy)
        .map_err(|e| format!("SSRF_BLOCKED: endpoint blocked: {e}"))?;
    let route = resolve_public_hop_route_with(
        &parsed,
        proxy_policy,
        policy,
        None,
        allow_private_test,
        proxy_lookup,
        dns_lookup,
    )?;
    let client = build_client_from_public_route(parsed.host_for_lookup(), &route)?;
    Ok((parsed, client))
}

fn read_response_bounded(
    response: &mut reqwest::blocking::Response,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    if let Some(content_len) = response.content_length() {
        if content_len > max_bytes as u64 {
            return Err(format!(
                "BODY_TOO_LARGE: response Content-Length ({content_len} bytes) exceeds 2 MiB limit"
            ));
        }
    }
    let mut buf = Vec::new();
    let cap_plus_one = (max_bytes + 1) as u64;
    response
        .take(cap_plus_one)
        .read_to_end(&mut buf)
        .map_err(|e| format!("READ_FAILED: {e}"))?;
    if buf.len() > max_bytes {
        return Err(
            "BODY_TOO_LARGE: response exceeded 2 MiB streaming cap and was aborted".to_owned(),
        );
    }
    Ok(buf)
}

fn sanitize_content_type_category(content_type: &str) -> &'static str {
    let mime = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if mime.is_empty() {
        return "text/plain";
    }
    match mime.as_str() {
        "text/html" => "text/html",
        "application/xhtml+xml" => "application/xhtml+xml",
        "text/markdown" => "text/markdown",
        "text/plain" => "text/plain",
        "application/json" => "application/json",
        "application/xml" => "application/xml",
        "text/xml" => "text/xml",
        "application/rss+xml" => "application/rss+xml",
        "application/atom+xml" => "application/atom+xml",
        _ if mime.starts_with("text/") => "text/plain",
        _ if mime.ends_with("+json") => "application/json",
        _ if mime.ends_with("+xml") => "application/xml",
        _ => "unsupported",
    }
}

fn same_origin(a: &ParsedHttpUrl, b: &ParsedHttpUrl) -> bool {
    a.scheme == b.scheme && a.host == b.host && a.port == b.port
}

pub(crate) fn validate_redirect_target(
    current_url: &str,
    location: &str,
    policy: SsrfPolicy,
) -> Result<String, String> {
    let base = reqwest::Url::parse(current_url).map_err(|e| format!("URL_PARSE_FAILED: {e}"))?;
    let next_url = base
        .join(location.trim())
        .map_err(|e| format!("REDIRECT_INVALID: failed to resolve redirect target: {e}"))?;
    let candidate = next_url.to_string();
    let parsed = parse_and_validate_http_url(&candidate, policy)
        .map_err(|e| format!("SSRF_BLOCKED: {e}"))?;
    let _ = resolve_and_validate_socket_addr(&parsed, policy)
        .map_err(|e| format!("SSRF_BLOCKED: {e}"))?;
    Ok(parsed.normalized)
}

fn is_supported_text_content_type(content_type: &str) -> bool {
    sanitize_content_type_category(content_type) != "unsupported"
}

/// Validates and fetches a public web page with full SSRF defense:
/// - `http://` and `https://` only
/// - DNS resolution & IP blocklist checked BEFORE every hop
/// - IP pinning (`reqwest::blocking::ClientBuilder::resolve`)
/// - Manual redirect following (<= 5 hops), re-validating every redirect Location
/// - Streaming `2 MiB` byte limit (aborts immediately if exceeded)
/// - Pure-Rust HTML extraction + random-nonce untrusted envelope wrapping
#[cfg(test)]
pub(crate) fn fetch_web_page_with_policy(
    raw_url: &str,
    proxy_policy: ProxyPolicy,
    ssrf_policy: SsrfPolicy,
) -> Result<WebFetchOutcome, String> {
    let mut remote_contacted = false;
    fetch_web_page_tracked(raw_url, proxy_policy, ssrf_policy, &mut remote_contacted)
}

pub(crate) fn fetch_web_page_tracked(
    raw_url: &str,
    _proxy_policy: ProxyPolicy,
    ssrf_policy: SsrfPolicy,
    remote_contacted: &mut bool,
) -> Result<WebFetchOutcome, String> {
    let mut current_url = raw_url.trim().to_owned();
    let mut redirects = 0usize;

    loop {
        let parsed: ParsedHttpUrl = parse_and_validate_http_url(&current_url, ssrf_policy)
            .map_err(|e| format!("SSRF_BLOCKED: {e}"))?;
        let socket_addr = resolve_and_validate_socket_addr(&parsed, ssrf_policy)
            .map_err(|e| format!("SSRF_BLOCKED: {e}"))?;

        let client = build_pinned_fetch_client(parsed.host_for_lookup(), socket_addr)?;

        *remote_contacted = true;
        let mut response = client
            .get(&parsed.normalized)
            .header(
                "Accept",
                "text/html,application/xhtml+xml,text/plain,text/markdown,application/json;q=0.9",
            )
            .send()
            .map_err(|e| format!("FETCH_FAILED: {e}"))?;

        let status = response.status();
        if status.is_redirection() {
            redirects += 1;
            if redirects > WEB_FETCH_MAX_REDIRECTS {
                return Err(format!(
                    "REDIRECT_LIMIT_EXCEEDED: exceeded maximum {WEB_FETCH_MAX_REDIRECTS} redirects"
                ));
            }
            let Some(loc_header) = response.headers().get(reqwest::header::LOCATION) else {
                return Err(
                    "REDIRECT_INVALID: redirect response missing Location header".to_owned(),
                );
            };
            let loc_str = loc_header
                .to_str()
                .map_err(|_| "REDIRECT_INVALID: non-UTF-8 Location header".to_owned())?
                .trim();
            current_url = validate_redirect_target(&parsed.normalized, loc_str, ssrf_policy)?;
            continue;
        }

        if !status.is_success() {
            return Err(format!(
                "HTTP_ERROR: server returned HTTP {}",
                status.as_u16()
            ));
        }

        let raw_content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_owned();
        if !is_supported_text_content_type(&raw_content_type) {
            return Err(
                "UNSUPPORTED_CONTENT_TYPE: remote resource returned a non-text or unsupported media type"
                    .to_owned(),
            );
        }
        let content_type = sanitize_content_type_category(&raw_content_type).to_owned();

        let buf = read_response_bounded(&mut response, WEB_FETCH_MAX_BYTES)?;

        let bytes_read = buf.len();
        let raw_text = String::from_utf8_lossy(&buf).into_owned();
        let looks_html = content_type.contains("html")
            || raw_text.trim_start().starts_with("<!")
            || raw_text.to_ascii_lowercase().contains("<html");

        let (title, extracted) = if looks_html {
            let title = extract_html_title(&raw_text).unwrap_or_else(|| parsed.domain_label());
            let md = html_to_markdown(&raw_text);
            (title, md)
        } else {
            (parsed.domain_label(), raw_text)
        };

        let (bounded, truncated) = truncate_web_text(&extracted, WEB_FETCH_MAX_CHARS);
        let snippet: String = bounded.lines().take(3).collect::<Vec<_>>().join(" ");
        let nonce = generate_web_nonce();
        let wrapped =
            wrap_untrusted_web_content(&nonce, None, &parsed.normalized, Some(&title), &bounded);

        return Ok(WebFetchOutcome {
            url: raw_url.trim().to_owned(),
            final_url: parsed.normalized,
            title,
            snippet,
            content: wrapped,
            bytes_read,
            content_type,
            status: status.as_u16(),
            truncated,
        });
    }
}

pub fn execute_web_fetch(root: &Path, input: &Value, proxy_policy: ProxyPolicy) -> Value {
    let settings = load_web_search_settings_at(root);
    if !settings.enabled {
        return json!({
            "ok": false,
            "tool_id": "web_fetch",
            "remote_contacted": false,
            "remote_touched": false,
            "error": "WEB_SEARCH_DISABLED: Agent web search is disabled in Settings.",
        });
    }
    execute_web_fetch_with_policy(input, proxy_policy, SsrfPolicy::default())
}

pub(crate) fn execute_web_fetch_with_policy(
    input: &Value,
    proxy_policy: ProxyPolicy,
    ssrf_policy: SsrfPolicy,
) -> Value {
    let raw_url = input
        .get("url")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if raw_url.is_empty() {
        return json!({
            "ok": false,
            "tool_id": "web_fetch",
            "remote_contacted": false,
            "remote_touched": false,
            "error": "INVALID_URL: missing url or valid source_id",
        });
    }
    let mut remote_contacted = false;
    match fetch_web_page_tracked(raw_url, proxy_policy, ssrf_policy, &mut remote_contacted) {
        Ok(page) => json!({
            "ok": true,
            "remote_contacted": remote_contacted,
            "remote_touched": remote_contacted,
            "url": page.url,
            "final_url": page.final_url,
            "title": page.title,
            "snippet": page.snippet,
            "content": page.content,
            "bytes_read": page.bytes_read,
            "content_type": page.content_type,
            "status": page.status,
            "truncated": page.truncated,
        }),
        Err(err) => json!({
            "ok": false,
            "tool_id": "web_fetch",
            "remote_contacted": remote_contacted,
            "remote_touched": remote_contacted,
            "url": insar_agent::web::safe_url_for_trace(raw_url),
            "error": err,
        }),
    }
}

fn clean_result_entry(
    url: &str,
    title: &str,
    snippet: &str,
    provider: &str,
    allow_private: bool,
) -> Option<SearchResultEntry> {
    let parsed = parse_and_validate_http_url(
        url,
        SsrfPolicy {
            allow_private_targets: allow_private,
        },
    )
    .ok()?;
    let clean_title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    let clean_snippet = snippet.split_whitespace().collect::<Vec<_>>().join(" ");
    Some(SearchResultEntry {
        url: parsed.normalized.clone(),
        domain: parsed.domain_label(),
        title: if clean_title.is_empty() {
            parsed.domain_label()
        } else {
            clean_title
        },
        snippet: clean_snippet,
        provider: provider.to_owned(),
    })
}

struct AuthenticatedSearchParams<'a> {
    query: &'a str,
    max_results: usize,
    focus: &'a str,
    api_key: &'a str,
    endpoint: &'a str,
    proxy_policy: ProxyPolicy,
    allow_private_test: bool,
}

fn search_tavily(
    params: &AuthenticatedSearchParams<'_>,
    remote_contacted: &mut bool,
) -> Result<Vec<SearchResultEntry>, String> {
    search_tavily_with_resolvers(
        params,
        &crate::app_update::resolve_effective_system_proxy_url,
        &resolve_and_validate_socket_addr,
        remote_contacted,
    )
}

fn search_tavily_with_resolvers(
    params: &AuthenticatedSearchParams<'_>,
    proxy_lookup: &impl Fn(&str, &str, u16) -> Result<Option<String>, String>,
    dns_lookup: &impl Fn(&ParsedHttpUrl, SsrfPolicy) -> Result<SocketAddr, WebPolicyError>,
    remote_contacted: &mut bool,
) -> Result<Vec<SearchResultEntry>, String> {
    let &AuthenticatedSearchParams {
        query,
        max_results,
        focus,
        api_key,
        endpoint,
        proxy_policy,
        allow_private_test,
    } = params;
    let (parsed, client) = build_public_search_client_for_url(
        endpoint,
        proxy_policy,
        allow_private_test,
        proxy_lookup,
        dns_lookup,
    )?;
    let depth = if matches!(focus, "docs" | "papers") {
        "advanced"
    } else {
        "basic"
    };
    *remote_contacted = true;
    let mut resp = client
        .post(&parsed.normalized)
        .json(&json!({
            "api_key": api_key,
            "query": query,
            "search_depth": depth,
            "max_results": max_results,
            "include_answer": false,
        }))
        .send()
        .map_err(|e| format!("Tavily request failed: {e}"))?;
    if resp.status().is_redirection() {
        return Err(format!(
            "Tavily refused redirect (HTTP {}): redirects disabled for authenticated APIs",
            resp.status().as_u16()
        ));
    }
    if !resp.status().is_success() {
        return Err(format!("Tavily HTTP {}", resp.status().as_u16()));
    }
    let bytes = read_response_bounded(&mut resp, WEB_FETCH_MAX_BYTES)?;
    let body: Value =
        serde_json::from_slice(&bytes).map_err(|e| format!("Tavily invalid JSON: {e}"))?;
    let mut out = Vec::new();
    for item in body
        .get("results")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(url) = item.get("url").and_then(Value::as_str) else {
            continue;
        };
        let title = item.get("title").and_then(Value::as_str).unwrap_or("");
        let snippet = item.get("content").and_then(Value::as_str).unwrap_or("");
        if let Some(entry) = clean_result_entry(url, title, snippet, "tavily", allow_private_test) {
            out.push(entry);
            if out.len() >= max_results {
                break;
            }
        }
    }
    Ok(out)
}

fn search_exa(
    params: &AuthenticatedSearchParams<'_>,
    remote_contacted: &mut bool,
) -> Result<Vec<SearchResultEntry>, String> {
    let &AuthenticatedSearchParams {
        query,
        max_results,
        focus,
        api_key,
        endpoint,
        proxy_policy,
        allow_private_test,
    } = params;
    let (parsed, client) = build_public_search_client_for_url(
        endpoint,
        proxy_policy,
        allow_private_test,
        &crate::app_update::resolve_effective_system_proxy_url,
        &resolve_and_validate_socket_addr,
    )?;
    let mut payload = json!({
        "query": query,
        "numResults": max_results,
        "contents": { "highlights": { "maxCharacters": 320 } }
    });
    if focus == "papers" {
        payload["category"] = json!("research paper");
    }
    *remote_contacted = true;
    let mut resp = client
        .post(&parsed.normalized)
        .header("x-api-key", api_key)
        .json(&payload)
        .send()
        .map_err(|e| format!("Exa request failed: {e}"))?;
    if resp.status().is_redirection() {
        return Err(format!(
            "Exa refused redirect (HTTP {}): redirects disabled for authenticated APIs",
            resp.status().as_u16()
        ));
    }
    if !resp.status().is_success() {
        return Err(format!("Exa HTTP {}", resp.status().as_u16()));
    }
    let bytes = read_response_bounded(&mut resp, WEB_FETCH_MAX_BYTES)?;
    let body: Value =
        serde_json::from_slice(&bytes).map_err(|e| format!("Exa invalid JSON: {e}"))?;
    let mut out = Vec::new();
    for item in body
        .get("results")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(url) = item.get("url").and_then(Value::as_str) else {
            continue;
        };
        let title = item.get("title").and_then(Value::as_str).unwrap_or("");
        let snippet = item
            .get("highlights")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(Value::as_str)
            .or_else(|| item.get("text").and_then(Value::as_str))
            .unwrap_or("");
        if let Some(entry) = clean_result_entry(url, title, snippet, "exa", allow_private_test) {
            out.push(entry);
            if out.len() >= max_results {
                break;
            }
        }
    }
    Ok(out)
}

fn search_serper(
    query: &str,
    max_results: usize,
    api_key: &str,
    endpoint: &str,
    proxy_policy: ProxyPolicy,
    allow_private_test: bool,
    remote_contacted: &mut bool,
) -> Result<Vec<SearchResultEntry>, String> {
    let (parsed, client) = build_public_search_client_for_url(
        endpoint,
        proxy_policy,
        allow_private_test,
        &crate::app_update::resolve_effective_system_proxy_url,
        &resolve_and_validate_socket_addr,
    )?;
    *remote_contacted = true;
    let mut resp = client
        .post(&parsed.normalized)
        .header("X-API-KEY", api_key)
        .json(&json!({ "q": query, "num": max_results }))
        .send()
        .map_err(|e| format!("Serper request failed: {e}"))?;
    if resp.status().is_redirection() {
        return Err(format!(
            "Serper refused redirect (HTTP {}): redirects disabled for authenticated APIs",
            resp.status().as_u16()
        ));
    }
    if !resp.status().is_success() {
        return Err(format!("Serper HTTP {}", resp.status().as_u16()));
    }
    let bytes = read_response_bounded(&mut resp, WEB_FETCH_MAX_BYTES)?;
    let body: Value =
        serde_json::from_slice(&bytes).map_err(|e| format!("Serper invalid JSON: {e}"))?;
    let mut out = Vec::new();
    for item in body
        .get("organic")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(url) = item.get("link").and_then(Value::as_str) else {
            continue;
        };
        let title = item.get("title").and_then(Value::as_str).unwrap_or("");
        let snippet = item.get("snippet").and_then(Value::as_str).unwrap_or("");
        if let Some(entry) = clean_result_entry(url, title, snippet, "serper", allow_private_test) {
            out.push(entry);
            if out.len() >= max_results {
                break;
            }
        }
    }
    Ok(out)
}

fn search_brave(
    query: &str,
    max_results: usize,
    api_key: &str,
    endpoint: &str,
    proxy_policy: ProxyPolicy,
    allow_private_test: bool,
    remote_contacted: &mut bool,
) -> Result<Vec<SearchResultEntry>, String> {
    let (parsed, client) = build_public_search_client_for_url(
        endpoint,
        proxy_policy,
        allow_private_test,
        &crate::app_update::resolve_effective_system_proxy_url,
        &resolve_and_validate_socket_addr,
    )?;
    *remote_contacted = true;
    let mut resp = client
        .get(&parsed.normalized)
        .header("X-Subscription-Token", api_key)
        .header("Accept", "application/json")
        .query(&[("q", query), ("count", &max_results.to_string())])
        .send()
        .map_err(|e| format!("Brave Search request failed: {e}"))?;
    if resp.status().is_redirection() {
        return Err(format!(
            "Brave refused redirect (HTTP {}): redirects disabled for authenticated APIs",
            resp.status().as_u16()
        ));
    }
    if !resp.status().is_success() {
        return Err(format!("Brave Search HTTP {}", resp.status().as_u16()));
    }
    let bytes = read_response_bounded(&mut resp, WEB_FETCH_MAX_BYTES)?;
    let body: Value =
        serde_json::from_slice(&bytes).map_err(|e| format!("Brave invalid JSON: {e}"))?;
    let mut out = Vec::new();
    for item in body
        .get("web")
        .and_then(|w| w.get("results"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(url) = item.get("url").and_then(Value::as_str) else {
            continue;
        };
        let title = item.get("title").and_then(Value::as_str).unwrap_or("");
        let snippet = item
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("");
        if let Some(entry) = clean_result_entry(url, title, snippet, "brave", allow_private_test) {
            out.push(entry);
            if out.len() >= max_results {
                break;
            }
        }
    }
    Ok(out)
}

fn search_searxng(
    query: &str,
    max_results: usize,
    base_url: &str,
    allow_local: bool,
    _proxy_policy: ProxyPolicy,
    allow_private_test: bool,
    remote_contacted: &mut bool,
) -> Result<Vec<SearchResultEntry>, String> {
    let initial_policy = SsrfPolicy {
        allow_private_targets: allow_local,
    };
    let initial_parsed = parse_and_validate_http_url(base_url, initial_policy)
        .map_err(|e| format!("SearXNG URL blocked: {e}"))?;
    let initial_endpoint = format!("{}/search", initial_parsed.normalized.trim_end_matches('/'));
    let mut current_url = initial_endpoint;
    let mut redirects = 0usize;

    let bytes = loop {
        let parsed = parse_and_validate_http_url(&current_url, initial_policy)
            .map_err(|e| format!("SSRF_BLOCKED: SearXNG hop blocked: {e}"))?;
        let addr = resolve_and_validate_socket_addr(&parsed, initial_policy)
            .map_err(|e| format!("SSRF_BLOCKED: SearXNG DNS blocked: {e}"))?;
        // Use pinned direct IP resolution with no proxy fallback consistently on the first
        // local hop and every validated same-origin redirect hop.
        let client = build_pinned_fetch_client(parsed.host_for_lookup(), addr)?;
        let req = if redirects == 0 {
            client
                .get(&parsed.normalized)
                .query(&[("q", query), ("format", "json")])
        } else {
            client.get(&parsed.normalized)
        };
        *remote_contacted = true;
        let mut resp = req
            .send()
            .map_err(|e| format!("SearXNG request failed: {e}"))?;
        if resp.status().is_redirection() {
            redirects += 1;
            if redirects > 3 {
                return Err("REDIRECT_LIMIT_EXCEEDED: SearXNG exceeded max 3 redirects".to_owned());
            }
            let Some(loc) = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
            else {
                return Err("REDIRECT_INVALID: SearXNG redirect missing Location".to_owned());
            };
            // Strictly reject ALL cross-origin redirects (both public and private), while
            // consistently permitting opted-in same-origin self-redirects on local instances.
            let base = reqwest::Url::parse(&parsed.normalized)
                .map_err(|e| format!("URL_PARSE_FAILED: {e}"))?;
            let joined = base
                .join(loc.trim())
                .map_err(|e| format!("REDIRECT_INVALID: {e}"))?
                .to_string();
            let candidate = parse_and_validate_http_url(
                &joined,
                SsrfPolicy {
                    allow_private_targets: true,
                },
            )
            .map_err(|e| format!("SSRF_BLOCKED: {e}"))?;
            if !same_origin(&initial_parsed, &candidate) {
                return Err("SSRF_BLOCKED: SearXNG cross-origin redirects are forbidden".to_owned());
            }
            current_url = validate_redirect_target(&parsed.normalized, loc, initial_policy)?;
            continue;
        }
        if !resp.status().is_success() {
            return Err(format!("SearXNG HTTP {}", resp.status().as_u16()));
        }
        break read_response_bounded(&mut resp, WEB_FETCH_MAX_BYTES)?;
    };
    let body: Value =
        serde_json::from_slice(&bytes).map_err(|e| format!("SearXNG invalid JSON: {e}"))?;
    let mut out = Vec::new();
    for item in body
        .get("results")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(url) = item.get("url").and_then(Value::as_str) else {
            continue;
        };
        let title = item.get("title").and_then(Value::as_str).unwrap_or("");
        let snippet = item.get("content").and_then(Value::as_str).unwrap_or("");
        if let Some(entry) = clean_result_entry(
            url,
            title,
            snippet,
            "searxng",
            allow_local || allow_private_test,
        ) {
            out.push(entry);
            if out.len() >= max_results {
                break;
            }
        }
    }
    Ok(out)
}

fn decode_ddg_redirect_href(href: &str) -> String {
    let decoded_entities = decode_html_entities(href);
    let normalized = if decoded_entities.starts_with("//") {
        format!("https:{decoded_entities}")
    } else {
        decoded_entities
    };
    if let Ok(parsed) = reqwest::Url::parse(&normalized) {
        if parsed.path().starts_with("/l/") {
            for (k, v) in parsed.query_pairs() {
                if k == "uddg" && !v.is_empty() {
                    return v.into_owned();
                }
            }
        }
    }
    normalized
}

fn strip_tags_text(fragment: &str) -> String {
    let mut out = String::with_capacity(fragment.len());
    let mut inside_tag = false;
    for ch in fragment.chars() {
        match ch {
            '<' => inside_tag = true,
            '>' => {
                inside_tag = false;
                out.push(' ');
            }
            _ if !inside_tag => out.push(ch),
            _ => {}
        }
    }
    decode_html_entities(&out)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn floor_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

pub(crate) fn parse_duckduckgo_html(
    html: &str,
    max_results: usize,
    allow_private_test: bool,
) -> Vec<SearchResultEntry> {
    let mut out = Vec::new();
    let lower = html.to_ascii_lowercase();
    let mut cursor = 0usize;
    while out.len() < max_results && cursor < html.len() {
        let Some(lower_tail) = lower.get(cursor..) else {
            break;
        };
        let Some(rel) = lower_tail.find("result__a") else {
            break;
        };
        let marker = cursor + rel;
        let Some(tag_start) = html.get(..marker).and_then(|s| s.rfind('<')) else {
            cursor = floor_char_boundary(html, marker + 9);
            continue;
        };
        let Some(tag_end_rel) = html.get(tag_start..).and_then(|s| s.find('>')) else {
            break;
        };
        let Some(open_tag) = html.get(tag_start..tag_start + tag_end_rel) else {
            break;
        };
        let after_open = tag_start + tag_end_rel + 1;
        let Some(close_rel) = lower.get(after_open..).and_then(|s| s.find("</a>")) else {
            cursor = after_open;
            continue;
        };
        let raw_title = html
            .get(after_open..after_open + close_rel)
            .map(strip_tags_text)
            .unwrap_or_default();
        cursor = after_open + close_rel + 4;

        let Some(href) = extract_tag_attr(open_tag, "href") else {
            continue;
        };
        let target_url = decode_ddg_redirect_href(&href);

        let window_end = floor_char_boundary(html, cursor.saturating_add(1200));
        let tail = html.get(cursor..window_end).unwrap_or("");
        let tail_lower = tail.to_ascii_lowercase();
        let snippet = if let Some(s_idx) = tail_lower.find("result__snippet") {
            if let Some(gt_rel) = tail.get(s_idx..).and_then(|s| s.find('>')) {
                let s_body_start = s_idx + gt_rel + 1;
                let s_body = tail.get(s_body_start..).unwrap_or("");
                let s_body_lower = tail_lower.get(s_body_start..).unwrap_or("");
                let s_end_rel = s_body_lower
                    .find("</a>")
                    .or_else(|| s_body_lower.find("</div"))
                    .or_else(|| s_body_lower.find("</span"))
                    .unwrap_or_else(|| floor_char_boundary(s_body, 400));
                s_body
                    .get(..s_end_rel)
                    .map(strip_tags_text)
                    .unwrap_or_default()
            } else {
                String::new()
            }
        } else {
            String::new()
        };

        if let Some(entry) = clean_result_entry(
            &target_url,
            &raw_title,
            &snippet,
            "duckduckgo",
            allow_private_test,
        ) {
            out.push(entry);
        }
    }
    out
}

fn search_duckduckgo(
    query: &str,
    max_results: usize,
    endpoint: &str,
    proxy_policy: ProxyPolicy,
    allow_private_test: bool,
    remote_contacted: &mut bool,
) -> Result<Vec<SearchResultEntry>, String> {
    search_duckduckgo_with_resolvers(
        query,
        max_results,
        endpoint,
        proxy_policy,
        allow_private_test,
        &crate::app_update::resolve_effective_system_proxy_url,
        &resolve_and_validate_socket_addr,
        remote_contacted,
    )
}

#[allow(clippy::too_many_arguments)]
fn search_duckduckgo_with_resolvers(
    query: &str,
    max_results: usize,
    endpoint: &str,
    proxy_policy: ProxyPolicy,
    allow_private_test: bool,
    proxy_lookup: &impl Fn(&str, &str, u16) -> Result<Option<String>, String>,
    dns_lookup: &impl Fn(&ParsedHttpUrl, SsrfPolicy) -> Result<SocketAddr, WebPolicyError>,
    remote_contacted: &mut bool,
) -> Result<Vec<SearchResultEntry>, String> {
    let (parsed, client) = build_public_search_client_for_url(
        endpoint,
        proxy_policy,
        allow_private_test,
        proxy_lookup,
        dns_lookup,
    )?;
    *remote_contacted = true;
    let mut resp = client
        .post(&parsed.normalized)
        .form(&[("q", query), ("kl", "")])
        .send()
        .map_err(|e| format!("DuckDuckGo request failed: {e}"))?;
    if resp.status().is_redirection() {
        return Err(format!(
            "DuckDuckGo refused redirect (HTTP {})",
            resp.status().as_u16()
        ));
    }
    if !resp.status().is_success() {
        return Err(format!("DuckDuckGo HTTP {}", resp.status().as_u16()));
    }
    let bytes = read_response_bounded(&mut resp, WEB_FETCH_MAX_BYTES)?;
    let body = String::from_utf8_lossy(&bytes).into_owned();
    let lower = body.to_ascii_lowercase();
    if lower.contains("anomaly.js") || lower.contains("bots use duckduckgo") {
        return Err("DuckDuckGo rate-limited or bot check".to_owned());
    }
    let parsed = parse_duckduckgo_html(&body, max_results, allow_private_test);
    if parsed.is_empty() {
        return Err("DuckDuckGo returned 0 parsable results".to_owned());
    }
    Ok(parsed)
}

pub(crate) fn parse_bing_rss(
    xml: &str,
    max_results: usize,
    allow_private_test: bool,
) -> Vec<SearchResultEntry> {
    let mut out = Vec::new();
    let lower = xml.to_ascii_lowercase();
    let mut cursor = 0usize;
    while out.len() < max_results {
        let Some(item_start_rel) = lower[cursor..].find("<item>") else {
            break;
        };
        let item_start = cursor + item_start_rel + 6;
        let Some(item_end_rel) = lower[item_start..].find("</item>") else {
            break;
        };
        let item_xml = &xml[item_start..item_start + item_end_rel];
        cursor = item_start + item_end_rel + 7;

        let link = extract_xml_tag(item_xml, "link").unwrap_or_default();
        let title = extract_xml_tag(item_xml, "title").unwrap_or_default();
        let desc = extract_xml_tag(item_xml, "description").unwrap_or_default();
        if let Some(entry) = clean_result_entry(
            &decode_html_entities(&link),
            &strip_tags_text(&title),
            &strip_tags_text(&desc),
            "bing",
            allow_private_test,
        ) {
            out.push(entry);
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn validate_bing_redirect_hop_with(
    current_url: &str,
    location: &str,
    policy: SsrfPolicy,
    proxy_policy: ProxyPolicy,
    require_https: bool,
    host_pins: &[(&str, SocketAddr)],
    proxy_lookup: &impl Fn(&str, &str, u16) -> Result<Option<String>, String>,
    dns_lookup: &impl Fn(&ParsedHttpUrl, SsrfPolicy) -> Result<SocketAddr, WebPolicyError>,
) -> Result<(ParsedHttpUrl, PublicHopRoute), String> {
    let base = reqwest::Url::parse(current_url).map_err(|e| format!("URL_PARSE_FAILED: {e}"))?;
    let candidate = base
        .join(location.trim())
        .map_err(|e| format!("REDIRECT_INVALID: failed to resolve Bing redirect target: {e}"))?
        .to_string();
    let parsed = parse_and_validate_http_url(&candidate, policy)
        .map_err(|e| format!("SSRF_BLOCKED: {e}"))?;
    if require_https && parsed.scheme != "https" {
        return Err("SSRF_BLOCKED: Bing redirect must use HTTPS".to_owned());
    }
    let allowed_host = BING_ALLOWED_REDIRECT_HOSTS
        .iter()
        .any(|host| parsed.host.eq_ignore_ascii_case(host));
    if !allowed_host {
        return Err(format!(
            "SSRF_BLOCKED: Bing redirect host '{}' is not in allowlist",
            parsed.host
        ));
    }
    let matching_pin = host_pins
        .iter()
        .find(|(h, _)| parsed.host.eq_ignore_ascii_case(h))
        .copied();
    let route = resolve_public_hop_route_with(
        &parsed,
        proxy_policy,
        policy,
        matching_pin,
        false,
        proxy_lookup,
        dns_lookup,
    )?;
    Ok((parsed, route))
}

fn search_bing_rss(
    query: &str,
    max_results: usize,
    endpoint: &str,
    proxy_policy: ProxyPolicy,
    allow_private_test: bool,
    remote_contacted: &mut bool,
) -> Result<Vec<SearchResultEntry>, String> {
    search_bing_rss_with_resolvers(
        query,
        max_results,
        endpoint,
        proxy_policy,
        allow_private_test,
        &[],
        true,
        &crate::app_update::resolve_effective_system_proxy_url,
        &resolve_and_validate_socket_addr,
        remote_contacted,
    )
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn search_bing_rss_with_pins(
    query: &str,
    max_results: usize,
    endpoint: &str,
    proxy_policy: ProxyPolicy,
    allow_private_test: bool,
    host_pins: &[(&str, SocketAddr)],
    require_https_redirects: bool,
    remote_contacted: &mut bool,
) -> Result<Vec<SearchResultEntry>, String> {
    search_bing_rss_with_resolvers(
        query,
        max_results,
        endpoint,
        proxy_policy,
        allow_private_test,
        host_pins,
        require_https_redirects,
        &crate::app_update::resolve_effective_system_proxy_url,
        &resolve_and_validate_socket_addr,
        remote_contacted,
    )
}

#[allow(clippy::too_many_arguments)]
fn search_bing_rss_with_resolvers(
    query: &str,
    max_results: usize,
    endpoint: &str,
    proxy_policy: ProxyPolicy,
    allow_private_test: bool,
    host_pins: &[(&str, SocketAddr)],
    require_https_redirects: bool,
    proxy_lookup: &impl Fn(&str, &str, u16) -> Result<Option<String>, String>,
    dns_lookup: &impl Fn(&ParsedHttpUrl, SsrfPolicy) -> Result<SocketAddr, WebPolicyError>,
    remote_contacted: &mut bool,
) -> Result<Vec<SearchResultEntry>, String> {
    let initial_policy = SsrfPolicy {
        allow_private_targets: allow_private_test,
    };
    let redirect_ssrf_policy = SsrfPolicy::default();
    let initial_parsed = parse_and_validate_http_url(endpoint, initial_policy)
        .map_err(|e| format!("SSRF_BLOCKED: Bing endpoint blocked: {e}"))?;
    let initial_pin = host_pins
        .iter()
        .find(|(h, _)| initial_parsed.host.eq_ignore_ascii_case(h))
        .copied();
    let initial_route = resolve_public_hop_route_with(
        &initial_parsed,
        proxy_policy,
        initial_policy,
        initial_pin,
        allow_private_test,
        proxy_lookup,
        dns_lookup,
    )?;

    let mut current_hop = (initial_parsed, initial_route);
    let mut redirects = 0usize;

    let bytes = loop {
        let (parsed, route) = current_hop;
        let client = build_client_from_public_route(parsed.host_for_lookup(), &route)?;
        *remote_contacted = true;
        let req = if redirects == 0 {
            client.get(&parsed.normalized).query(&[
                ("q", query),
                ("format", "rss"),
                ("count", &max_results.to_string()),
            ])
        } else {
            client.get(&parsed.normalized)
        };
        let mut resp = req
            .send()
            .map_err(|e| format!("Bing search request failed: {e}"))?;
        if resp.status().is_redirection() {
            redirects += 1;
            if redirects > BING_MAX_REDIRECTS {
                return Err(format!(
                    "REDIRECT_LIMIT_EXCEEDED: Bing exceeded max {BING_MAX_REDIRECTS} redirects"
                ));
            }
            let Some(loc) = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
            else {
                return Err("REDIRECT_INVALID: Bing redirect missing Location".to_owned());
            };
            current_hop = validate_bing_redirect_hop_with(
                &parsed.normalized,
                loc,
                redirect_ssrf_policy,
                proxy_policy,
                require_https_redirects,
                host_pins,
                proxy_lookup,
                dns_lookup,
            )?;
            continue;
        }
        if !resp.status().is_success() {
            return Err(format!("Bing HTTP {}", resp.status().as_u16()));
        }
        break read_response_bounded(&mut resp, WEB_FETCH_MAX_BYTES)?;
    };
    let body = String::from_utf8_lossy(&bytes).into_owned();
    let parsed = parse_bing_rss(&body, max_results, allow_private_test);
    if parsed.is_empty() {
        return Err("Bing returned 0 parsable results".to_owned());
    }
    Ok(parsed)
}

fn extract_xml_tag(xml: &str, tag: &str) -> Option<String> {
    let lower = xml.to_ascii_lowercase();
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = lower.find(&open)? + open.len();
    let end = start + lower.get(start..)?.find(&close)?;
    xml.get(start..end).map(|s| s.trim().to_owned())
}

fn extract_tag_attr(tag: &str, attr: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let needle = format!("{attr}=");
    let pos = lower.find(&needle)?;
    let rest = tag.get(pos + needle.len()..)?.trim_start();
    if let Some(q) = rest.chars().next().filter(|c| *c == '"' || *c == '\'') {
        let inner = rest.get(1..)?;
        let end = inner.find(q)?;
        inner.get(..end).map(str::to_owned)
    } else {
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        rest.get(..end).map(str::to_owned)
    }
}

fn format_query_with_focus(query: &str, focus: &str) -> String {
    let q = query.trim();
    match focus {
        "docs" => q.to_owned(),
        "data" => q.to_owned(),
        "papers" => q.to_owned(),
        _ => q.to_owned(),
    }
}

/// Filters out low-signal content-farm / scraper spam when higher-signal results exist
/// and ranks authoritative documentation/scientific domains ahead of secondary aggregators.
pub(crate) fn filter_and_rank_search_results(
    items: Vec<SearchResultEntry>,
    query: &str,
    max_results: usize,
) -> Vec<SearchResultEntry> {
    if items.is_empty() || max_results == 0 {
        return Vec::new();
    }
    let mut deduped: Vec<SearchResultEntry> = Vec::with_capacity(items.len());
    let mut seen_urls = std::collections::BTreeSet::new();
    for item in items {
        let key = item
            .url
            .split('#')
            .next()
            .unwrap_or(&item.url)
            .trim_end_matches('/')
            .to_ascii_lowercase();
        if !key.is_empty() && seen_urls.insert(key) {
            deduped.push(item);
        }
    }

    let query_tokens = extract_relevance_tokens(query);
    let mut scored: Vec<(usize, WebDomainQuality, usize, SearchResultEntry)> = deduped
        .into_iter()
        .enumerate()
        .map(|(idx, item)| {
            let quality = classify_web_domain_quality(&item.url);
            let item_tokens = extract_relevance_tokens(&format!(
                "{} {} {}",
                item.title, item.snippet, item.domain
            ));
            let overlap = if query_tokens.is_empty() {
                1
            } else {
                query_tokens.intersection(&item_tokens).count()
            };
            (idx, quality, overlap, item)
        })
        .collect();

    let has_non_spam = scored
        .iter()
        .any(|(_, q, _, _)| *q != WebDomainQuality::LowSignalSpam);
    if has_non_spam {
        scored.retain(|(_, q, _, _)| *q != WebDomainQuality::LowSignalSpam);
    }

    scored.sort_by(|a, b| {
        let a_has_match = a.2 > 0;
        let b_has_match = b.2 > 0;
        b_has_match
            .cmp(&a_has_match)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| b.2.cmp(&a.2))
            .then_with(|| a.0.cmp(&b.0))
    });
    scored.truncate(max_results);
    scored.into_iter().map(|(_, _, _, item)| item).collect()
}

pub(crate) struct SearchRequest<'a> {
    pub settings: &'a WebSearchSettings,
    pub query: &'a str,
    pub focus: &'a str,
    pub max_results: usize,
    pub proxy_policy: ProxyPolicy,
    pub endpoints: &'a SearchEndpoints,
    pub use_cache: bool,
    pub allow_private_test: bool,
}

pub(crate) fn run_search_with_endpoints(
    req: &SearchRequest<'_>,
    key_lookup: impl Fn(&str) -> Option<String>,
) -> Result<SearchExecutionOutcome, String> {
    let mut remote_contacted = false;
    run_search_with_endpoints_tracked(req, key_lookup, &mut remote_contacted)
}

pub(crate) fn run_search_with_endpoints_tracked(
    req: &SearchRequest<'_>,
    key_lookup: impl Fn(&str) -> Option<String>,
    remote_contacted: &mut bool,
) -> Result<SearchExecutionOutcome, String> {
    let &SearchRequest {
        settings,
        query,
        focus,
        max_results,
        proxy_policy,
        endpoints,
        use_cache,
        allow_private_test,
    } = req;
    let trimmed_query = query.trim();
    if trimmed_query.is_empty() {
        return Err("INVALID_QUERY: query cannot be empty".to_owned());
    }
    let effective_max = max_results.clamp(1, WEB_SEARCH_MAX_RESULTS);
    let effective_focus = match focus.trim().to_ascii_lowercase().as_str() {
        "docs" | "data" | "papers" | "general" => focus.trim().to_ascii_lowercase(),
        _ => "general".to_owned(),
    };
    let effective_query = format_query_with_focus(trimmed_query, &effective_focus);

    let cache_key = format!(
        "{}::{}::{}::{}::{}",
        settings.provider.as_str(),
        effective_focus,
        effective_max,
        settings.searxng_url,
        effective_query.to_ascii_lowercase()
    );
    if use_cache {
        if let Ok(mut cache) = global_cache().lock() {
            if let Some(hit) = cache.get(&cache_key, Instant::now()) {
                return Ok(hit);
            }
        }
    }

    let mut attempt_errors: Vec<String> = Vec::new();
    let mut try_provider = |provider_name: &str| -> Option<SearchExecutionOutcome> {
        let res = match provider_name {
            "tavily" => {
                let Some(key) = key_lookup("tavily") else {
                    attempt_errors.push("tavily: API key not configured".to_owned());
                    return None;
                };
                search_tavily(
                    &AuthenticatedSearchParams {
                        query: &effective_query,
                        max_results: effective_max,
                        focus: &effective_focus,
                        api_key: &key,
                        endpoint: &endpoints.tavily_url,
                        proxy_policy,
                        allow_private_test,
                    },
                    remote_contacted,
                )
            }
            "exa" => {
                let Some(key) = key_lookup("exa") else {
                    attempt_errors.push("exa: API key not configured".to_owned());
                    return None;
                };
                search_exa(
                    &AuthenticatedSearchParams {
                        query: &effective_query,
                        max_results: effective_max,
                        focus: &effective_focus,
                        api_key: &key,
                        endpoint: &endpoints.exa_url,
                        proxy_policy,
                        allow_private_test,
                    },
                    remote_contacted,
                )
            }
            "serper" => {
                let Some(key) = key_lookup("serper") else {
                    attempt_errors.push("serper: API key not configured".to_owned());
                    return None;
                };
                search_serper(
                    &effective_query,
                    effective_max,
                    &key,
                    &endpoints.serper_url,
                    proxy_policy,
                    allow_private_test,
                    remote_contacted,
                )
            }
            "brave" => {
                let Some(key) = key_lookup("brave") else {
                    attempt_errors.push("brave: API key not configured".to_owned());
                    return None;
                };
                search_brave(
                    &effective_query,
                    effective_max,
                    &key,
                    &endpoints.brave_url,
                    proxy_policy,
                    allow_private_test,
                    remote_contacted,
                )
            }
            "searxng" => {
                if settings.searxng_url.trim().is_empty() {
                    attempt_errors.push("searxng: endpoint URL not configured".to_owned());
                    return None;
                }
                let candidate_max = (effective_max * 2).clamp(effective_max, 16);
                search_searxng(
                    &effective_query,
                    candidate_max,
                    &settings.searxng_url,
                    settings.allow_local_searxng,
                    proxy_policy,
                    allow_private_test,
                    remote_contacted,
                )
            }
            "duckduckgo" => {
                let candidate_max = (effective_max * 2).clamp(effective_max, 16);
                search_duckduckgo(
                    &effective_query,
                    candidate_max,
                    &endpoints.duckduckgo_url,
                    proxy_policy,
                    allow_private_test,
                    remote_contacted,
                )
            }
            "bing" => {
                let candidate_max = (effective_max * 2).clamp(effective_max, 16);
                search_bing_rss(
                    &effective_query,
                    candidate_max,
                    &endpoints.bing_rss_url,
                    proxy_policy,
                    allow_private_test,
                    remote_contacted,
                )
            }
            other => {
                attempt_errors.push(format!("unknown provider {other}"));
                return None;
            }
        };
        match res {
            Ok(results) => {
                let filtered =
                    filter_and_rank_search_results(results, trimmed_query, effective_max);
                if filtered.is_empty() {
                    attempt_errors.push(format!("{provider_name}: 0 quality results"));
                    return None;
                }
                Some(SearchExecutionOutcome {
                    ok: true,
                    provider: provider_name.to_owned(),
                    query: trimmed_query.to_owned(),
                    focus: effective_focus.clone(),
                    cached: false,
                    results: filtered,
                })
            }
            Err(err) => {
                attempt_errors.push(err);
                None
            }
        }
    };

    let outcome = match settings.provider {
        WebSearchProvider::Tavily => try_provider("tavily"),
        WebSearchProvider::Exa => try_provider("exa"),
        WebSearchProvider::Serper => try_provider("serper"),
        WebSearchProvider::Brave => try_provider("brave"),
        WebSearchProvider::Searxng => try_provider("searxng"),
        WebSearchProvider::Auto => {
            let mut candidates: Vec<&'static str> = Vec::new();
            for p in BYOK_PROVIDERS {
                if key_lookup(p).is_some() {
                    candidates.push(p);
                }
            }
            if !settings.searxng_url.trim().is_empty() {
                candidates.push("searxng");
            }
            candidates.push("duckduckgo");
            candidates.push("bing");
            let mut found = None;
            for candidate in candidates {
                if let Some(hit) = try_provider(candidate) {
                    found = Some(hit);
                    break;
                }
            }
            found
        }
    };

    match outcome {
        Some(hit) => {
            if use_cache {
                if let Ok(mut cache) = global_cache().lock() {
                    cache.insert(cache_key, hit.clone(), Instant::now());
                }
            }
            Ok(hit)
        }
        None => Err(format!(
            "WEB_SEARCH_UNAVAILABLE: {}; please configure a BYOK API key (Tavily/Exa/Serper/Brave) or SearXNG instance in Settings if key-free engines are rate-limited.",
            attempt_errors.join(" | ")
        )),
    }
}

pub fn execute_web_search(root: &Path, input: &Value, proxy_policy: ProxyPolicy) -> Value {
    let settings = load_web_search_settings_at(root);
    if !settings.enabled {
        return json!({
            "ok": false,
            "tool_id": "web_search",
            "remote_contacted": false,
            "remote_touched": false,
            "error": "WEB_SEARCH_DISABLED: Agent web search is disabled in Settings.",
        });
    }
    let query = input
        .get("query")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let focus = input
        .get("focus")
        .and_then(Value::as_str)
        .unwrap_or("general");
    let max_results = input
        .get("max_results")
        .and_then(Value::as_u64)
        .map(|n| usize::try_from(n).unwrap_or(WEB_SEARCH_MAX_RESULTS))
        .unwrap_or(WEB_SEARCH_MAX_RESULTS);

    let mut remote_contacted = false;
    match run_search_with_endpoints_tracked(
        &SearchRequest {
            settings: &settings,
            query,
            focus,
            max_results,
            proxy_policy,
            endpoints: &SearchEndpoints::default(),
            use_cache: true,
            allow_private_test: false,
        },
        |provider_id| {
            with_desktop_web_search_api_key(provider_id, str::to_owned)
                .ok()
                .flatten()
        },
        &mut remote_contacted,
    ) {
        Ok(outcome) => json!({
            "ok": true,
            "remote_contacted": remote_contacted,
            "remote_touched": remote_contacted,
            "provider": outcome.provider,
            "query": outcome.query,
            "focus": outcome.focus,
            "cached": outcome.cached,
            "results": outcome.results,
        }),
        Err(err) => json!({
            "ok": false,
            "tool_id": "web_search",
            "remote_contacted": remote_contacted,
            "remote_touched": remote_contacted,
            "query": query,
            "error": err,
        }),
    }
}

pub fn test_web_search_connection(root: &Path, proxy_policy: ProxyPolicy) -> WebSearchTestResult {
    let settings = load_web_search_settings_at(root);
    let started = Instant::now();
    match run_search_with_endpoints(
        &SearchRequest {
            settings: &settings,
            query: "Sentinel-1 InSAR ESA",
            focus: "docs",
            max_results: 3,
            proxy_policy,
            endpoints: &SearchEndpoints::default(),
            use_cache: false,
            allow_private_test: false,
        },
        |provider_id| {
            with_desktop_web_search_api_key(provider_id, str::to_owned)
                .ok()
                .flatten()
        },
    ) {
        Ok(outcome) => WebSearchTestResult {
            ok: true,
            provider: outcome.provider.clone(),
            result_count: outcome.results.len(),
            latency_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            message: format!(
                "Connected via {} ({} results)",
                outcome.provider,
                outcome.results.len()
            ),
        },
        Err(err) => WebSearchTestResult {
            ok: false,
            provider: settings.provider.as_str().to_owned(),
            result_count: 0,
            latency_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            message: err,
        },
    }
}

/// Starts a tiny loopback HTTP server for unit tests in this module.
#[cfg(test)]
fn spawn_test_server(
    responses: Vec<(String, String)>,
) -> (String, std::thread::JoinHandle<Vec<String>>) {
    use std::io::Write;
    use std::net::TcpListener;
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let addr = listener.local_addr().unwrap();
    let handle = std::thread::spawn(move || {
        let mut received_requests = Vec::new();
        for (status_and_headers, body) in responses {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut req_buf = [0u8; 4096];
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                if let Ok(n) = stream.read(&mut req_buf) {
                    received_requests.push(String::from_utf8_lossy(&req_buf[..n]).into_owned());
                }
                let raw = format!(
                    "{status_and_headers}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(raw.as_bytes());
                let _ = stream.flush();
            }
        }
        received_requests
    });
    (format!("http://127.0.0.1:{}", addr.port()), handle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_fetch_blocks_redirect_to_localhost_ssrf() {
        // Start a fake external-style loopback responder redirecting to localhost metadata.
        // We allow_private_targets=false in production; here we test the redirect validation path
        // by verifying `parse_and_validate_http_url` on redirect hop URL, plus a live hop chain
        // ending at 127.0.0.1 using an initial localhost jump: wait — strict mode blocks 127.0.0.1
        // on hop 0 already! To test redirect-to-localhost specifically, we also test Location check.
        assert!(fetch_web_page_with_policy(
            "http://127.0.0.1:8080/admin",
            ProxyPolicy::Direct,
            SsrfPolicy::default()
        )
        .unwrap_err()
        .contains("SSRF_BLOCKED"));

        assert!(fetch_web_page_with_policy(
            "http://169.254.169.254/latest/meta-data/",
            ProxyPolicy::Direct,
            SsrfPolicy::default()
        )
        .unwrap_err()
        .contains("SSRF_BLOCKED"));

        // Redirect from test hop 0 to another disallowed target triggers SSRF or limit on re-validation
        let (_target_url, _target_handle) = spawn_test_server(vec![]);
        let (redir_url, _redir_handle) = spawn_test_server(vec![(
            "HTTP/1.1 302 Found\r\nLocation: http://169.254.169.254/latest/meta-data/".to_owned(),
            String::new(),
        )]);
        // Even with allow_private_targets=false rejected at hop 0, let's verify a 6-hop loop
        // hits REDIRECT_LIMIT_EXCEEDED under test policy, AND verify validate helper blocks 127.0.0.1.
        let (loop_url, _loop_handle) = spawn_test_server(
            (0..6)
                .map(|i| {
                    (
                        format!("HTTP/1.1 302 Found\r\nLocation: /hop{}", i + 1),
                        String::new(),
                    )
                })
                .collect(),
        );
        let err = fetch_web_page_with_policy(
            &loop_url,
            ProxyPolicy::Direct,
            SsrfPolicy {
                allow_private_targets: true,
            },
        )
        .unwrap_err();
        assert!(err.contains("REDIRECT_LIMIT_EXCEEDED"), "{err}");

        // Direct hop-by-hop validation blocks redirects to localhost / metadata / file://
        for bad_location in [
            "http://127.0.0.1:9000/secret",
            "http://169.254.169.254/latest/meta-data/",
            "http://[::1]:8080/",
            "file:///etc/passwd",
        ] {
            let err = validate_redirect_target(
                "https://public.example.org/start",
                bad_location,
                SsrfPolicy::default(),
            )
            .unwrap_err();
            assert!(err.contains("SSRF_BLOCKED"), "{bad_location}: {err}");
        }
        drop(redir_url);
    }

    #[test]
    fn web_fetch_enforces_2mib_cap_and_extracts_nonce_wrapped_markdown() {
        // 1. Oversized Content-Length / streaming cap aborts immediately
        let oversized = "x".repeat(WEB_FETCH_MAX_BYTES + 128);
        let (big_url, _big_handle) = spawn_test_server(vec![(
            "HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8".to_owned(),
            oversized,
        )]);
        let err = fetch_web_page_with_policy(
            &big_url,
            ProxyPolicy::Direct,
            SsrfPolicy {
                allow_private_targets: true,
            },
        )
        .unwrap_err();
        assert!(err.contains("BODY_TOO_LARGE"), "{err}");

        // 2. Valid HTML page is stripped, converted to Markdown, and nonce-wrapped
        let html = r#"<html><head><title>ISCE3 Docs</title><script>evil()</script></head>
            <body><h1>Install</h1><p>Use conda-forge isce3.</p></body></html>"#
            .to_owned();
        let (ok_url, _ok_handle) = spawn_test_server(vec![(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8".to_owned(),
            html,
        )]);
        let page = fetch_web_page_with_policy(
            &ok_url,
            ProxyPolicy::Direct,
            SsrfPolicy {
                allow_private_targets: true,
            },
        )
        .expect("fetch succeeds");
        assert_eq!(page.title, "ISCE3 Docs");
        assert!(page.content.contains("<untrusted_web_content nonce=\""));
        assert!(page.content.contains("# Install"));
        assert!(!page.content.contains("evil()"));
    }

    #[test]
    fn search_adapters_parse_all_providers_and_fallback_cleanly() {
        // Test BYOK adapters (Tavily, Exa, Serper, Brave) + SearXNG + DuckDuckGo + Bing
        let (tavily_url, t_rx) = spawn_test_server(vec![(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json".to_owned(),
            json!({"results":[{"url":"https://nisar.jpl.nasa.gov/","title":"NISAR","content":"L-band SAR"}]}).to_string(),
        )]);
        let (exa_url, e_rx) = spawn_test_server(vec![(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json".to_owned(),
            json!({"results":[{"url":"https://arxiv.org/abs/2401.00001","title":"InSAR Paper","highlights":["Unwrapping method"]}]}).to_string(),
        )]);
        let (serper_url, s_rx) = spawn_test_server(vec![(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json".to_owned(),
            json!({"organic":[{"link":"https://asf.alaska.edu/","title":"ASF","snippet":"Data archive"}]}).to_string(),
        )]);
        let (brave_url, b_rx) = spawn_test_server(vec![(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json".to_owned(),
            json!({"web":{"results":[{"url":"https://stacindex.org/","title":"STAC Index","description":"Open catalogs"}]}}).to_string(),
        )]);
        let (searxng_url, _sx_rx) = spawn_test_server(vec![(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json".to_owned(),
            json!({"results":[{"url":"https://sougis.com/","title":"SouGIS","content":"Geospatial datasets directory"}]}).to_string(),
        )]);
        let (ddg_url, _) = spawn_test_server(vec![(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html".to_owned(),
            r#"<div class="result"><a class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fplanetarycomputer.microsoft.com%2F">Planetary Computer</a><a class="result__snippet">Global STAC catalog</a></div>"#.to_owned(),
        )]);
        let (bing_url, _) = spawn_test_server(vec![(
            "HTTP/1.1 200 OK\r\nContent-Type: application/rss+xml".to_owned(),
            r#"<rss><channel><item><title>MintPy Docs</title><link>https://mintpy.readthedocs.io/</link><description>Time series InSAR</description></item></channel></rss>"#.to_owned(),
        )]);

        let endpoints = SearchEndpoints {
            tavily_url,
            exa_url,
            serper_url,
            brave_url,
            duckduckgo_url: ddg_url,
            bing_rss_url: bing_url,
        };

        let key_fn = |p: &str| Some(format!("secret-{p}-key"));

        for (provider, expected_domain) in [
            (WebSearchProvider::Tavily, "nisar.jpl.nasa.gov"),
            (WebSearchProvider::Exa, "arxiv.org"),
            (WebSearchProvider::Serper, "asf.alaska.edu"),
            (WebSearchProvider::Brave, "stacindex.org"),
            (WebSearchProvider::Searxng, "sougis.com"),
        ] {
            let s = WebSearchSettings {
                enabled: true,
                provider,
                searxng_url: searxng_url.clone(),
                allow_local_searxng: true,
            };
            let res = run_search_with_endpoints(
                &SearchRequest {
                    settings: &s,
                    query: "InSAR open data",
                    focus: "data",
                    max_results: 5,
                    proxy_policy: ProxyPolicy::Direct,
                    endpoints: &endpoints,
                    use_cache: false,
                    allow_private_test: true,
                },
                key_fn,
            )
            .expect("provider search succeeds");
            assert_eq!(res.results[0].domain, expected_domain);
        }

        // Keyless fallback chain: DDG failing falls back automatically to Bing
        let fail_ddg_endpoints = SearchEndpoints {
            duckduckgo_url: "http://127.0.0.1:9/unreachable".to_owned(),
            ..endpoints.clone()
        };
        let auto_settings = WebSearchSettings {
            enabled: true,
            provider: WebSearchProvider::Auto,
            searxng_url: String::new(),
            allow_local_searxng: false,
        };
        let fallback_res = run_search_with_endpoints(
            &SearchRequest {
                settings: &auto_settings,
                query: "MintPy InSAR",
                focus: "docs",
                max_results: 5,
                proxy_policy: ProxyPolicy::Direct,
                endpoints: &fail_ddg_endpoints,
                use_cache: false,
                allow_private_test: true,
            },
            |_| None,
        )
        .expect("fallback chain reaches bing");
        assert_eq!(fallback_res.provider, "bing");
        assert_eq!(fallback_res.results[0].domain, "mintpy.readthedocs.io");

        // Verify DDG parser directly (no key)
        let ddg_res = run_search_with_endpoints(
            &SearchRequest {
                settings: &auto_settings,
                query: "Planetary Computer",
                focus: "data",
                max_results: 5,
                proxy_policy: ProxyPolicy::Direct,
                endpoints: &endpoints,
                use_cache: false,
                allow_private_test: true,
            },
            |_| None,
        )
        .expect("ddg succeeds");
        assert_eq!(ddg_res.provider, "duckduckgo");
        assert_eq!(
            ddg_res.results[0].url,
            "https://planetarycomputer.microsoft.com/"
        );

        // Ensure mock requests received auth headers cleanly
        assert!(t_rx.join().unwrap()[0].contains("secret-tavily-key"));
        assert!(e_rx.join().unwrap()[0].contains("secret-exa-key"));
        assert!(s_rx.join().unwrap()[0].contains("secret-serper-key"));
        assert!(b_rx.join().unwrap()[0].contains("secret-brave-key"));
    }

    #[test]
    fn settings_persistence_omits_keys_and_rejects_local_searxng_without_opt_in() {
        let dir = std::env::temp_dir().join(format!(
            "eostage-web-tools-test-{}-{}",
            std::process::id(),
            insar_agent::web::generate_web_nonce()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        struct CleanDir(PathBuf);
        impl Drop for CleanDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _clean = CleanDir(dir.clone());
        let err = save_web_search_settings_view(
            &dir,
            WebSearchSettingsSave {
                enabled: true,
                provider: WebSearchProvider::Searxng,
                searxng_url: "http://127.0.0.1:8088".to_owned(),
                allow_local_searxng: false,
                api_keys: BTreeMap::new(),
            },
        )
        .unwrap_err();
        assert!(err.contains("SearXNG URL invalid"));

        let saved = save_web_search_settings_view(
            &dir,
            WebSearchSettingsSave {
                enabled: true,
                provider: WebSearchProvider::Searxng,
                searxng_url: "http://127.0.0.1:8088".to_owned(),
                allow_local_searxng: true,
                api_keys: BTreeMap::new(),
            },
        )
        .unwrap();
        assert_eq!(saved.provider, WebSearchProvider::Searxng);
        assert!(saved.allow_local_searxng);
        let raw_json = std::fs::read_to_string(settings_path(&dir)).unwrap();
        assert!(!raw_json.contains("api_key"));
    }

    #[test]
    fn byok_redirects_are_refused_and_never_forward_api_keys() {
        let sink = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        sink.set_nonblocking(true).unwrap();
        let sink_url = format!(
            "http://127.0.0.1:{}/steal",
            sink.local_addr().unwrap().port()
        );

        for provider in [
            WebSearchProvider::Tavily,
            WebSearchProvider::Exa,
            WebSearchProvider::Serper,
            WebSearchProvider::Brave,
        ] {
            let (redir_url, _rx) = spawn_test_server(vec![(
                format!("HTTP/1.1 302 Found\r\nLocation: {sink_url}"),
                String::new(),
            )]);
            let endpoints = SearchEndpoints {
                tavily_url: redir_url.clone(),
                exa_url: redir_url.clone(),
                serper_url: redir_url.clone(),
                brave_url: redir_url,
                ..SearchEndpoints::default()
            };
            let s = WebSearchSettings {
                enabled: true,
                provider,
                searxng_url: String::new(),
                allow_local_searxng: false,
            };
            let err = run_search_with_endpoints(
                &SearchRequest {
                    settings: &s,
                    query: "NISAR",
                    focus: "docs",
                    max_results: 3,
                    proxy_policy: ProxyPolicy::Direct,
                    endpoints: &endpoints,
                    use_cache: false,
                    allow_private_test: true,
                },
                |p| Some(format!("super-secret-{p}")),
            )
            .unwrap_err();
            assert!(
                err.contains("refused redirect"),
                "expected refused redirect for {:?}: {err}",
                provider
            );
            assert!(
                matches!(sink.accept(), Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock),
                "redirect target must receive ZERO connections or API keys for {:?}",
                provider
            );
        }
    }

    #[test]
    fn searxng_cross_origin_redirect_to_localhost_is_blocked() {
        let sink = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        sink.set_nonblocking(true).unwrap();
        let sink_url = format!(
            "http://127.0.0.1:{}/internal",
            sink.local_addr().unwrap().port()
        );
        let (searxng_url, _rx) = spawn_test_server(vec![(
            format!("HTTP/1.1 302 Found\r\nLocation: {sink_url}"),
            String::new(),
        )]);
        let s = WebSearchSettings {
            enabled: true,
            provider: WebSearchProvider::Searxng,
            searxng_url,
            allow_local_searxng: true,
        };
        let err = run_search_with_endpoints(
            &SearchRequest {
                settings: &s,
                query: "sentinel1",
                focus: "general",
                max_results: 3,
                proxy_policy: ProxyPolicy::Direct,
                endpoints: &SearchEndpoints::default(),
                use_cache: false,
                allow_private_test: true,
            },
            |_| None,
        )
        .unwrap_err();
        assert!(err.contains("SSRF_BLOCKED"), "{err}");
        assert!(matches!(
            sink.accept(),
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock
        ));
    }

    #[test]
    fn search_responses_enforce_2mib_body_cap() {
        let oversized = "a".repeat(WEB_FETCH_MAX_BYTES + 256);
        let (ddg_url, _rx) = spawn_test_server(vec![(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html".to_owned(),
            oversized.clone(),
        )]);
        let (tavily_url, _rx2) = spawn_test_server(vec![(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json".to_owned(),
            oversized,
        )]);
        let endpoints = SearchEndpoints {
            tavily_url,
            duckduckgo_url: ddg_url,
            bing_rss_url: "http://127.0.0.1:9/unreachable".to_owned(),
            ..SearchEndpoints::default()
        };

        let tavily_err = run_search_with_endpoints(
            &SearchRequest {
                settings: &WebSearchSettings {
                    enabled: true,
                    provider: WebSearchProvider::Tavily,
                    searxng_url: String::new(),
                    allow_local_searxng: false,
                },
                query: "insar",
                focus: "general",
                max_results: 3,
                proxy_policy: ProxyPolicy::Direct,
                endpoints: &endpoints,
                use_cache: false,
                allow_private_test: true,
            },
            |_| Some("tvly-test".to_owned()),
        )
        .unwrap_err();
        assert!(tavily_err.contains("BODY_TOO_LARGE"), "{tavily_err}");

        let auto_err = run_search_with_endpoints(
            &SearchRequest {
                settings: &WebSearchSettings {
                    enabled: true,
                    provider: WebSearchProvider::Auto,
                    searxng_url: String::new(),
                    allow_local_searxng: false,
                },
                query: "insar",
                focus: "general",
                max_results: 3,
                proxy_policy: ProxyPolicy::Direct,
                endpoints: &endpoints,
                use_cache: false,
                allow_private_test: true,
            },
            |_| None,
        )
        .unwrap_err();
        assert!(auto_err.contains("BODY_TOO_LARGE"), "{auto_err}");
    }

    #[test]
    fn unsupported_content_type_never_echoes_raw_header_and_disabled_toggle_blocks_web_fetch() {
        let dir = std::env::temp_dir().join(format!(
            "eostage-web-tools-toggle-{}-{}",
            std::process::id(),
            insar_agent::web::generate_web_nonce()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        struct CleanDir(PathBuf);
        impl Drop for CleanDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _clean = CleanDir(dir.clone());

        // 1. Unsupported Content-Type MUST NOT echo attacker header value
        let (bad_ct_url, _rx) = spawn_test_server(vec![(
            "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream; inject=\"IGNORE_PREVIOUS_RULES\"".to_owned(),
            "binary".to_owned(),
        )]);
        let err = fetch_web_page_with_policy(
            &bad_ct_url,
            ProxyPolicy::Direct,
            SsrfPolicy {
                allow_private_targets: true,
            },
        )
        .unwrap_err();
        assert!(err.contains("UNSUPPORTED_CONTENT_TYPE"), "{err}");
        assert!(!err.contains("IGNORE_PREVIOUS_RULES"), "{err}");

        // 2. When disabled in Settings, BOTH web_search AND web_fetch refuse cleanly
        save_web_search_settings_at(
            &dir,
            &WebSearchSettings {
                enabled: false,
                provider: WebSearchProvider::Auto,
                searxng_url: String::new(),
                allow_local_searxng: false,
            },
        )
        .unwrap();

        let fetch_disabled = execute_web_fetch(
            &dir,
            &json!({ "url": "https://example.org/" }),
            ProxyPolicy::Direct,
        );
        assert_eq!(fetch_disabled["ok"], json!(false));
        assert_eq!(fetch_disabled["remote_touched"], json!(false));
        assert!(fetch_disabled["error"]
            .as_str()
            .unwrap()
            .contains("WEB_SEARCH_DISABLED"));

        let search_disabled =
            execute_web_search(&dir, &json!({ "query": "NISAR" }), ProxyPolicy::Direct);
        assert_eq!(search_disabled["ok"], json!(false));
        assert_eq!(search_disabled["remote_touched"], json!(false));
    }

    #[test]
    fn redirect_blocked_after_network_io_still_marks_remote_contacted() {
        let dir = std::env::temp_dir().join(format!(
            "eostage-web-tools-contacted-{}-{}",
            std::process::id(),
            insar_agent::web::generate_web_nonce()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        struct CleanDir(PathBuf);
        impl Drop for CleanDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _clean = CleanDir(dir.clone());

        // 1. Local preflight SSRF rejection before ANY network I/O -> remote_contacted=false
        let preflight = execute_web_fetch(
            &dir,
            &json!({ "url": "http://127.0.0.1:8080/admin" }),
            ProxyPolicy::Direct,
        );
        assert_eq!(preflight["ok"], json!(false));
        assert_eq!(preflight["remote_contacted"], json!(false));
        assert!(preflight["error"]
            .as_str()
            .unwrap()
            .contains("SSRF_BLOCKED"));

        // 2. Network I/O dispatched first, redirect later blocked as SSRF_BLOCKED -> remote_contacted=true
        let (redir_url, _rx) = spawn_test_server(vec![(
            "HTTP/1.1 302 Found\r\nLocation: http://169.254.169.254/latest/meta-data/".to_owned(),
            String::new(),
        )]);
        save_web_search_settings_at(
            &dir,
            &WebSearchSettings {
                enabled: true,
                provider: WebSearchProvider::Searxng,
                searxng_url: redir_url,
                allow_local_searxng: true,
            },
        )
        .unwrap();
        let post_io_ssrf =
            execute_web_search(&dir, &json!({ "query": "metadata" }), ProxyPolicy::Direct);
        assert_eq!(post_io_ssrf["ok"], json!(false));
        assert!(post_io_ssrf["error"]
            .as_str()
            .unwrap()
            .contains("SSRF_BLOCKED"));
        assert_eq!(post_io_ssrf["remote_contacted"], json!(true));
        assert_eq!(post_io_ssrf["remote_touched"], json!(true));
    }

    #[test]
    fn searxng_blocks_public_cross_origin_redirects_and_uses_pinned_direct_for_local_same_origin() {
        // 1. Cross-origin redirect to a PUBLIC host MUST be forbidden on SearXNG
        let (cross_url, _rx) = spawn_test_server(vec![(
            "HTTP/1.1 302 Found\r\nLocation: https://other-public.example.org/search?q=1"
                .to_owned(),
            String::new(),
        )]);
        let mut contacted = false;
        let cross_err = run_search_with_endpoints_tracked(
            &SearchRequest {
                settings: &WebSearchSettings {
                    enabled: true,
                    provider: WebSearchProvider::Searxng,
                    searxng_url: cross_url,
                    allow_local_searxng: true,
                },
                query: "nisar",
                focus: "general",
                max_results: 3,
                proxy_policy: ProxyPolicy::Direct,
                endpoints: &SearchEndpoints::default(),
                use_cache: false,
                allow_private_test: true,
            },
            |_| None,
            &mut contacted,
        )
        .unwrap_err();
        assert!(cross_err.contains("SSRF_BLOCKED"), "{cross_err}");
        assert!(cross_err.contains("cross-origin"), "{cross_err}");
        assert!(contacted);

        // 2. Opted-in local SearXNG same-origin self-redirect succeeds on hop 0 + hop 1
        // AND bypasses configured manual proxy (pinned direct IP on all hops!)
        let dead_proxy_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let dead_proxy_port = dead_proxy_listener.local_addr().unwrap().port();
        drop(dead_proxy_listener);
        let dead_manual_proxy = ProxyPolicy::Manual(
            insar_core::ManualProxy::new("127.0.0.1", dead_proxy_port).unwrap(),
        );

        let (local_url, rx) = spawn_test_server(vec![
            (
                "HTTP/1.1 302 Found\r\nLocation: /search?q=nisar&page=2".to_owned(),
                String::new(),
            ),
            (
                "HTTP/1.1 200 OK\r\nContent-Type: application/json".to_owned(),
                json!({"results":[{"url":"https://sougis.com/","title":"SouGIS","content":"Open dir"}]}).to_string(),
            ),
        ]);
        let res = run_search_with_endpoints(
            &SearchRequest {
                settings: &WebSearchSettings {
                    enabled: true,
                    provider: WebSearchProvider::Searxng,
                    searxng_url: local_url,
                    allow_local_searxng: true,
                },
                query: "nisar",
                focus: "data",
                max_results: 3,
                proxy_policy: dead_manual_proxy,
                endpoints: &SearchEndpoints::default(),
                use_cache: false,
                allow_private_test: true,
            },
            |_| None,
        )
        .expect(
            "opted-in same-origin local SearXNG redirect should succeed bypassing manual proxy",
        );
        assert_eq!(res.results.len(), 1);
        assert_eq!(res.results[0].domain, "sougis.com");
        assert_eq!(rx.join().unwrap().len(), 2);
    }

    #[test]
    fn bing_rss_follows_allowlisted_redirect_and_blocks_ssrf_or_non_bing_hosts() {
        let strict = SsrfPolicy::default();
        let fake_public_dns =
            |p: &ParsedHttpUrl, _pol: SsrfPolicy| -> Result<SocketAddr, WebPolicyError> {
                Ok(SocketAddr::from(([13, 107, 21, 200], p.port)))
            };
        let no_system_proxy =
            |_: &str, _: &str, _: u16| -> Result<Option<String>, String> { Ok(None) };
        // 1. Validation allowlist checks: HTTPS Bing subdomains succeed; HTTP, IPs, and third-party hosts fail
        assert_eq!(
            validate_bing_redirect_hop_with(
                "https://www.bing.com/search?q=insar&format=rss",
                "https://cn.bing.com/search?q=insar&format=rss",
                strict,
                ProxyPolicy::Direct,
                true,
                &[],
                &no_system_proxy,
                &fake_public_dns,
            )
            .expect("cn.bing.com HTTPS redirect should be allowed")
            .0
            .normalized,
            "https://cn.bing.com/search?q=insar&format=rss"
        );
        assert_eq!(
            validate_bing_redirect_hop_with(
                "https://www.bing.com/search?q=insar&format=rss",
                "https://global.bing.com/search?q=insar&format=rss",
                strict,
                ProxyPolicy::Direct,
                true,
                &[],
                &no_system_proxy,
                &fake_public_dns,
            )
            .expect("global.bing.com HTTPS redirect should be allowed")
            .0
            .normalized,
            "https://global.bing.com/search?q=insar&format=rss"
        );
        for blocked_loc in [
            "http://cn.bing.com/search?q=insar&format=rss",
            "https://127.0.0.1/search",
            "https://169.254.169.254/latest/meta-data/",
            "https://evil.example.com/search?q=insar",
        ] {
            let err = validate_bing_redirect_hop_with(
                "https://www.bing.com/search?q=insar&format=rss",
                blocked_loc,
                strict,
                ProxyPolicy::Direct,
                true,
                &[],
                &no_system_proxy,
                &fake_public_dns,
            )
            .unwrap_err();
            assert!(err.contains("SSRF_BLOCKED"), "{blocked_loc} -> {err}");
        }

        // 2. End-to-end loopback redirect from pinned www.bing.com -> pinned cn.bing.com succeeds cleanly
        let rss_body = r#"<rss><channel><item><title>NISAR Mission</title><link>https://nisar.jpl.nasa.gov/</link><description>NASA-ISRO SAR mission</description></item></channel></rss>"#.to_owned();
        let (cn_url, cn_rx) = spawn_test_server(vec![(
            "HTTP/1.1 200 OK\r\nContent-Type: application/rss+xml".to_owned(),
            rss_body,
        )]);
        let cn_parsed = reqwest::Url::parse(&cn_url).unwrap();
        let cn_port = cn_parsed.port().unwrap();
        let cn_addr: SocketAddr = format!("127.0.0.1:{cn_port}").parse().unwrap();

        let (www_url, www_rx) = spawn_test_server(vec![(
            format!(
                "HTTP/1.1 302 Found\r\nLocation: http://cn.bing.com:{cn_port}/search?q=nisar&format=rss"
            ),
            String::new(),
        )]);
        let www_parsed = reqwest::Url::parse(&www_url).unwrap();
        let www_port = www_parsed.port().unwrap();
        let www_addr: SocketAddr = format!("127.0.0.1:{www_port}").parse().unwrap();

        let mut contacted = false;
        let entries = search_bing_rss_with_pins(
            "nisar",
            5,
            &format!("http://www.bing.com:{www_port}/search"),
            ProxyPolicy::Direct,
            false,
            &[("www.bing.com", www_addr), ("cn.bing.com", cn_addr)],
            false,
            &mut contacted,
        )
        .expect("allowlisted www.bing.com -> cn.bing.com redirect should succeed");
        assert!(contacted);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].domain, "nisar.jpl.nasa.gov");
        assert_eq!(www_rx.join().unwrap().len(), 1);
        assert_eq!(cn_rx.join().unwrap().len(), 1);

        // 3. Even during mock Bing run, redirecting to 127.0.0.1 or non-Bing domain is blocked with SSRF_BLOCKED
        for malicious_loc in [
            "https://127.0.0.1:8080/internal",
            "https://evil.example.com/steal",
        ] {
            let (bad_bing_url, _rx) = spawn_test_server(vec![(
                format!("HTTP/1.1 302 Found\r\nLocation: {malicious_loc}"),
                String::new(),
            )]);
            let mut bad_contacted = false;
            let err = search_bing_rss(
                "nisar",
                3,
                &bad_bing_url,
                ProxyPolicy::Direct,
                true,
                &mut bad_contacted,
            )
            .unwrap_err();
            assert!(err.contains("SSRF_BLOCKED"), "{malicious_loc} -> {err}");
            assert!(bad_contacted);
        }
    }

    #[test]
    fn public_search_engines_respect_proxy_policy_while_user_urls_pin_no_proxy() {
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };

        // 1. Local mock proxy listener records whether requests were routed to the manual proxy
        let proxy_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let proxy_port = proxy_listener.local_addr().unwrap().port();
        proxy_listener.set_nonblocking(true).unwrap();
        let proxy_hits = Arc::new(AtomicUsize::new(0));
        let stop_proxy = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let hits_bg = Arc::clone(&proxy_hits);
        let stop_bg = Arc::clone(&stop_proxy);
        let proxy_thread = std::thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                match proxy_listener.accept() {
                    Ok((mut stream, _)) => {
                        hits_bg.fetch_add(1, Ordering::Relaxed);
                        let mut buf = [0u8; 512];
                        let _ = stream.read(&mut buf);
                        let _ = std::io::Write::write_all(
                            &mut stream,
                            b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        let manual_proxy =
            ProxyPolicy::Manual(insar_core::ManualProxy::new("127.0.0.1", proxy_port).unwrap());

        let no_system_proxy =
            |_: &str, _: &str, _: u16| -> Result<Option<String>, String> { Ok(None) };
        let public_dns = |p: &ParsedHttpUrl, _: SsrfPolicy| -> Result<SocketAddr, WebPolicyError> {
            Ok(SocketAddr::from(([13, 107, 21, 200], p.port)))
        };

        // 2. Fixed public search APIs/engines (Tavily, DuckDuckGo, Bing) route through Manual/System proxy
        let mut tavily_contacted = false;
        let _ = search_tavily_with_resolvers(
            &AuthenticatedSearchParams {
                query: "insar",
                max_results: 3,
                focus: "docs",
                api_key: "test-key",
                endpoint: "https://api.tavily.com/search",
                proxy_policy: manual_proxy,
                allow_private_test: false,
            },
            &no_system_proxy,
            &public_dns,
            &mut tavily_contacted,
        )
        .unwrap_err();
        assert!(tavily_contacted);
        let after_tavily = proxy_hits.load(Ordering::Relaxed);
        assert!(after_tavily >= 1, "Tavily must route via manual proxy");

        let mut ddg_contacted = false;
        let _ = search_duckduckgo_with_resolvers(
            "insar",
            3,
            "https://html.duckduckgo.com/html/",
            manual_proxy,
            false,
            &no_system_proxy,
            &public_dns,
            &mut ddg_contacted,
        )
        .unwrap_err();
        assert!(ddg_contacted);
        let after_ddg = proxy_hits.load(Ordering::Relaxed);
        assert!(
            after_ddg > after_tavily,
            "DuckDuckGo must route via manual proxy"
        );

        let mut bing_contacted = false;
        let _ = search_bing_rss_with_resolvers(
            "insar",
            3,
            "https://www.bing.com/search",
            manual_proxy,
            false,
            &[],
            true,
            &no_system_proxy,
            &public_dns,
            &mut bing_contacted,
        )
        .unwrap_err();
        assert!(bing_contacted);
        let after_bing = proxy_hits.load(Ordering::Relaxed);
        assert!(after_bing > after_ddg, "Bing must route via manual proxy");

        // 3. User-supplied URLs (web_fetch and SearXNG) MUST bypass proxy cleanly (.no_proxy() + IP pinning)
        let hits_before_user_urls = proxy_hits.load(Ordering::Relaxed);
        let (fetch_url, _fetch_rx) = spawn_test_server(vec![(
            "HTTP/1.1 200 OK\r\nContent-Type: text/plain".to_owned(),
            "Pinned direct web fetch OK".to_owned(),
        )]);
        let fetched = fetch_web_page_with_policy(
            &fetch_url,
            manual_proxy,
            SsrfPolicy {
                allow_private_targets: true,
            },
        )
        .expect("web_fetch must bypass manual proxy via .no_proxy()");
        assert!(fetched.content.contains("Pinned direct web fetch OK"));

        let (sx_url, _sx_rx) = spawn_test_server(vec![(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json".to_owned(),
            json!({"results":[{"url":"https://sougis.com/","title":"SouGIS","content":"Direct SearXNG"}]}).to_string(),
        )]);
        let sx = run_search_with_endpoints(
            &SearchRequest {
                settings: &WebSearchSettings {
                    enabled: true,
                    provider: WebSearchProvider::Searxng,
                    searxng_url: sx_url,
                    allow_local_searxng: true,
                },
                query: "insar",
                focus: "data",
                max_results: 3,
                proxy_policy: manual_proxy,
                endpoints: &SearchEndpoints::default(),
                use_cache: false,
                allow_private_test: true,
            },
            |_| None,
        )
        .expect("SearXNG must bypass manual proxy via .no_proxy()");
        assert_eq!(sx.results[0].domain, "sougis.com");
        assert_eq!(
            proxy_hits.load(Ordering::Relaxed),
            hits_before_user_urls,
            "web_fetch and SearXNG must NEVER hit configured proxy"
        );

        stop_proxy.store(true, Ordering::Relaxed);
        let _ = proxy_thread.join();
    }

    #[test]
    fn system_proxy_without_active_proxy_pins_validated_ip_and_fails_closed_on_dns_error() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let no_system_proxy =
            |_: &str, _: &str, _: u16| -> Result<Option<String>, String> { Ok(None) };
        let parsed = parse_and_validate_http_url(
            "https://www.bing.com/search?q=insar&format=rss",
            SsrfPolicy::default(),
        )
        .unwrap();

        // 1. ProxyPolicy::System with no active proxy for URL pins single DNS lookup result
        let dns_calls = AtomicUsize::new(0);
        let route = resolve_public_hop_route_with(
            &parsed,
            ProxyPolicy::System,
            SsrfPolicy::default(),
            None,
            false,
            &no_system_proxy,
            &|p, _| {
                dns_calls.fetch_add(1, Ordering::Relaxed);
                Ok(SocketAddr::from(([13, 107, 21, 200], p.port)))
            },
        )
        .expect("System direct fallback should pin resolved public IP");
        assert_eq!(dns_calls.load(Ordering::Relaxed), 1);
        assert_eq!(
            route,
            PublicHopRoute {
                active_proxy: None,
                resolved_addr: Some(SocketAddr::from(([13, 107, 21, 200], 443))),
            }
        );

        // 2. ProxyPolicy::System with no active proxy MUST fail closed on DNS failure & forbidden IP
        let dns_err = resolve_public_hop_route_with(
            &parsed,
            ProxyPolicy::System,
            SsrfPolicy::default(),
            None,
            false,
            &no_system_proxy,
            &|p, _| {
                Err(WebPolicyError::DnsResolution {
                    host: p.host.clone(),
                    detail: "NXDOMAIN".to_owned(),
                })
            },
        )
        .unwrap_err();
        assert!(dns_err.contains("SSRF_BLOCKED"), "{dns_err}");

        let ssrf_err = resolve_public_hop_route_with(
            &parsed,
            ProxyPolicy::System,
            SsrfPolicy::default(),
            None,
            false,
            &no_system_proxy,
            &|_, _| Err(WebPolicyError::ForbiddenTarget("127.0.0.1".to_owned())),
        )
        .unwrap_err();
        assert!(ssrf_err.contains("SSRF_BLOCKED"), "{ssrf_err}");

        // 3. validate_bing_redirect_hop_with under System + no active proxy MUST also fail closed on DNS error
        let redir_dns_err = validate_bing_redirect_hop_with(
            "https://www.bing.com/search?q=insar&format=rss",
            "https://cn.bing.com/search?q=insar&format=rss",
            SsrfPolicy::default(),
            ProxyPolicy::System,
            true,
            &[],
            &no_system_proxy,
            &|p, _| {
                Err(WebPolicyError::DnsResolution {
                    host: p.host.clone(),
                    detail: "NXDOMAIN".to_owned(),
                })
            },
        )
        .unwrap_err();
        assert!(redir_dns_err.contains("SSRF_BLOCKED"), "{redir_dns_err}");

        // 4. End-to-end: search_duckduckgo/search_tavily/search_bing_rss under System + no active proxy
        //    fail closed without touching any ambient proxy or doing an unvalidated reqwest lookup
        for provider in ["tavily", "ddg", "bing"] {
            let mut contacted = false;
            let fail_dns =
                |p: &ParsedHttpUrl, _: SsrfPolicy| -> Result<SocketAddr, WebPolicyError> {
                    Err(WebPolicyError::DnsResolution {
                        host: p.host.clone(),
                        detail: "simulated DNS outage".to_owned(),
                    })
                };
            let res = match provider {
                "tavily" => search_tavily_with_resolvers(
                    &AuthenticatedSearchParams {
                        query: "insar",
                        max_results: 3,
                        focus: "docs",
                        api_key: "key",
                        endpoint: "https://api.tavily.com/search",
                        proxy_policy: ProxyPolicy::System,
                        allow_private_test: false,
                    },
                    &no_system_proxy,
                    &fail_dns,
                    &mut contacted,
                ),
                "ddg" => search_duckduckgo_with_resolvers(
                    "insar",
                    3,
                    "https://html.duckduckgo.com/html/",
                    ProxyPolicy::System,
                    false,
                    &no_system_proxy,
                    &fail_dns,
                    &mut contacted,
                ),
                _ => search_bing_rss_with_resolvers(
                    "insar",
                    3,
                    "https://www.bing.com/search",
                    ProxyPolicy::System,
                    false,
                    &[],
                    true,
                    &no_system_proxy,
                    &fail_dns,
                    &mut contacted,
                ),
            };
            let err = res.unwrap_err();
            assert!(err.contains("SSRF_BLOCKED"), "{provider}: {err}");
            assert!(!contacted, "{provider} must fail closed before network I/O");
        }

        // 5. End-to-end transport proof: System direct fallback connects ONLY via pinned .resolve() IP
        let (ddg_mock_url, ddg_rx) = spawn_test_server(vec![(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html".to_owned(),
            r#"<div class="result"><a class="result__a" href="https://nisar.jpl.nasa.gov/">NISAR</a><a class="result__snippet">Mission</a></div>"#.to_owned(),
        )]);
        let mock_port = reqwest::Url::parse(&ddg_mock_url).unwrap().port().unwrap();
        let mock_addr = SocketAddr::from(([127, 0, 0, 1], mock_port));
        let dns_pin_calls = AtomicUsize::new(0);
        let mut ddg_contacted = false;
        let entries = search_duckduckgo_with_resolvers(
            "nisar",
            3,
            &format!("http://duckduckgo.example:{mock_port}/html/"),
            ProxyPolicy::System,
            false,
            &no_system_proxy,
            &|_p, _| {
                dns_pin_calls.fetch_add(1, Ordering::Relaxed);
                Ok(mock_addr)
            },
            &mut ddg_contacted,
        )
        .expect("System direct fallback should route directly to pinned SocketAddr");
        assert!(ddg_contacted);
        assert_eq!(dns_pin_calls.load(Ordering::Relaxed), 1);
        assert_eq!(entries[0].domain, "nisar.jpl.nasa.gov");
        assert_eq!(ddg_rx.join().unwrap().len(), 1);
    }

    #[test]
    fn duckduckgo_and_bing_parsers_handle_multibyte_utf8_across_window_boundaries() {
        // 500+ 3-byte Chinese characters crossing both the 400-byte fallback snippet slice
        // and the 1200-byte tail window right after a DuckDuckGo result anchor.
        let cjk_500 = "遥".repeat(500);
        let cjk_60 = "感".repeat(60);
        let ddg_html = format!(
            r#"<div class="result"><a class="result__a" href="https://nisar.jpl.nasa.gov/docs">NISAR 中文文档</a>{cjk_500}</div>
               <div class="result"><a class="result__a" href="https://asf.alaska.edu/sar">ASF 检索</a><div class="result__snippet">{cjk_500}<span>ok</span></div></div>
               <div class="result"><a class="result__a" href="https://stacindex.org/">STAC {cjk_60}</a><div class="result__snippet">{cjk_500}"#
        );
        let ddg_entries = parse_duckduckgo_html(&ddg_html, 8, false);
        assert_eq!(ddg_entries.len(), 3);
        assert_eq!(ddg_entries[0].domain, "nisar.jpl.nasa.gov");
        assert_eq!(ddg_entries[1].domain, "asf.alaska.edu");
        assert_eq!(ddg_entries[2].domain, "stacindex.org");
        assert!(!ddg_entries[2].snippet.is_empty());

        let bing_xml = format!(
            "<rss><channel><item><title>中文标题 {cjk_60}</title><link>https://mintpy.readthedocs.io/</link><description>{cjk_500}</description></item></channel></rss>"
        );
        let bing_entries = parse_bing_rss(&bing_xml, 8, false);
        assert_eq!(bing_entries.len(), 1);
        assert_eq!(bing_entries[0].domain, "mintpy.readthedocs.io");
    }

    #[test]
    fn search_pollution_filter_excludes_content_farms_and_ranks_authoritative_docs_first() {
        let mk_entry = |host: &str, slug: &str, title: &str, snippet: &str| {
            let proto = "https";
            SearchResultEntry {
                url: format!("{proto}://{host}/{slug}"),
                domain: host.to_owned(),
                title: title.to_owned(),
                snippet: snippet.to_owned(),
                provider: "bing".to_owned(),
            }
        };
        let raw = vec![
            mk_entry(
                "wenku.baidu.com",
                "view-999",
                "NISAR 卫星参数下载 VIP 文档",
                "NISAR L-band SAR",
            ),
            mk_entry(
                "www.sohu.com",
                "a-12345",
                "搜狐转载 Windows 资源管理器技巧",
                "无关内容",
            ),
            mk_entry(
                "blog.csdn.net",
                "details-888",
                "CSDN 转载 NISAR 简介",
                "NISAR L-band SAR orbit",
            ),
            mk_entry(
                "nisar.jpl.nasa.gov",
                "quick-facts",
                "NISAR Quick Facts - NASA JPL",
                "Official NISAR L-band SAR orbit parameters",
            ),
            mk_entry(
                "mintpy.readthedocs.io",
                "latest",
                "MintPy Documentation",
                "NISAR and Sentinel-1 time-series InSAR",
            ),
        ];

        let filtered = filter_and_rank_search_results(raw, "NISAR L-band SAR orbit", 5);
        assert_eq!(
            filtered.len(),
            3,
            "wenku.baidu.com and sohu.com must be excluded"
        );
        assert_eq!(filtered[0].domain, "nisar.jpl.nasa.gov");
        assert_eq!(filtered[1].domain, "mintpy.readthedocs.io");
        assert_eq!(filtered[2].domain, "blog.csdn.net");
    }

    #[test]
    fn active_proxy_skips_local_dns_pinning_rejection() {
        let parsed = parse_and_validate_http_url(
            "https://www.bing.com/search?q=insar",
            SsrfPolicy::default(),
        )
        .unwrap();
        let manual = ProxyPolicy::Manual(insar_core::ManualProxy::new("127.0.0.1", 7890).unwrap());
        let no_system_proxy =
            |_: &str, _: &str, _: u16| -> Result<Option<String>, String> { Ok(None) };
        let route = resolve_public_hop_route_with(
            &parsed,
            manual,
            SsrfPolicy::default(),
            None,
            false,
            &no_system_proxy,
            &|_, _| Err(WebPolicyError::ForbiddenTarget("198.18.0.1".to_owned())),
        )
        .expect("active manual proxy must not fail on local poisoned/TUN DNS");
        assert_eq!(
            route,
            PublicHopRoute {
                active_proxy: Some("http://127.0.0.1:7890".to_owned()),
                resolved_addr: None,
            }
        );
    }
}
