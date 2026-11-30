//! Release update metadata checker & hardened OS installer downloader/launcher.
//!
//! Privacy contract (`PRIV-REG-001`): Zero user telemetry — no installation ID,
//! no device fingerprint, no auth cookies, and no analytics headers are ever
//! included in update requests.

use flate2::read::ZlibDecoder;
use insar_application_service::{AgentApplication, NetworkProxyMode};
use reqwest::header::{CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_TYPE, LOCATION};
use reqwest::redirect::Policy;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Mutex, OnceLock};
use std::time::{Duration, Instant};

const GITHUB_LATEST_RELEASE_URL: &str =
    "https://api.github.com/repos/hhanmj/EOStage/releases/latest";
const GITHUB_RELEASES_HTML_PREFIX: &str = "https://github.com/hhanmj/EOStage/";
const MAX_METADATA_BYTES: u64 = 2 * 1024 * 1024;
const MAX_INSTALLER_BYTES: u64 = 512 * 1024 * 1024;
const MAX_REDIRECT_HOPS: usize = 5;
const METADATA_CHECK_TIMEOUT: Duration = Duration::from_secs(8);
const INSTALLER_DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(180);
const VERIFIED_RELEASE_CACHE_TTL: Duration = Duration::from_secs(15 * 60);

static VERIFIED_RELEASE_CACHE: OnceLock<Mutex<Option<VerifiedReleaseRecord>>> = OnceLock::new();
static UPDATE_INSTALL_IN_FLIGHT: AtomicBool = AtomicBool::new(false);

fn verified_release_cache() -> &'static Mutex<Option<VerifiedReleaseRecord>> {
    VERIFIED_RELEASE_CACHE.get_or_init(|| Mutex::new(None))
}

struct InstallFlightGuard<'a>(&'a AtomicBool);

impl<'a> InstallFlightGuard<'a> {
    fn acquire(flag: &'a AtomicBool) -> Result<Self, String> {
        if flag
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err(
                "UPDATE_INSTALL_IN_PROGRESS: 已有更新下载任务正在进行，请勿重复提交".to_owned(),
            );
        }
        Ok(Self(flag))
    }
}

impl Drop for InstallFlightGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

fn default_install_strategy() -> String {
    "open_release_page".to_owned()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppUpdateCheckResult {
    pub current_version: String,
    pub latest_version: Option<String>,
    pub has_update: bool,
    pub release_url: Option<String>,
    pub release_notes: Option<String>,
    #[serde(default)]
    pub published_at: Option<String>,
    #[serde(default)]
    pub installer_asset_name: Option<String>,
    #[serde(default)]
    pub installer_download_url: Option<String>,
    #[serde(default)]
    pub installer_sha256: Option<String>,
    #[serde(default)]
    pub installer_size_bytes: Option<u64>,
    #[serde(default = "default_install_strategy")]
    pub install_strategy: String,
    pub checked_at: String,
    pub status: String, // "up_to_date" | "update_available" | "no_release" | "offline_error"
    pub message_zh: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AppUpdateInstallRequest {
    pub version: String,
    #[serde(default)]
    pub asset_name: Option<String>,
    #[serde(default)]
    pub expected_sha256: Option<String>,
    #[serde(default)]
    pub launch_after_download: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppUpdateInstallResult {
    pub downloaded_path: String,
    pub sha256: String,
    pub size_bytes: u64,
    pub launched: bool,
    pub install_strategy: String,
    pub message_zh: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PrereleaseIdent {
    Num(u64),
    Alpha(String),
}

impl Ord for PrereleaseIdent {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        match (self, other) {
            (PrereleaseIdent::Num(a), PrereleaseIdent::Num(b)) => a.cmp(b),
            (PrereleaseIdent::Num(_), PrereleaseIdent::Alpha(_)) => Ordering::Less,
            (PrereleaseIdent::Alpha(_), PrereleaseIdent::Num(_)) => Ordering::Greater,
            (PrereleaseIdent::Alpha(a), PrereleaseIdent::Alpha(b)) => a.cmp(b),
        }
    }
}

impl PartialOrd for PrereleaseIdent {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedVersion {
    major: u64,
    minor: u64,
    patch: u64,
    prerelease: Option<Vec<PrereleaseIdent>>,
}

fn normalize_version_str(raw: &str) -> String {
    raw.trim().trim_start_matches(['v', 'V']).to_owned()
}

fn parse_version(raw: &str) -> Option<ParsedVersion> {
    let trimmed = normalize_version_str(raw);
    if trimmed.is_empty() {
        return None;
    }
    let without_build = trimmed.split_once('+').map(|(v, _)| v).unwrap_or(&trimmed);
    let (core, pre_raw) = match without_build.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (without_build, None),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = match parts.next() {
        Some(p) => p.parse::<u64>().ok()?,
        None => 0,
    };
    if parts.next().is_some() {
        return None;
    }
    let prerelease = if let Some(pre) = pre_raw {
        if pre.is_empty() {
            return None;
        }
        let mut idents = Vec::new();
        for seg in pre.split('.') {
            if seg.is_empty() || !seg.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                return None;
            }
            if seg.bytes().all(|b| b.is_ascii_digit()) {
                let num = seg.parse::<u64>().ok()?;
                idents.push(PrereleaseIdent::Num(num));
            } else {
                idents.push(PrereleaseIdent::Alpha(seg.to_owned()));
            }
        }
        Some(idents)
    } else {
        None
    };

    Some(ParsedVersion {
        major,
        minor,
        patch,
        prerelease,
    })
}

pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    let (Some(cur), Some(cand)) = (parse_version(current), parse_version(candidate)) else {
        return false;
    };
    match (cand.major, cand.minor, cand.patch).cmp(&(cur.major, cur.minor, cur.patch)) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => match (&cur.prerelease, &cand.prerelease) {
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (Some(a), Some(b)) => b > a,
            (None, None) => false,
        },
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UrlAllowlistKind {
    ReleaseCheck,
    InstallerInitial,
    InstallerRedirect,
}

#[derive(Debug, Clone)]
struct ParsedValidatedUrl {
    canonical_url: String,
    scheme: String,
    host: String,
    port: u16,
    is_loopback: bool,
}

fn is_forbidden_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let oct = v4.octets();
            v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_unspecified()
                || v4.is_multicast()
                || (oct[0] == 100 && (oct[1] & 0b1100_0000) == 0b0100_0000)
                || oct[0] == 0
                || oct[0] >= 240
                || (oct[0] == 192 && oct[1] == 0 && oct[2] == 0)
                || (oct[0] == 198 && (oct[1] == 18 || oct[1] == 19))
        }
        IpAddr::V6(v6) => {
            let segs = v6.segments();
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || ((segs[0] & 0xfe00) == 0xfc00)
                || ((segs[0] & 0xffc0) == 0xfe80)
                || (segs[0] == 0x2001 && segs[1] == 0x0db8)
                || v6
                    .to_ipv4_mapped()
                    .is_some_and(|v4| is_forbidden_ip(IpAddr::V4(v4)))
        }
    }
}

fn validate_url_against_allowlist(
    raw: &str,
    kind: UrlAllowlistKind,
    allow_test_loopback: bool,
) -> Result<ParsedValidatedUrl, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err("UPDATE_URL_INVALID: 更新地址为空或包含非法字符".to_owned());
    }
    let parsed = reqwest::Url::parse(trimmed)
        .map_err(|e| format!("UPDATE_URL_PARSE_FAILED: 更新地址格式无效: {e}"))?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("UPDATE_URL_CREDENTIAL_REJECTED: 更新地址禁止包含认证凭据".to_owned());
    }
    let scheme = parsed.scheme().to_ascii_lowercase();
    let raw_host = parsed
        .host_str()
        .filter(|h| !h.is_empty())
        .ok_or_else(|| "UPDATE_URL_MISSING_HOST: 更新地址缺少主机名".to_owned())?;
    if raw_host.ends_with('.') {
        return Err(format!(
            "UPDATE_URL_TRAILING_DOT_REJECTED: 拒绝非规范带尾点主机名 ({raw_host})"
        ));
    }
    let host = raw_host.to_ascii_lowercase();

    let is_loopback_host = host == "127.0.0.1" || host == "[::1]" || host == "::1";
    if allow_test_loopback && is_loopback_host {
        if scheme != "http" && scheme != "https" {
            return Err("UPDATE_URL_SCHEME_REJECTED: 测试回环地址仅支持 HTTP/HTTPS".to_owned());
        }
        let port = parsed.port_or_known_default().unwrap_or(80);
        return Ok(ParsedValidatedUrl {
            canonical_url: parsed.to_string(),
            scheme,
            host,
            port,
            is_loopback: true,
        });
    }

    if scheme != "https" {
        return Err("UPDATE_URL_NON_HTTPS: 更新地址仅允许使用 HTTPS 协议".to_owned());
    }
    let port = parsed.port_or_known_default().unwrap_or(443);
    if port != 443 {
        return Err("UPDATE_URL_PORT_REJECTED: 更新地址仅允许 443 端口".to_owned());
    }

    let path = parsed.path();
    let allowed = match kind {
        UrlAllowlistKind::ReleaseCheck => {
            host == "api.github.com" && path == "/repos/hhanmj/EOStage/releases/latest"
        }
        UrlAllowlistKind::InstallerInitial => match host.as_str() {
            "github.com" => path.starts_with("/hhanmj/EOStage/releases/download/"),
            "api.github.com" => path.starts_with("/repos/hhanmj/EOStage/releases/assets/"),
            _ => false,
        },
        UrlAllowlistKind::InstallerRedirect => match host.as_str() {
            "github.com" => path.starts_with("/hhanmj/EOStage/releases/download/"),
            "api.github.com" => path.starts_with("/repos/hhanmj/EOStage/releases/assets/"),
            "objects.githubusercontent.com"
            | "release-assets.githubusercontent.com"
            | "github-releases.githubusercontent.com" => !path.is_empty() && path != "/",
            _ => false,
        },
    };
    if !allowed {
        return Err(format!(
            "UPDATE_URL_HOST_REJECTED: 更新地址不在官方受信任白名单内 ({host})"
        ));
    }

    Ok(ParsedValidatedUrl {
        canonical_url: parsed.to_string(),
        scheme,
        host,
        port,
        is_loopback: false,
    })
}

fn sanitize_release_html_url(raw: Option<&str>) -> String {
    let default_url = "https://github.com/hhanmj/EOStage/releases".to_owned();
    let Some(candidate) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return default_url;
    };
    if candidate.starts_with(GITHUB_RELEASES_HTML_PREFIX)
        && !candidate.contains('@')
        && !candidate
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        candidate.to_owned()
    } else {
        default_url
    }
}

fn remaining_budget(deadline: Instant, timeout_code: &str) -> Result<Duration, String> {
    let now = Instant::now();
    if now >= deadline {
        return Err(format!("{timeout_code}: 更新网络操作超出总时间预算"));
    }
    Ok(deadline.saturating_duration_since(now))
}

fn matches_no_proxy(no_proxy_raw: &str, host: &str, port: u16) -> bool {
    let clean_host = host.trim_matches(['[', ']']).to_ascii_lowercase();
    for entry in no_proxy_raw.split(',') {
        let token = entry.trim().to_ascii_lowercase();
        if token.is_empty() {
            continue;
        }
        if token == "*" {
            return true;
        }
        let (pattern_host, pattern_port) = if let Some((h, p)) = token.rsplit_once(':') {
            if let Ok(parsed_port) = p.parse::<u16>() {
                (h.trim_matches(['[', ']']), Some(parsed_port))
            } else {
                (token.as_str(), None)
            }
        } else {
            (token.as_str(), None)
        };
        if let Some(pp) = pattern_port {
            if pp != port {
                continue;
            }
        }
        let normalized_pat = pattern_host.trim_start_matches('.');
        if clean_host == normalized_pat
            || (clean_host.len() > normalized_pat.len()
                && clean_host.ends_with(&format!(".{normalized_pat}")))
        {
            return true;
        }
    }
    false
}

fn resolve_applicable_env_proxy_with_lookup<F>(
    scheme: &str,
    host: &str,
    port: u16,
    mut lookup: F,
) -> Option<String>
where
    F: FnMut(&str) -> Option<String>,
{
    let no_proxy = lookup("NO_PROXY")
        .or_else(|| lookup("no_proxy"))
        .unwrap_or_default();
    if !no_proxy.trim().is_empty() && matches_no_proxy(&no_proxy, host, port) {
        return None;
    }
    let keys: &[&str] = if scheme.eq_ignore_ascii_case("https") {
        &[
            "HTTPS_PROXY",
            "https_proxy",
            "ALL_PROXY",
            "all_proxy",
            "HTTP_PROXY",
            "http_proxy",
        ]
    } else {
        &["HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"]
    };
    for key in keys {
        if let Some(val) = lookup(key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

fn resolve_host_with_deadline(
    lookup_host: &str,
    port: u16,
    deadline: Instant,
    timeout_code: &str,
) -> Result<Vec<SocketAddr>, String> {
    let budget = remaining_budget(deadline, timeout_code)?;
    let host_owned = lookup_host.to_owned();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let res = (host_owned.as_str(), port).to_socket_addrs().map(|iter| {
            let addrs: Vec<SocketAddr> = iter.collect();
            addrs
        });
        let _ = tx.send(res);
    });
    let addrs = rx
        .recv_timeout(budget)
        .map_err(|_| format!("{timeout_code}: DNS 解析超时 ({lookup_host})"))?
        .map_err(|e| format!("DNS 解析失败 ({lookup_host}): {e}"))?;
    if addrs.is_empty() {
        return Err(format!("DNS 解析返回空地址 ({lookup_host})"));
    }
    for addr in &addrs {
        if is_forbidden_ip(addr.ip()) {
            return Err(format!(
                "SSRF_FORBIDDEN_RESOLVED_IP: 拒绝连接内网或保留 IP ({})",
                addr.ip()
            ));
        }
    }
    Ok(addrs)
}

fn build_pinned_client_for_hop(
    application: &AgentApplication,
    hop: &ParsedValidatedUrl,
    deadline: Instant,
    timeout_code: &str,
) -> Result<reqwest::blocking::Client, String> {
    let settings = application
        .0
        .get_network_settings()
        .map_err(|_| "网络配置不可用".to_owned())?;
    let user_agent = format!("EOStage/{}", env!("CARGO_PKG_VERSION"));
    let budget = remaining_budget(deadline, timeout_code)?;
    let mut builder = reqwest::blocking::Client::builder()
        .timeout(budget)
        .connect_timeout(budget.min(Duration::from_secs(15)))
        .redirect(Policy::none())
        .no_proxy()
        .user_agent(user_agent);

    if hop.is_loopback {
        return builder
            .build()
            .map_err(|e| format!("创建更新测试客户端失败: {e}"));
    }

    match settings.proxy_mode() {
        NetworkProxyMode::Manual => {
            let proxy_url = settings.proxy_url.trim();
            if !proxy_url.is_empty() {
                let proxy =
                    reqwest::Proxy::all(proxy_url).map_err(|e| format!("代理地址无效: {e}"))?;
                return builder
                    .proxy(proxy)
                    .build()
                    .map_err(|e| format!("创建代理 HTTP 客户端失败: {e}"));
            }
        }
        NetworkProxyMode::Auto => {
            if let Some(proxy_url) =
                resolve_applicable_env_proxy_with_lookup(&hop.scheme, &hop.host, hop.port, |k| {
                    std::env::var(k).ok()
                })
            {
                let proxy = reqwest::Proxy::all(&proxy_url)
                    .map_err(|e| format!("环境代理地址无效: {e}"))?;
                return builder
                    .proxy(proxy)
                    .build()
                    .map_err(|e| format!("创建 HTTP 客户端失败: {e}"));
            }
        }
        NetworkProxyMode::Direct => {}
    }

    let lookup_host = hop.host.trim_matches(['[', ']']);
    let resolved = resolve_host_with_deadline(lookup_host, hop.port, deadline, timeout_code)?;
    builder = builder.resolve_to_addrs(lookup_host, &resolved);
    builder
        .build()
        .map_err(|e| format!("创建 HTTP 客户端失败: {e}"))
}

fn fetch_with_validated_redirects(
    application: &AgentApplication,
    initial_url: &str,
    initial_kind: UrlAllowlistKind,
    redirect_kind: UrlAllowlistKind,
    accept_header: Option<&str>,
    deadline: Instant,
    timeout_code: &str,
    allow_test_loopback: bool,
) -> Result<(reqwest::blocking::Response, ParsedValidatedUrl), String> {
    let initial_parsed =
        validate_url_against_allowlist(initial_url, initial_kind, allow_test_loopback)?;
    let mut current_url = initial_parsed.canonical_url.clone();

    for hop_idx in 0..=MAX_REDIRECT_HOPS {
        let hop_kind = if hop_idx == 0 {
            initial_kind
        } else {
            redirect_kind
        };
        let validated =
            validate_url_against_allowlist(&current_url, hop_kind, allow_test_loopback)?;
        if validated.is_loopback != initial_parsed.is_loopback {
            return Err("SSRF_CROSS_ZONE_REDIRECT: 禁止公网与回环地址跨区重定向".to_owned());
        }
        let client = build_pinned_client_for_hop(application, &validated, deadline, timeout_code)?;
        let mut req = client.get(&validated.canonical_url);
        if let Some(accept) = accept_header {
            req = req.header("Accept", accept);
        }
        let resp = req.send().map_err(|e| format!("网络请求失败: {e}"))?;

        if resp.status().is_redirection() {
            if hop_idx >= MAX_REDIRECT_HOPS {
                return Err("TOO_MANY_REDIRECTS: 更新重定向次数过多".to_owned());
            }
            let loc = resp
                .headers()
                .get(LOCATION)
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "REDIRECT_MISSING_LOCATION: 重定向缺少目标地址".to_owned())?;
            let base = reqwest::Url::parse(&validated.canonical_url)
                .map_err(|e| format!("解析基准 URL 失败: {e}"))?;
            let joined = base
                .join(loc)
                .map_err(|e| format!("解析重定向地址失败: {e}"))?;
            current_url = joined.to_string();
            continue;
        }

        return Ok((resp, validated));
    }

    Err("TOO_MANY_REDIRECTS: 更新重定向次数过多".to_owned())
}

fn reject_unexpected_encoding(resp: &reqwest::blocking::Response) -> Result<(), String> {
    if let Some(enc_val) = resp.headers().get(CONTENT_ENCODING) {
        let enc = enc_val
            .to_str()
            .map_err(|_| "UPDATE_BAD_CONTENT_ENCODING: 响应编码头非法".to_owned())?
            .trim()
            .to_ascii_lowercase();
        if !enc.is_empty() && enc != "identity" {
            return Err(format!(
                "UPDATE_UNEXPECTED_CONTENT_ENCODING: 拒绝非 identity 内容编码 ({enc})"
            ));
        }
    }
    Ok(())
}

fn read_limited_bytes(
    mut resp: reqwest::blocking::Response,
    max_bytes: u64,
    deadline: Instant,
) -> Result<Vec<u8>, String> {
    if let Some(cl) = resp
        .headers()
        .get(CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
    {
        if cl > max_bytes {
            return Err(format!(
                "UPDATE_METADATA_TOO_LARGE: 响应体积超过上限 ({cl} > {max_bytes})"
            ));
        }
    }
    let mut buf = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    loop {
        remaining_budget(deadline, "UPDATE_CHECK_TIMEOUT")?;
        let n = resp
            .read(&mut chunk)
            .map_err(|e| format!("读取更新响应失败: {e}"))?;
        if n == 0 {
            break;
        }
        if (buf.len() as u64).saturating_add(n as u64) > max_bytes {
            return Err(format!(
                "UPDATE_METADATA_TOO_LARGE: 响应体超过上限 ({max_bytes} bytes)"
            ));
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    Ok(buf)
}

fn is_valid_strict_asset_name_for_current_os(name: &str) -> bool {
    is_valid_strict_asset_name(name, current_host_os_tag())
}

fn current_host_os_tag() -> &'static str {
    if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(windows) {
        "windows"
    } else {
        "linux"
    }
}

fn is_valid_strict_asset_name(name: &str, host_os: &str) -> bool {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.len() > 160 {
        return false;
    }
    if trimmed.contains('/') || trimmed.contains('\\') || trimmed.contains("..") {
        return false;
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-' || b == b'_')
    {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    match host_os {
        "macos" => lower.ends_with(".dmg") || lower.ends_with(".pkg"),
        "windows" => lower.ends_with(".exe") || lower.ends_with(".msi"),
        _ => false,
    }
}

fn parse_sha256_hex(raw: &str) -> Option<String> {
    let clean = raw
        .trim()
        .strip_prefix("sha256:")
        .or_else(|| raw.trim().strip_prefix("SHA256:"))
        .unwrap_or(raw.trim());
    if clean.len() == 64 && clean.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(clean.to_ascii_lowercase())
    } else {
        None
    }
}

fn find_sha256_in_release_body(body: Option<&str>, asset_name: &str) -> Option<String> {
    let body = body?;
    for line in body.lines() {
        let tokens: Vec<&str> = line
            .split(|c: char| c.is_whitespace() || c == '|' || c == '`' || c == '*')
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .collect();
        let has_exact_asset = tokens
            .iter()
            .any(|tok| *tok == asset_name || tok.strip_suffix(':') == Some(asset_name));
        if !has_exact_asset {
            continue;
        }
        for token in tokens {
            if let Some(hex) = parse_sha256_hex(token) {
                return Some(hex);
            }
        }
    }
    None
}

fn asset_priority_score(name: &str, host_os: &str, host_arch: &str) -> Option<i32> {
    if !is_valid_strict_asset_name(name, host_os) {
        return None;
    }
    let lower = name.to_ascii_lowercase();
    let mut score = 10;
    match host_os {
        "macos" => {
            if lower.ends_with(".dmg") {
                score += 40;
            } else if lower.ends_with(".pkg") {
                score += 20;
            }
            if host_arch == "aarch64" {
                if lower.contains("aarch64") || lower.contains("arm64") {
                    score += 30;
                } else if lower.contains("x64") || lower.contains("x86_64") {
                    score -= 20;
                }
            } else if lower.contains("x64") || lower.contains("x86_64") {
                score += 30;
            } else if lower.contains("aarch64") || lower.contains("arm64") {
                score -= 20;
            }
        }
        "windows" => {
            if lower.ends_with(".exe") {
                score += 40;
                if lower.contains("setup") || lower.contains("nsis") {
                    score += 20;
                }
            } else if lower.ends_with(".msi") {
                score += 25;
            }
            if lower.contains("x64") || lower.contains("x86_64") || lower.contains("win64") {
                score += 20;
            }
        }
        _ => return None,
    }
    Some(score)
}

#[derive(Debug, Clone)]
struct SelectedInstallerAsset {
    asset_name: String,
    download_url: String,
    sha256: Option<String>,
    size_bytes: Option<u64>,
    install_strategy: String,
}

#[derive(Debug, Clone)]
struct VerifiedReleaseRecord {
    tag_name: String,
    normalized_version: String,
    asset: SelectedInstallerAsset,
    fetched_at: Instant,
}

fn select_installer_asset(
    payload: &serde_json::Value,
    body: Option<&str>,
    allow_test_loopback: bool,
) -> Option<SelectedInstallerAsset> {
    let assets = payload.get("assets")?.as_array()?;
    let host_os = current_host_os_tag();
    let host_arch = std::env::consts::ARCH;

    let mut best: Option<(i32, SelectedInstallerAsset)> = None;
    for asset in assets {
        let Some(name) = asset.get("name").and_then(|v| v.as_str()).map(str::trim) else {
            continue;
        };
        let Some(score) = asset_priority_score(name, host_os, host_arch) else {
            continue;
        };
        let Some(download_url) = asset
            .get("browser_download_url")
            .and_then(|v| v.as_str())
            .map(str::trim)
        else {
            continue;
        };
        let Ok(validated_url) = validate_url_against_allowlist(
            download_url,
            UrlAllowlistKind::InstallerInitial,
            allow_test_loopback,
        ) else {
            continue;
        };
        let sha256 = asset
            .get("digest")
            .and_then(|v| v.as_str())
            .and_then(parse_sha256_hex)
            .or_else(|| find_sha256_in_release_body(body, name));
        let size_bytes = asset.get("size").and_then(|v| v.as_u64());
        let strategy = if sha256.is_some() {
            match host_os {
                "macos" => "macos_installer".to_owned(),
                "windows" => "windows_installer".to_owned(),
                _ => "open_release_page".to_owned(),
            }
        } else {
            "open_release_page".to_owned()
        };
        let candidate = SelectedInstallerAsset {
            asset_name: name.to_owned(),
            download_url: validated_url.canonical_url,
            sha256,
            size_bytes,
            install_strategy: strategy,
        };
        if best
            .as_ref()
            .is_none_or(|(best_score, _)| score > *best_score)
        {
            best = Some((score, candidate));
        }
    }

    best.map(|(_, item)| item)
}

pub fn check_latest_release(
    application: &AgentApplication,
    current_version: &str,
) -> AppUpdateCheckResult {
    let deadline = Instant::now() + METADATA_CHECK_TIMEOUT;
    let (result, verified) = check_latest_release_from_url_inner(
        application,
        current_version,
        GITHUB_LATEST_RELEASE_URL,
        deadline,
        false,
    );
    if !result.has_update {
        if let Ok(mut guard) = verified_release_cache().lock() {
            *guard = None;
        }
    } else if let Some(record) = verified {
        if let Ok(mut guard) = verified_release_cache().lock() {
            *guard = Some(record);
        }
    }
    result
}

#[cfg(test)]
fn check_latest_release_from_url(
    application: &AgentApplication,
    current_version: &str,
    check_url: &str,
    allow_test_loopback: bool,
) -> AppUpdateCheckResult {
    let deadline = Instant::now() + METADATA_CHECK_TIMEOUT;
    check_latest_release_from_url_inner(
        application,
        current_version,
        check_url,
        deadline,
        allow_test_loopback,
    )
    .0
}

fn check_latest_release_from_url_inner(
    application: &AgentApplication,
    current_version: &str,
    check_url: &str,
    deadline: Instant,
    allow_test_loopback: bool,
) -> (AppUpdateCheckResult, Option<VerifiedReleaseRecord>) {
    let checked_at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let make_offline = |msg: String| AppUpdateCheckResult {
        current_version: current_version.to_owned(),
        latest_version: None,
        has_update: false,
        release_url: None,
        release_notes: None,
        published_at: None,
        installer_asset_name: None,
        installer_download_url: None,
        installer_sha256: None,
        installer_size_bytes: None,
        install_strategy: default_install_strategy(),
        checked_at: checked_at.clone(),
        status: "offline_error".to_owned(),
        message_zh: msg,
    };

    let (resp, _) = match fetch_with_validated_redirects(
        application,
        check_url,
        UrlAllowlistKind::ReleaseCheck,
        UrlAllowlistKind::ReleaseCheck,
        Some("application/vnd.github+json"),
        deadline,
        "UPDATE_CHECK_TIMEOUT",
        allow_test_loopback,
    ) {
        Ok(pair) => pair,
        Err(_) => {
            return (
                make_offline(
                    "检查更新失败：暂时无法连接发布服务器，请检查网络或代理设置。".to_owned(),
                ),
                None,
            );
        }
    };

    if resp.status().as_u16() == 404 {
        return (
            AppUpdateCheckResult {
                current_version: current_version.to_owned(),
                latest_version: None,
                has_update: false,
                release_url: Some("https://github.com/hhanmj/EOStage/releases".to_owned()),
                release_notes: None,
                published_at: None,
                installer_asset_name: None,
                installer_download_url: None,
                installer_sha256: None,
                installer_size_bytes: None,
                install_strategy: default_install_strategy(),
                checked_at,
                status: "no_release".to_owned(),
                message_zh: "当前已是最新测试版本，暂无更高正式版本发布。".to_owned(),
            },
            None,
        );
    }

    if !resp.status().is_success() {
        return (
            make_offline(format!(
                "检查更新失败（HTTP {}），请稍后再试。",
                resp.status().as_u16()
            )),
            None,
        );
    }

    if reject_unexpected_encoding(&resp).is_err() {
        return (
            make_offline("检查更新失败：响应编码异常。".to_owned()),
            None,
        );
    }
    if let Some(ct) = resp
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_ascii_lowercase)
    {
        if ct.contains("text/html") || ct.contains("application/xhtml") {
            return (
                make_offline("检查更新失败：返回内容类型异常。".to_owned()),
                None,
            );
        }
    }

    let raw_bytes = match read_limited_bytes(resp, MAX_METADATA_BYTES, deadline) {
        Ok(b) => b,
        Err(_) => {
            return (
                make_offline("检查更新失败：返回体读取异常或超出限制。".to_owned()),
                None,
            );
        }
    };

    let payload: serde_json::Value = match serde_json::from_slice(&raw_bytes) {
        Ok(v) => v,
        Err(_) => {
            return (
                make_offline("检查更新失败：返回格式异常。".to_owned()),
                None,
            )
        }
    };

    let tag = payload
        .get("tag_name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let Some(latest_tag) = tag else {
        return (
            AppUpdateCheckResult {
                current_version: current_version.to_owned(),
                latest_version: None,
                has_update: false,
                release_url: Some("https://github.com/hhanmj/EOStage/releases".to_owned()),
                release_notes: None,
                published_at: None,
                installer_asset_name: None,
                installer_download_url: None,
                installer_sha256: None,
                installer_size_bytes: None,
                install_strategy: default_install_strategy(),
                checked_at,
                status: "no_release".to_owned(),
                message_zh: "暂未检测到有效版本标签。".to_owned(),
            },
            None,
        );
    };

    let release_url = Some(sanitize_release_html_url(
        payload.get("html_url").and_then(|v| v.as_str()),
    ));
    let full_body = payload.get("body").and_then(|v| v.as_str());
    let release_notes = full_body.map(|s| s.chars().take(8000).collect::<String>());
    let published_at = payload
        .get("published_at")
        .and_then(|v| v.as_str())
        .or_else(|| payload.get("created_at").and_then(|v| v.as_str()))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let selected_asset = select_installer_asset(&payload, full_body, allow_test_loopback);
    let has_update = is_newer_version(current_version, latest_tag);

    let verified_record = if has_update {
        selected_asset
            .as_ref()
            .filter(|a| a.sha256.is_some())
            .map(|asset| VerifiedReleaseRecord {
                tag_name: latest_tag.to_owned(),
                normalized_version: normalize_version_str(latest_tag),
                asset: asset.clone(),
                fetched_at: Instant::now(),
            })
    } else {
        None
    };

    let result = AppUpdateCheckResult {
        current_version: current_version.to_owned(),
        latest_version: Some(latest_tag.to_owned()),
        has_update,
        release_url,
        release_notes,
        published_at,
        installer_asset_name: selected_asset.as_ref().map(|a| a.asset_name.clone()),
        installer_download_url: selected_asset.as_ref().map(|a| a.download_url.clone()),
        installer_sha256: selected_asset.as_ref().and_then(|a| a.sha256.clone()),
        installer_size_bytes: selected_asset.as_ref().and_then(|a| a.size_bytes),
        install_strategy: selected_asset
            .map(|a| a.install_strategy)
            .unwrap_or_else(default_install_strategy),
        checked_at,
        status: if has_update {
            "update_available".to_owned()
        } else {
            "up_to_date".to_owned()
        },
        message_zh: if has_update {
            format!(
                "发现新版本 {}（当前 {}），可下载安装。",
                latest_tag, current_version
            )
        } else {
            format!("当前已是最新版本（{}）。", current_version)
        },
    };
    (result, verified_record)
}

struct TempFileCleanupGuard(Option<PathBuf>);

impl TempFileCleanupGuard {
    fn new(path: PathBuf) -> Self {
        Self(Some(path))
    }

    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for TempFileCleanupGuard {
    fn drop(&mut self) {
        if let Some(p) = self.0.take() {
            let _ = fs::remove_file(p);
        }
    }
}

fn ensure_not_symlink(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                Err(format!(
                    "UPDATE_SYMLINK_REJECTED: 禁止向符号链接路径写入安装包 ({})",
                    path.display()
                ))
            } else {
                Ok(())
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("读取路径属性失败: {err}")),
    }
}

fn validate_pe_structure(f: &mut File, file_len: u64) -> Result<(), String> {
    if file_len < 256 {
        return Err("INSTALLER_INVALID_EXE: .exe 安装包过小或已截断".to_owned());
    }
    f.seek(SeekFrom::Start(0))
        .map_err(|_| "INSTALLER_INVALID_EXE: 重置读取游标失败".to_owned())?;
    let mut dos_hdr = [0u8; 64];
    f.read_exact(&mut dos_hdr)
        .map_err(|_| "INSTALLER_INVALID_EXE: 无法读取 DOS 头".to_owned())?;
    if &dos_hdr[0..2] != b"MZ" {
        return Err("INSTALLER_INVALID_EXE: 缺少 MZ 文件头".to_owned());
    }
    let e_lfanew = u32::from_le_bytes([dos_hdr[60], dos_hdr[61], dos_hdr[62], dos_hdr[63]]) as u64;
    if e_lfanew < 64 || e_lfanew.checked_add(24).is_none_or(|end| end > file_len) {
        return Err("INSTALLER_INVALID_EXE: PE 头偏移越界或文件截断".to_owned());
    }
    f.seek(SeekFrom::Start(e_lfanew))
        .map_err(|_| "INSTALLER_INVALID_EXE: 定位 PE 头失败".to_owned())?;
    let mut pe_hdr = [0u8; 24];
    f.read_exact(&mut pe_hdr)
        .map_err(|_| "INSTALLER_INVALID_EXE: 读取 PE 头失败".to_owned())?;
    if &pe_hdr[0..4] != b"PE\0\0" {
        return Err("INSTALLER_INVALID_EXE: 缺少有效 PE 签名".to_owned());
    }
    let machine = u16::from_le_bytes([pe_hdr[4], pe_hdr[5]]);
    let num_sections = u16::from_le_bytes([pe_hdr[6], pe_hdr[7]]) as u64;
    let size_of_opt = u16::from_le_bytes([pe_hdr[20], pe_hdr[21]]) as u64;
    if !matches!(machine, 0x8664 | 0xAA64 | 0x014C) || !(1..=96).contains(&num_sections) {
        return Err("INSTALLER_INVALID_EXE: PE 架构或节表计数异常".to_owned());
    }
    if size_of_opt < 96 || size_of_opt > 4096 {
        return Err("INSTALLER_INVALID_EXE: PE OptionalHeader 长度异常".to_owned());
    }
    let opt_end = e_lfanew
        .checked_add(24)
        .and_then(|v| v.checked_add(size_of_opt))
        .ok_or_else(|| "INSTALLER_INVALID_EXE: OptionalHeader 偏移溢出".to_owned())?;
    let section_table_bytes = num_sections
        .checked_mul(40)
        .ok_or_else(|| "INSTALLER_INVALID_EXE: 节表大小溢出".to_owned())?;
    let tables_end = opt_end
        .checked_add(section_table_bytes)
        .ok_or_else(|| "INSTALLER_INVALID_EXE: 节表末尾偏移溢出".to_owned())?;
    if tables_end > file_len {
        return Err("INSTALLER_INVALID_EXE: OptionalHeader 或节表超出文件边界".to_owned());
    }

    let mut opt_buf = vec![0u8; size_of_opt as usize];
    f.read_exact(&mut opt_buf)
        .map_err(|_| "INSTALLER_INVALID_EXE: 读取 OptionalHeader 失败".to_owned())?;
    let opt_magic = u16::from_le_bytes([opt_buf[0], opt_buf[1]]);
    let min_opt = match opt_magic {
        0x010B => 96u64,  // PE32
        0x020B => 112u64, // PE32+
        _ => return Err("INSTALLER_INVALID_EXE: OptionalHeader Magic 非法".to_owned()),
    };
    if size_of_opt < min_opt {
        return Err("INSTALLER_INVALID_EXE: OptionalHeader 长度小于格式要求".to_owned());
    }
    let size_of_headers =
        u32::from_le_bytes([opt_buf[60], opt_buf[61], opt_buf[62], opt_buf[63]]) as u64;
    if size_of_headers < tables_end || size_of_headers > file_len {
        return Err("INSTALLER_INVALID_EXE: SizeOfHeaders 越界或小于头表结尾".to_owned());
    }

    let mut sec_buf = vec![0u8; section_table_bytes as usize];
    f.read_exact(&mut sec_buf)
        .map_err(|_| "INSTALLER_INVALID_EXE: 读取节表失败".to_owned())?;
    let mut has_nonempty_section = false;
    for sec in sec_buf.chunks_exact(40) {
        let size_of_raw = u32::from_le_bytes([sec[16], sec[17], sec[18], sec[19]]) as u64;
        let ptr_to_raw = u32::from_le_bytes([sec[20], sec[21], sec[22], sec[23]]) as u64;
        if size_of_raw > 0 {
            has_nonempty_section = true;
            if ptr_to_raw < size_of_headers
                || ptr_to_raw
                    .checked_add(size_of_raw)
                    .is_none_or(|end| end > file_len)
            {
                return Err("INSTALLER_INVALID_EXE: PE 节原始数据偏移或长度越界".to_owned());
            }
        }
    }
    if !has_nonempty_section {
        return Err("INSTALLER_INVALID_EXE: PE 文件缺少有效原始节数据".to_owned());
    }
    Ok(())
}

fn read_cfb_fat_entry(
    f: &mut File,
    difat: &[u32],
    sector_size: u64,
    sector_idx: u32,
) -> Result<u32, String> {
    let entries_per_fat = sector_size / 4;
    let fat_slot = (sector_idx as u64) / entries_per_fat;
    let entry_idx = ((sector_idx as u64) % entries_per_fat) as usize;
    let fat_sec = *difat
        .get(fat_slot as usize)
        .ok_or_else(|| "INSTALLER_INVALID_MSI: FAT 索引超出头表范围".to_owned())?;
    let fat_byte_offset = (1u64 + fat_sec as u64)
        .checked_mul(sector_size)
        .and_then(|base| base.checked_add((entry_idx as u64) * 4))
        .ok_or_else(|| "INSTALLER_INVALID_MSI: FAT 偏移溢出".to_owned())?;
    f.seek(SeekFrom::Start(fat_byte_offset))
        .map_err(|_| "INSTALLER_INVALID_MSI: 定位 FAT 表项失败".to_owned())?;
    let mut raw = [0u8; 4];
    f.read_exact(&mut raw)
        .map_err(|_| "INSTALLER_INVALID_MSI: 读取 FAT 表项失败".to_owned())?;
    Ok(u32::from_le_bytes(raw))
}

fn validate_msi_cfb_structure(f: &mut File, file_len: u64) -> Result<(), String> {
    if file_len < 1536 {
        return Err("INSTALLER_INVALID_MSI: .msi 安装包过小或已截断".to_owned());
    }
    f.seek(SeekFrom::Start(0))
        .map_err(|_| "INSTALLER_INVALID_MSI: 重置读取游标失败".to_owned())?;
    let mut hdr = [0u8; 512];
    f.read_exact(&mut hdr)
        .map_err(|_| "INSTALLER_INVALID_MSI: 读取 CFB 文件头失败".to_owned())?;
    const OLE_CFB_MAGIC: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
    if hdr[0..8] != OLE_CFB_MAGIC {
        return Err("INSTALLER_INVALID_MSI: 非合法 OLE Compound 文件头".to_owned());
    }
    let major_ver = u16::from_le_bytes([hdr[26], hdr[27]]);
    let byte_order = u16::from_le_bytes([hdr[28], hdr[29]]);
    let sector_shift = u16::from_le_bytes([hdr[30], hdr[31]]);
    if byte_order != 0xFFFE
        || !((major_ver == 3 && sector_shift == 9) || (major_ver == 4 && sector_shift == 12))
    {
        return Err("INSTALLER_INVALID_MSI: CFB 版本或扇区参数异常".to_owned());
    }
    let sector_size = 1u64 << sector_shift;
    if file_len < sector_size * 3 {
        return Err("INSTALLER_INVALID_MSI: CFB 文件缺少 FAT 与目录扇区".to_owned());
    }
    let total_sectors = (file_len - sector_size) / sector_size;
    let num_fat_sectors = u32::from_le_bytes([hdr[44], hdr[45], hdr[46], hdr[47]]);
    let first_dir_sector = u32::from_le_bytes([hdr[48], hdr[49], hdr[50], hdr[51]]);
    if num_fat_sectors == 0 || (first_dir_sector as u64) >= total_sectors {
        return Err("INSTALLER_INVALID_MSI: FAT 计数或目录首扇区索引越界".to_owned());
    }

    let mut difat = Vec::with_capacity(109);
    for chunk in hdr[76..512].chunks_exact(4) {
        difat.push(u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
    }
    let checked_fat_count = (num_fat_sectors as usize).min(109);
    for &sec in &difat[..checked_fat_count] {
        if (sec as u64) >= total_sectors {
            return Err("INSTALLER_INVALID_MSI: DIFAT 指向越界扇区".to_owned());
        }
    }

    let first_fat_sec = difat[0];
    if (first_fat_sec as u64) < (sector_size / 4) * 109 {
        let fat_self = read_cfb_fat_entry(f, &difat, sector_size, first_fat_sec)?;
        if fat_self != 0xFFFFFFFD {
            return Err("INSTALLER_INVALID_MSI: CFB FAT 扇区标记异常".to_owned());
        }
    }
    if (first_dir_sector as u64) < (sector_size / 4) * (checked_fat_count as u64) {
        let dir_fat = read_cfb_fat_entry(f, &difat, sector_size, first_dir_sector)?;
        if dir_fat == 0xFFFFFFFF {
            return Err("INSTALLER_INVALID_MSI: CFB 目录扇区未被 FAT 分配".to_owned());
        }
    }

    let dir_offset = (1u64 + first_dir_sector as u64) * sector_size;
    f.seek(SeekFrom::Start(dir_offset))
        .map_err(|_| "INSTALLER_INVALID_MSI: 定位目录扇区失败".to_owned())?;
    let mut dir_sector = vec![0u8; sector_size as usize];
    f.read_exact(&mut dir_sector)
        .map_err(|_| "INSTALLER_INVALID_MSI: 读取目录扇区失败".to_owned())?;

    let root = &dir_sector[0..128];
    let root_name_len = u16::from_le_bytes([root[64], root[65]]) as usize;
    let root_obj_type = root[66];
    const ROOT_ENTRY_UTF16: [u8; 22] = *b"R\0o\0o\0t\0 \0E\0n\0t\0r\0y\0\0\0";
    if root_obj_type != 5
        || root_name_len != ROOT_ENTRY_UTF16.len()
        || root[0..22] != ROOT_ENTRY_UTF16
    {
        return Err("INSTALLER_INVALID_MSI: CFB 缺少有效 Root Entry 目录项".to_owned());
    }

    let has_child_entry = dir_sector.chunks_exact(128).skip(1).any(|entry| {
        let name_len = u16::from_le_bytes([entry[64], entry[65]]) as usize;
        let obj_type = entry[66];
        matches!(obj_type, 1 | 2) && name_len >= 4 && name_len <= 64 && name_len % 2 == 0
    });
    if !has_child_entry {
        return Err("INSTALLER_INVALID_MSI: CFB 目录缺少有效存储或流项".to_owned());
    }
    Ok(())
}

fn validate_dmg_udif_structure(f: &mut File, file_len: u64) -> Result<(), String> {
    if file_len <= 512 {
        return Err("INSTALLER_INVALID_DMG: .dmg 镜像过小或已截断".to_owned());
    }
    let payload_limit = file_len - 512;
    f.seek(SeekFrom::Start(payload_limit))
        .map_err(|_| "INSTALLER_INVALID_DMG: 定位 koly 尾块失败".to_owned())?;
    let mut koly = [0u8; 512];
    f.read_exact(&mut koly)
        .map_err(|_| "INSTALLER_INVALID_DMG: 读取 koly 尾块失败".to_owned())?;
    if &koly[0..4] != b"koly" {
        return Err("INSTALLER_INVALID_DMG: 缺少有效 UDIF koly 尾块签名".to_owned());
    }
    let version = u32::from_be_bytes([koly[4], koly[5], koly[6], koly[7]]);
    let header_size = u32::from_be_bytes([koly[8], koly[9], koly[10], koly[11]]);
    let data_fork_offset = u64::from_be_bytes(koly[24..32].try_into().unwrap_or([0; 8]));
    let data_fork_len = u64::from_be_bytes(koly[32..40].try_into().unwrap_or([0; 8]));
    let xml_offset = u64::from_be_bytes(koly[216..224].try_into().unwrap_or([0; 8]));
    let xml_len = u64::from_be_bytes(koly[224..232].try_into().unwrap_or([0; 8]));

    if version != 4
        || header_size != 512
        || data_fork_len == 0
        || xml_len < 32
        || xml_len > 4 * 1024 * 1024
        || data_fork_offset
            .checked_add(data_fork_len)
            .is_none_or(|end| end > payload_limit)
        || xml_offset < data_fork_offset.saturating_add(data_fork_len)
        || xml_offset
            .checked_add(xml_len)
            .is_none_or(|end| end > payload_limit)
    {
        return Err("INSTALLER_INVALID_DMG: UDIF koly 偏移或数据/XML 长度越界".to_owned());
    }

    f.seek(SeekFrom::Start(xml_offset))
        .map_err(|_| "INSTALLER_INVALID_DMG: 定位 UDIF XML 分区表失败".to_owned())?;
    let mut xml_buf = vec![0u8; xml_len as usize];
    f.read_exact(&mut xml_buf)
        .map_err(|_| "INSTALLER_INVALID_DMG: 读取 UDIF XML 分区表失败".to_owned())?;
    let xml_str = std::str::from_utf8(&xml_buf)
        .map_err(|_| "INSTALLER_INVALID_DMG: UDIF XML 分区表非有效 UTF-8".to_owned())?;
    if !xml_str.contains("<plist") || !xml_str.contains("<key>blkx</key>") {
        return Err("INSTALLER_INVALID_DMG: UDIF XML 缺少 plist 或 blkx 分区映射".to_owned());
    }
    Ok(())
}

fn validate_pkg_xar_structure(f: &mut File, file_len: u64) -> Result<(), String> {
    if file_len < 64 {
        return Err("INSTALLER_INVALID_PKG: .pkg 安装包过小或已截断".to_owned());
    }
    f.seek(SeekFrom::Start(0))
        .map_err(|_| "INSTALLER_INVALID_PKG: 重置读取游标失败".to_owned())?;
    let mut hdr = [0u8; 28];
    f.read_exact(&mut hdr)
        .map_err(|_| "INSTALLER_INVALID_PKG: 读取 XAR 头失败".to_owned())?;
    if &hdr[0..4] != b"xar!" {
        return Err("INSTALLER_INVALID_PKG: 缺少有效 xar! 文件头".to_owned());
    }
    let hdr_size = u16::from_be_bytes([hdr[4], hdr[5]]) as u64;
    let version = u16::from_be_bytes([hdr[6], hdr[7]]);
    let toc_compressed = u64::from_be_bytes(hdr[8..16].try_into().unwrap_or([0; 8]));
    let toc_uncompressed = u64::from_be_bytes(hdr[16..24].try_into().unwrap_or([0; 8]));
    if hdr_size < 28
        || hdr_size > 1024
        || version != 1
        || toc_compressed < 8
        || toc_compressed > 4 * 1024 * 1024
        || toc_uncompressed < 16
        || toc_uncompressed > 16 * 1024 * 1024
        || hdr_size
            .checked_add(toc_compressed)
            .is_none_or(|end| end > file_len)
    {
        return Err("INSTALLER_INVALID_PKG: XAR 头参数或 TOC 长度越界".to_owned());
    }

    f.seek(SeekFrom::Start(hdr_size))
        .map_err(|_| "INSTALLER_INVALID_PKG: 定位 XAR TOC 失败".to_owned())?;
    let mut comp_buf = vec![0u8; toc_compressed as usize];
    f.read_exact(&mut comp_buf)
        .map_err(|_| "INSTALLER_INVALID_PKG: 读取 XAR TOC 失败".to_owned())?;
    let decoder = ZlibDecoder::new(std::io::Cursor::new(comp_buf));
    let mut decompressed = Vec::new();
    decoder
        .take(toc_uncompressed + 1)
        .read_to_end(&mut decompressed)
        .map_err(|_| "INSTALLER_INVALID_PKG: XAR TOC Zlib 解压失败".to_owned())?;
    if decompressed.len() as u64 != toc_uncompressed {
        return Err("INSTALLER_INVALID_PKG: XAR TOC 解压长度与头声明不符".to_owned());
    }
    let toc_xml = std::str::from_utf8(&decompressed)
        .map_err(|_| "INSTALLER_INVALID_PKG: XAR TOC 非有效 UTF-8 XML".to_owned())?;
    if !toc_xml.contains("<xar>") || !toc_xml.contains("<toc>") {
        return Err("INSTALLER_INVALID_PKG: XAR TOC 缺少 <xar>/<toc> 结构".to_owned());
    }
    Ok(())
}

fn validate_installer_binary_structure(
    f: &mut File,
    file_len: u64,
    asset_name: &str,
) -> Result<(), String> {
    let lower = asset_name.to_ascii_lowercase();
    if lower.ends_with(".exe") {
        validate_pe_structure(f, file_len)
    } else if lower.ends_with(".msi") {
        validate_msi_cfb_structure(f, file_len)
    } else if lower.ends_with(".dmg") {
        validate_dmg_udif_structure(f, file_len)
    } else if lower.ends_with(".pkg") {
        validate_pkg_xar_structure(f, file_len)
    } else {
        Err("INSTALLER_UNSUPPORTED_EXTENSION: 不支持的安装包格式".to_owned())
    }
}

fn spawn_os_installer(path: &Path, asset_name: &str) -> Result<bool, String> {
    if std::env::var("EOSTAGE_DISABLE_INSTALLER_LAUNCH")
        .ok()
        .as_deref()
        == Some("1")
    {
        return Ok(false);
    }
    let lower = asset_name.to_ascii_lowercase();
    #[cfg(target_os = "macos")]
    {
        if lower.ends_with(".dmg") || lower.ends_with(".pkg") {
            std::process::Command::new("/usr/bin/open")
                .arg(path)
                .spawn()
                .map_err(|e| format!("启动 macOS 安装程序失败: {e}"))?;
            return Ok(true);
        }
    }
    #[cfg(windows)]
    {
        if lower.ends_with(".msi") {
            std::process::Command::new("msiexec.exe")
                .arg("/i")
                .arg(path)
                .spawn()
                .map_err(|e| format!("启动 MSI 安装程序失败: {e}"))?;
            return Ok(true);
        }
        if lower.ends_with(".exe") {
            std::process::Command::new(path)
                .spawn()
                .map_err(|e| format!("启动 Windows 安装程序失败: {e}"))?;
            return Ok(true);
        }
    }
    let _ = (path, lower);
    Ok(false)
}

fn verify_published_file_identity(
    final_path: &Path,
    expected_len: u64,
    #[cfg(unix)] expected_dev_ino: (u64, u64),
) -> Result<(), String> {
    let meta =
        fs::symlink_metadata(final_path).map_err(|e| format!("校验落盘安装包属性失败: {e}"))?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return Err("UPDATE_SYMLINK_REJECTED: 落盘目标不是普通文件".to_owned());
    }
    if meta.len() != expected_len {
        return Err("UPDATE_POST_PUBLISH_MISMATCH: 落盘文件长度与已校验数据不一致".to_owned());
    }
    #[cfg(unix)]
    if (meta.dev(), meta.ino()) != expected_dev_ino {
        return Err("UPDATE_POST_PUBLISH_MISMATCH: 落盘文件节点在重命名后发生变更".to_owned());
    }
    Ok(())
}

pub fn download_and_apply_app_update(
    application: &AgentApplication,
    app_data_dir: &Path,
    current_version: &str,
    request: &AppUpdateInstallRequest,
) -> Result<AppUpdateInstallResult, String> {
    download_and_apply_app_update_inner(
        application,
        app_data_dir,
        current_version,
        request,
        GITHUB_LATEST_RELEASE_URL,
        &UPDATE_INSTALL_IN_FLIGHT,
        false,
        MAX_INSTALLER_BYTES,
    )
}

#[allow(clippy::too_many_arguments)]
fn download_and_apply_app_update_inner(
    application: &AgentApplication,
    app_data_dir: &Path,
    current_version: &str,
    request: &AppUpdateInstallRequest,
    metadata_url: &str,
    in_flight_flag: &AtomicBool,
    allow_test_loopback: bool,
    max_bytes: u64,
) -> Result<AppUpdateInstallResult, String> {
    // Redline #1: Validate EVERY caller field strictly BEFORE touching filesystem or network.
    if parse_version(&request.version).is_none() {
        return Err("UPDATE_INVALID_VERSION: 目标版本号格式无效".to_owned());
    }
    let requested_version = normalize_version_str(&request.version);
    if requested_version.is_empty() || requested_version.contains("..") {
        return Err("UPDATE_INVALID_VERSION: 目标版本号含非法字符".to_owned());
    }
    let version_token: String = requested_version
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let requested_asset = match request.asset_name.as_deref() {
        Some(raw) => {
            let trimmed = raw.trim();
            if !is_valid_strict_asset_name_for_current_os(trimmed) {
                return Err(
                    "UPDATE_INVALID_ASSET: 安装包文件名或后缀与当前操作系统不匹配".to_owned(),
                );
            }
            Some(trimmed.to_owned())
        }
        None => None,
    };
    let requested_sha256 =
        match request.expected_sha256.as_deref() {
            Some(raw) => Some(parse_sha256_hex(raw).ok_or_else(|| {
                "UPDATE_MISSING_SHA256: 提供的 SHA-256 校验摘要格式无效".to_owned()
            })?),
            None => None,
        };

    // Single-flight guard: only one update download/install may execute at a time.
    let _flight_guard = InstallFlightGuard::acquire(in_flight_flag)?;
    let deadline = Instant::now() + INSTALLER_DOWNLOAD_TIMEOUT;

    // Resolve backend-owned verified release metadata (ignore caller-controlled URLs/hashes).
    let cached = if !allow_test_loopback {
        verified_release_cache()
            .lock()
            .ok()
            .and_then(|guard| guard.clone())
            .filter(|rec| {
                rec.fetched_at.elapsed() <= VERIFIED_RELEASE_CACHE_TTL
                    && rec.normalized_version == requested_version
                    && is_newer_version(current_version, &rec.tag_name)
            })
    } else {
        None
    };

    let verified_record = match cached {
        Some(rec) => rec,
        None => {
            let (check_res, maybe_rec) = check_latest_release_from_url_inner(
                application,
                current_version,
                metadata_url,
                deadline,
                allow_test_loopback,
            );
            let rec = maybe_rec.ok_or_else(|| {
                if !check_res.has_update {
                    "UPDATE_NO_NEWER_RELEASE: 服务端未确认存在可安装的新版本".to_owned()
                } else {
                    "UPDATE_MISSING_SHA256: 官方发布未提供已签名 SHA-256 校验摘要，请前往发布页手动下载".to_owned()
                }
            })?;
            if !allow_test_loopback {
                if let Ok(mut guard) = verified_release_cache().lock() {
                    *guard = Some(rec.clone());
                }
            }
            rec
        }
    };

    if verified_record.normalized_version != requested_version
        || !is_newer_version(current_version, &verified_record.tag_name)
    {
        return Err("UPDATE_METADATA_MISMATCH: 目标版本与官方最新发布元数据不一致".to_owned());
    }

    let asset_name = verified_record.asset.asset_name.clone();
    if let Some(caller_asset) = requested_asset.as_deref() {
        if caller_asset != asset_name {
            return Err("UPDATE_METADATA_MISMATCH: 请求安装包名称与官方发布清单不一致".to_owned());
        }
    }
    let expected_sha256 =
        verified_record.asset.sha256.clone().ok_or_else(|| {
            "UPDATE_MISSING_SHA256: 官方发布未提供 64 位 SHA-256 校验摘要".to_owned()
        })?;
    if let Some(caller_sha) = requested_sha256.as_deref() {
        if caller_sha != expected_sha256 {
            return Err("UPDATE_METADATA_MISMATCH: 请求校验摘要与官方发布清单不一致".to_owned());
        }
    }

    let initial_url = validate_url_against_allowlist(
        &verified_record.asset.download_url,
        UrlAllowlistKind::InstallerInitial,
        allow_test_loopback,
    )?;

    ensure_not_symlink(app_data_dir)?;
    let updates_dir = app_data_dir.join("updates");
    ensure_not_symlink(&updates_dir)?;
    let digest_prefix = &expected_sha256[..16];
    let final_path = updates_dir.join(format!("{version_token}-{digest_prefix}-{asset_name}"));
    ensure_not_symlink(&final_path)?;

    // Check upstream headers BEFORE creating updates_dir or temp file if rejected up front.
    let (mut resp, _) = fetch_with_validated_redirects(
        application,
        &initial_url.canonical_url,
        UrlAllowlistKind::InstallerInitial,
        UrlAllowlistKind::InstallerRedirect,
        None,
        deadline,
        "UPDATE_DOWNLOAD_TIMEOUT",
        allow_test_loopback,
    )?;
    if !resp.status().is_success() {
        return Err(format!(
            "UPDATE_DOWNLOAD_HTTP_ERROR: 下载安装包失败（HTTP {}）",
            resp.status().as_u16()
        ));
    }
    reject_unexpected_encoding(&resp)?;
    if let Some(ct) = resp
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_ascii_lowercase)
    {
        if ct.contains("text/html")
            || ct.contains("application/xhtml")
            || ct.contains("text/plain")
            || ct.contains("application/json")
        {
            return Err(format!(
                "UPDATE_UNEXPECTED_CONTENT_TYPE: 拒绝非二进制响应类型 ({ct})"
            ));
        }
    }
    let expected_len = resp
        .headers()
        .get(CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok());
    if let Some(cl) = expected_len {
        if cl == 0 || cl > max_bytes {
            return Err(format!(
                "UPDATE_SIZE_OUT_OF_RANGE: 安装包声明体积异常 ({cl} bytes)"
            ));
        }
    }

    fs::create_dir_all(&updates_dir).map_err(|e| format!("创建更新目录失败: {e}"))?;
    ensure_not_symlink(&updates_dir)?;
    let unique_suffix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let temp_path = updates_dir.join(format!(
        ".part-{}-{}-{asset_name}",
        std::process::id(),
        unique_suffix
    ));
    let mut temp_file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&temp_path)
        .map_err(|e| format!("创建独占临时更新文件失败: {e}"))?;
    let mut cleanup = TempFileCleanupGuard::new(temp_path.clone());

    let mut hasher = Sha256::new();
    let mut written: u64 = 0;
    let mut chunk = [0u8; 64 * 1024];
    loop {
        remaining_budget(deadline, "UPDATE_DOWNLOAD_TIMEOUT")?;
        let n = resp
            .read(&mut chunk)
            .map_err(|e| format!("读取安装包流失败: {e}"))?;
        if n == 0 {
            break;
        }
        written = written
            .checked_add(n as u64)
            .ok_or_else(|| "UPDATE_SIZE_OVERFLOW: 安装包体积溢出".to_owned())?;
        if written > max_bytes {
            return Err(format!(
                "UPDATE_STREAM_QUOTA_EXCEEDED: 安装包超出流式上限 ({max_bytes} bytes)"
            ));
        }
        temp_file
            .write_all(&chunk[..n])
            .map_err(|e| format!("写入临时安装包失败: {e}"))?;
        hasher.update(&chunk[..n]);
    }
    temp_file
        .sync_all()
        .map_err(|e| format!("刷新临时安装包落盘失败: {e}"))?;

    if written == 0 {
        return Err("UPDATE_EMPTY_PAYLOAD: 下载的安装包为空文件".to_owned());
    }
    if let Some(cl) = expected_len {
        if written != cl {
            return Err(format!(
                "UPDATE_TRUNCATED_DOWNLOAD: 下载字节数 ({written}) 与 Content-Length ({cl}) 不一致"
            ));
        }
    }

    let actual_sha256 = format!("{:x}", hasher.finalize());
    if actual_sha256 != expected_sha256 {
        return Err(format!(
            "UPDATE_SHA256_MISMATCH: 安装包 SHA-256 校验失败（期望 {}，实际 {}）",
            expected_sha256, actual_sha256
        ));
    }

    // Validate binary tables using the SAME open exclusive file handle before atomic rename.
    validate_installer_binary_structure(&mut temp_file, written, &asset_name)?;
    let pre_meta = temp_file
        .metadata()
        .map_err(|e| format!("读取临时安装包属性失败: {e}"))?;
    #[cfg(unix)]
    let pre_dev_ino = (pre_meta.dev(), pre_meta.ino());
    #[cfg(not(unix))]
    let _ = &pre_meta;
    drop(temp_file);

    ensure_not_symlink(&updates_dir)?;
    ensure_not_symlink(&final_path)?;
    fs::rename(&temp_path, &final_path).map_err(|e| format!("原子落盘安装包失败: {e}"))?;
    cleanup.disarm();

    verify_published_file_identity(
        &final_path,
        written,
        #[cfg(unix)]
        pre_dev_ino,
    )?;

    let install_strategy = match current_host_os_tag() {
        "macos" => "macos_installer".to_owned(),
        "windows" => "windows_installer".to_owned(),
        _ => "open_release_page".to_owned(),
    };
    let should_launch = request.launch_after_download.unwrap_or(true);
    let launched = if should_launch {
        spawn_os_installer(&final_path, &asset_name)?
    } else {
        false
    };

    Ok(AppUpdateInstallResult {
        downloaded_path: final_path.to_string_lossy().into_owned(),
        sha256: actual_sha256,
        size_bytes: written,
        launched,
        install_strategy,
        message_zh: if launched {
            format!("新版安装包校验通过并已启动安装程序：{asset_name}")
        } else {
            format!("新版安装包已校验通过并保存至本地：{asset_name}")
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::ZlibEncoder;
    use flate2::Compression;
    use std::io::BufRead;
    use std::net::TcpListener;
    use std::sync::atomic::AtomicU64;

    static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

    struct TestTempDir(PathBuf);

    impl TestTempDir {
        fn new(prefix: &str) -> Self {
            let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
            let dir =
                std::env::temp_dir().join(format!("eostage-{prefix}-{}-{seq}", std::process::id()));
            fs::create_dir_all(&dir).expect("create test temp dir");
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestTempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn test_application(dir: &Path) -> AgentApplication {
        AgentApplication(std::sync::Arc::new(
            insar_application_service::ApplicationService::new(
                insar_application_service::ApplicationServiceConfig::store(dir.join("s.sqlite")),
            ),
        ))
    }

    fn build_valid_dmg_bytes() -> Vec<u8> {
        let data_fork = vec![0x78u8; 512];
        let xml = b"<?xml version=\"1.0\" encoding=\"UTF-8\"?><plist version=\"1.0\"><dict><key>resource-fork</key><dict><key>blkx</key><array/></dict></dict></plist>";
        let total = data_fork.len() + xml.len() + 512;
        let mut dmg = Vec::with_capacity(total);
        dmg.extend_from_slice(&data_fork);
        dmg.extend_from_slice(xml);
        let mut koly = [0u8; 512];
        koly[0..4].copy_from_slice(b"koly");
        koly[4..8].copy_from_slice(&4u32.to_be_bytes());
        koly[8..12].copy_from_slice(&512u32.to_be_bytes());
        koly[24..32].copy_from_slice(&0u64.to_be_bytes());
        koly[32..40].copy_from_slice(&(data_fork.len() as u64).to_be_bytes());
        koly[216..224].copy_from_slice(&(data_fork.len() as u64).to_be_bytes());
        koly[224..232].copy_from_slice(&(xml.len() as u64).to_be_bytes());
        dmg.extend_from_slice(&koly);
        dmg
    }

    fn build_valid_pkg_bytes() -> Vec<u8> {
        let toc = b"<?xml version=\"1.0\" encoding=\"UTF-8\"?><xar><toc><checksum style=\"sha1\"/></toc></xar>";
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(toc).unwrap();
        let compressed = enc.finish().unwrap();
        let mut pkg = Vec::with_capacity(28 + compressed.len() + 16);
        pkg.extend_from_slice(b"xar!");
        pkg.extend_from_slice(&28u16.to_be_bytes());
        pkg.extend_from_slice(&1u16.to_be_bytes());
        pkg.extend_from_slice(&(compressed.len() as u64).to_be_bytes());
        pkg.extend_from_slice(&(toc.len() as u64).to_be_bytes());
        pkg.extend_from_slice(&1u32.to_be_bytes());
        pkg.extend_from_slice(&compressed);
        pkg.extend_from_slice(&[0u8; 16]);
        pkg
    }

    fn build_valid_pe_bytes() -> Vec<u8> {
        let headers_size = 512usize;
        let sec_size = 512usize;
        let mut pe = vec![0u8; headers_size + sec_size];
        pe[0..2].copy_from_slice(b"MZ");
        pe[60..64].copy_from_slice(&64u32.to_le_bytes());
        pe[64..68].copy_from_slice(b"PE\0\0");
        pe[68..70].copy_from_slice(&0x8664u16.to_le_bytes()); // x86_64
        pe[70..72].copy_from_slice(&1u16.to_le_bytes()); // 1 section
        pe[84..86].copy_from_slice(&112u16.to_le_bytes()); // SizeOfOptionalHeader (PE32+)
        let opt = 88;
        pe[opt..opt + 2].copy_from_slice(&0x020Bu16.to_le_bytes()); // PE32+
        pe[opt + 60..opt + 64].copy_from_slice(&(headers_size as u32).to_le_bytes());
        let sec = opt + 112;
        pe[sec..sec + 8].copy_from_slice(b".text\0\0\0");
        pe[sec + 16..sec + 20].copy_from_slice(&(sec_size as u32).to_le_bytes());
        pe[sec + 20..sec + 24].copy_from_slice(&(headers_size as u32).to_le_bytes());
        pe[headers_size] = 0xC3;
        pe
    }

    fn build_valid_msi_cfb_bytes() -> Vec<u8> {
        // 512B header + Sector 0 (FAT) + Sector 1 (Directory)
        let mut msi = vec![0u8; 512 * 3];
        msi[0..8].copy_from_slice(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]);
        msi[24..26].copy_from_slice(&0x003Eu16.to_le_bytes());
        msi[26..28].copy_from_slice(&0x0003u16.to_le_bytes());
        msi[28..30].copy_from_slice(&0xFFFEu16.to_le_bytes());
        msi[30..32].copy_from_slice(&9u16.to_le_bytes());
        msi[44..48].copy_from_slice(&1u32.to_le_bytes()); // 1 FAT sector
        msi[48..52].copy_from_slice(&1u32.to_le_bytes()); // first dir sector = 1
        msi[76..80].copy_from_slice(&0u32.to_le_bytes()); // DIFAT[0] = sector 0
        for b in msi[80..512].chunks_exact_mut(4) {
            b.copy_from_slice(&0xFFFFFFFFu32.to_le_bytes());
        }
        // Sector 0 = FAT
        let fat = 512;
        msi[fat..fat + 4].copy_from_slice(&0xFFFFFFFDu32.to_le_bytes()); // FATSECT
        msi[fat + 4..fat + 8].copy_from_slice(&0xFFFFFFFEu32.to_le_bytes()); // ENDOFCHAIN for dir
        for b in msi[fat + 8..1024].chunks_exact_mut(4) {
            b.copy_from_slice(&0xFFFFFFFFu32.to_le_bytes());
        }
        // Sector 1 = Directory
        let dir = 1024;
        const ROOT_NAME: [u8; 22] = *b"R\0o\0o\0t\0 \0E\0n\0t\0r\0y\0\0\0";
        msi[dir..dir + 22].copy_from_slice(&ROOT_NAME);
        msi[dir + 64..dir + 66].copy_from_slice(&(ROOT_NAME.len() as u16).to_le_bytes());
        msi[dir + 66] = 5; // Root Storage
        let child = dir + 128;
        const CHILD_NAME: [u8; 10] = *b"T\0e\0s\0t\0\0\0";
        msi[child..child + 10].copy_from_slice(&CHILD_NAME);
        msi[child + 64..child + 66].copy_from_slice(&(CHILD_NAME.len() as u16).to_le_bytes());
        msi[child + 66] = 2; // Stream
        msi
    }

    fn build_valid_host_installer_bytes() -> (&'static str, Vec<u8>) {
        if cfg!(target_os = "macos") {
            ("EOStage_0.2.0_aarch64.dmg", build_valid_dmg_bytes())
        } else {
            ("EOStage_0.2.0_x64-setup.exe", build_valid_pe_bytes())
        }
    }

    fn spawn_once_http_server(
        status_line: &str,
        headers: Vec<(&str, String)>,
        body: Vec<u8>,
        send_content_length: bool,
    ) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        let status = status_line.to_owned();
        let hdrs: Vec<(String, String)> = headers
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap_or(0) > 0 {
                    if line == "\r\n" || line == "\n" {
                        break;
                    }
                    line.clear();
                }
                let mut head = format!("HTTP/1.1 {status}\r\n");
                if send_content_length {
                    head.push_str(&format!("Content-Length: {}\r\n", body.len()));
                }
                for (k, v) in hdrs {
                    head.push_str(&format!("{k}: {v}\r\n"));
                }
                head.push_str("Connection: close\r\n\r\n");
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
                let _ = stream.flush();
            }
        });
        format!("http://127.0.0.1:{}", addr.port())
    }

    fn spawn_metadata_server(
        tag: &str,
        asset_name: &str,
        asset_url: &str,
        sha256_hex: &str,
        body_len: usize,
    ) -> String {
        let json = serde_json::json!({
            "tag_name": tag,
            "html_url": format!("https://github.com/hhanmj/EOStage/releases/tag/{tag}"),
            "published_at": "2026-11-30T10:00:00Z",
            "body": "## 新功能\n- 顶部更新提醒弹窗\n",
            "assets": [
                {
                    "name": asset_name,
                    "browser_download_url": asset_url,
                    "digest": format!("sha256:{sha256_hex}"),
                    "size": body_len
                }
            ]
        });
        let base = spawn_once_http_server(
            "200 OK",
            vec![("Content-Type", "application/json".to_owned())],
            serde_json::to_vec(&json).unwrap(),
            true,
        );
        format!("{base}/repos/hhanmj/EOStage/releases/latest")
    }

    #[test]
    fn semver_comparison_handles_v_prefix_and_prerelease_numerically() {
        assert!(is_newer_version("0.1.0-beta.0", "v0.1.0"));
        assert!(is_newer_version("0.1.0-beta.0", "0.2.0-beta.0"));
        assert!(is_newer_version("0.1.0-beta.0", "0.1.0-beta.1"));
        assert!(is_newer_version("0.1.0-beta.9", "0.1.0-beta.10"));
        assert!(!is_newer_version("0.1.0-beta.0", "0.1.0-beta.0"));
        assert!(!is_newer_version("0.1.0", "v0.1.0-beta.9"));
        assert!(!is_newer_version("0.1.0", "0.0.9"));
        assert!(!is_newer_version("0.1.0", "0.1.abc"));
        assert!(!is_newer_version("0.1.0", "invalid"));
    }

    #[test]
    fn allowlist_and_proxy_policy_block_trailing_dot_hop0_cdn_and_no_proxy_bypass() {
        assert!(validate_url_against_allowlist(
            "https://github.com./hhanmj/EOStage/releases/download/v0.2.0/EOStage.dmg",
            UrlAllowlistKind::InstallerInitial,
            false
        )
        .unwrap_err()
        .contains("UPDATE_URL_TRAILING_DOT_REJECTED"));

        assert!(validate_url_against_allowlist(
            "https://objects.githubusercontent.com/github-production-release-asset/foo.dmg",
            UrlAllowlistKind::InstallerInitial,
            false
        )
        .unwrap_err()
        .contains("UPDATE_URL_HOST_REJECTED"));

        assert!(validate_url_against_allowlist(
            "https://objects.githubusercontent.com/github-production-release-asset/foo.dmg",
            UrlAllowlistKind::InstallerRedirect,
            false
        )
        .is_ok());

        // NO_PROXY bypass verification
        let proxy_when_no_proxy_matches =
            resolve_applicable_env_proxy_with_lookup("https", "github.com", 443, |k| match k {
                "HTTPS_PROXY" => Some("http://127.0.0.1:7890".to_owned()),
                "NO_PROXY" => Some(".github.com,github.com".to_owned()),
                _ => None,
            });
        assert!(proxy_when_no_proxy_matches.is_none());

        let proxy_when_active =
            resolve_applicable_env_proxy_with_lookup("https", "api.github.com", 443, |k| match k {
                "HTTPS_PROXY" => Some("http://127.0.0.1:7890".to_owned()),
                "NO_PROXY" => Some("localhost,127.0.0.1".to_owned()),
                _ => None,
            });
        assert_eq!(proxy_when_active.as_deref(), Some("http://127.0.0.1:7890"));
    }

    #[test]
    fn structural_validators_accept_valid_and_reject_forged_pe_msi_dmg_pkg() {
        let tmp = TestTempDir::new("upd-structures");

        // DMG valid & counterexample (512-byte koly with zero lengths)
        let dmg_path = tmp.path().join("valid.dmg");
        fs::write(&dmg_path, build_valid_dmg_bytes()).unwrap();
        let mut f = File::open(&dmg_path).unwrap();
        let f_len = f.metadata().unwrap().len();
        validate_installer_binary_structure(&mut f, f_len, "app.dmg")
            .expect("valid UDIF dmg passes");

        let bad_dmg_path = tmp.path().join("bad.dmg");
        let mut bad_koly = [0u8; 512];
        bad_koly[0..4].copy_from_slice(b"koly");
        bad_koly[4..8].copy_from_slice(&4u32.to_be_bytes());
        fs::write(&bad_dmg_path, bad_koly).unwrap();
        let mut f = File::open(&bad_dmg_path).unwrap();
        assert!(validate_installer_binary_structure(&mut f, 512, "app.dmg").is_err());

        // PKG valid & counterexample (29-byte fake XAR)
        let pkg_path = tmp.path().join("valid.pkg");
        fs::write(&pkg_path, build_valid_pkg_bytes()).unwrap();
        let mut f = File::open(&pkg_path).unwrap();
        let f_len = f.metadata().unwrap().len();
        validate_installer_binary_structure(&mut f, f_len, "app.pkg")
            .expect("valid XAR pkg passes");

        let bad_pkg_path = tmp.path().join("bad.pkg");
        let mut fake_xar = [0u8; 29];
        fake_xar[0..4].copy_from_slice(b"xar!");
        fake_xar[4..6].copy_from_slice(&28u16.to_be_bytes());
        fake_xar[15] = 1;
        fs::write(&bad_pkg_path, fake_xar).unwrap();
        let mut f = File::open(&bad_pkg_path).unwrap();
        assert!(validate_installer_binary_structure(&mut f, 29, "app.pkg").is_err());

        // PE valid & counterexample (missing optional/section tables)
        let pe_path = tmp.path().join("valid.exe");
        fs::write(&pe_path, build_valid_pe_bytes()).unwrap();
        let mut f = File::open(&pe_path).unwrap();
        let f_len = f.metadata().unwrap().len();
        validate_installer_binary_structure(&mut f, f_len, "setup.exe").expect("valid PE passes");

        let bad_pe_path = tmp.path().join("bad.exe");
        let mut bad_pe = vec![0u8; 256];
        bad_pe[0..2].copy_from_slice(b"MZ");
        bad_pe[60..64].copy_from_slice(&64u32.to_le_bytes());
        bad_pe[64..68].copy_from_slice(b"PE\0\0");
        bad_pe[68..70].copy_from_slice(&0x8664u16.to_le_bytes());
        bad_pe[70..72].copy_from_slice(&1u16.to_le_bytes());
        fs::write(&bad_pe_path, bad_pe).unwrap();
        let mut f = File::open(&bad_pe_path).unwrap();
        assert!(validate_installer_binary_structure(&mut f, 256, "setup.exe").is_err());

        // MSI valid & counterexample (header-only 512-byte CFB)
        let msi_path = tmp.path().join("valid.msi");
        fs::write(&msi_path, build_valid_msi_cfb_bytes()).unwrap();
        let mut f = File::open(&msi_path).unwrap();
        let f_len = f.metadata().unwrap().len();
        validate_installer_binary_structure(&mut f, f_len, "setup.msi")
            .expect("valid MSI CFB passes");

        let bad_msi_path = tmp.path().join("bad.msi");
        let mut bad_msi = vec![0u8; 512];
        bad_msi[0..8].copy_from_slice(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]);
        bad_msi[28..30].copy_from_slice(&0xFFFEu16.to_le_bytes());
        bad_msi[30..32].copy_from_slice(&9u16.to_le_bytes());
        fs::write(&bad_msi_path, bad_msi).unwrap();
        let mut f = File::open(&bad_msi_path).unwrap();
        assert!(validate_installer_binary_structure(&mut f, 512, "setup.msi").is_err());
    }

    #[test]
    fn release_check_rejects_untrusted_host_and_parses_assets_and_changelog() {
        let tmp = TestTempDir::new("upd-release");
        let app = test_application(tmp.path());

        let rejected = validate_url_against_allowlist(
            "https://evil.example.com/repos/hhanmj/EOStage/releases/latest",
            UrlAllowlistKind::ReleaseCheck,
            false,
        );
        assert!(rejected.is_err());

        let (asset_name, payload_bytes) = build_valid_host_installer_bytes();
        let sha_hex = format!("{:x}", Sha256::digest(&payload_bytes));
        let meta_url = spawn_metadata_server(
            "v0.2.0",
            asset_name,
            &format!("http://127.0.0.1:4444/{asset_name}"),
            &sha_hex,
            payload_bytes.len(),
        );
        let res = check_latest_release_from_url(&app, "0.1.0-beta.0", &meta_url, true);
        assert_eq!(res.status, "update_available");
        assert!(res.has_update);
        assert_eq!(res.published_at.as_deref(), Some("2026-11-30T10:00:00Z"));
        assert_eq!(res.installer_asset_name.as_deref(), Some(asset_name));
        assert_eq!(res.installer_sha256.as_deref(), Some(sha_hex.as_str()));
        assert_ne!(res.install_strategy, "open_release_page");
    }

    #[test]
    fn download_update_outer_entry_has_zero_disk_side_effects_on_rejection() {
        let tmp = TestTempDir::new("upd-zero-disk");
        let app = test_application(tmp.path());
        let updates_dir = tmp.path().join("updates");

        let bad_cases = [
            AppUpdateInstallRequest {
                version: "not-a-version".to_owned(),
                asset_name: Some(build_valid_host_installer_bytes().0.to_owned()),
                expected_sha256: Some("a".repeat(64)),
                launch_after_download: Some(false),
            },
            AppUpdateInstallRequest {
                version: "0.2.0".to_owned(),
                asset_name: Some("../evil.dmg".to_owned()),
                expected_sha256: Some("a".repeat(64)),
                launch_after_download: Some(false),
            },
            AppUpdateInstallRequest {
                version: "0.2.0".to_owned(),
                asset_name: Some(build_valid_host_installer_bytes().0.to_owned()),
                expected_sha256: Some("bad_sha".to_owned()),
                launch_after_download: Some(false),
            },
        ];

        for req in bad_cases {
            let err =
                download_and_apply_app_update(&app, tmp.path(), "0.1.0-beta.0", &req).unwrap_err();
            assert!(!err.is_empty());
            assert!(
                !updates_dir.exists(),
                "updates dir must not exist before preflight rejection: {err}"
            );
        }

        // Single-flight rejection produces zero disk side effects as well
        let busy = AtomicBool::new(true);
        let err = download_and_apply_app_update_inner(
            &app,
            tmp.path(),
            "0.1.0-beta.0",
            &AppUpdateInstallRequest {
                version: "0.2.0".to_owned(),
                asset_name: None,
                expected_sha256: None,
                launch_after_download: Some(false),
            },
            "http://127.0.0.1:1/unused",
            &busy,
            true,
            MAX_INSTALLER_BYTES,
        )
        .unwrap_err();
        assert!(err.contains("UPDATE_INSTALL_IN_PROGRESS"));
        assert!(!updates_dir.exists());
    }

    #[test]
    fn download_update_rejects_caller_mismatch_html_gzip_sha_mismatch_and_stream_cap() {
        let tmp = TestTempDir::new("upd-negatives");
        let app = test_application(tmp.path());
        let (asset_name, payload_bytes) = build_valid_host_installer_bytes();
        let valid_sha = format!("{:x}", Sha256::digest(&payload_bytes));

        // 0. Caller supplies mismatched SHA vs backend release metadata -> rejected without touching download URL
        let meta_mismatch = spawn_metadata_server(
            "v0.2.0",
            asset_name,
            &format!("http://127.0.0.1:1/{asset_name}"),
            &valid_sha,
            payload_bytes.len(),
        );
        let flag = AtomicBool::new(false);
        let mismatch_caller_err = download_and_apply_app_update_inner(
            &app,
            tmp.path(),
            "0.1.0-beta.0",
            &AppUpdateInstallRequest {
                version: "0.2.0".to_owned(),
                asset_name: Some(asset_name.to_owned()),
                expected_sha256: Some("e".repeat(64)),
                launch_after_download: Some(false),
            },
            &meta_mismatch,
            &flag,
            true,
            MAX_INSTALLER_BYTES,
        )
        .unwrap_err();
        assert!(mismatch_caller_err.contains("UPDATE_METADATA_MISMATCH"));

        // 1. HTML error payload rejected cleanly without leaving updates/ files
        let html_url = spawn_once_http_server(
            "200 OK",
            vec![("Content-Type", "text/html; charset=utf-8".to_owned())],
            b"<html>oops</html>".to_vec(),
            true,
        );
        let html_meta = spawn_metadata_server(
            "v0.2.0",
            asset_name,
            &format!("{html_url}/{asset_name}"),
            &valid_sha,
            payload_bytes.len(),
        );
        let html_err = download_and_apply_app_update_inner(
            &app,
            tmp.path(),
            "0.1.0-beta.0",
            &AppUpdateInstallRequest {
                version: "0.2.0".to_owned(),
                asset_name: None,
                expected_sha256: None,
                launch_after_download: Some(false),
            },
            &html_meta,
            &flag,
            true,
            MAX_INSTALLER_BYTES,
        )
        .unwrap_err();
        assert!(html_err.contains("UPDATE_UNEXPECTED_CONTENT_TYPE"));

        // 2. Non-identity Content-Encoding rejected
        let gzip_url = spawn_once_http_server(
            "200 OK",
            vec![
                ("Content-Type", "application/octet-stream".to_owned()),
                ("Content-Encoding", "gzip".to_owned()),
            ],
            vec![1, 2, 3, 4],
            true,
        );
        let gzip_meta = spawn_metadata_server(
            "v0.2.0",
            asset_name,
            &format!("{gzip_url}/{asset_name}"),
            &valid_sha,
            payload_bytes.len(),
        );
        let gzip_err = download_and_apply_app_update_inner(
            &app,
            tmp.path(),
            "0.1.0-beta.0",
            &AppUpdateInstallRequest {
                version: "0.2.0".to_owned(),
                asset_name: None,
                expected_sha256: None,
                launch_after_download: Some(false),
            },
            &gzip_meta,
            &flag,
            true,
            MAX_INSTALLER_BYTES,
        )
        .unwrap_err();
        assert!(gzip_err.contains("UPDATE_UNEXPECTED_CONTENT_ENCODING"));

        // 3. Truncated / corrupted installer structure fails even if SHA in metadata matches payload
        let forged = vec![0x4D, 0x5A, 0x00, 0x00];
        let forged_sha = format!("{:x}", Sha256::digest(&forged));
        let forged_url = spawn_once_http_server(
            "200 OK",
            vec![("Content-Type", "application/octet-stream".to_owned())],
            forged.clone(),
            true,
        );
        let forged_meta = spawn_metadata_server(
            "v0.2.0",
            asset_name,
            &format!("{forged_url}/{asset_name}"),
            &forged_sha,
            forged.len(),
        );
        let forged_err = download_and_apply_app_update_inner(
            &app,
            tmp.path(),
            "0.1.0-beta.0",
            &AppUpdateInstallRequest {
                version: "0.2.0".to_owned(),
                asset_name: None,
                expected_sha256: None,
                launch_after_download: Some(false),
            },
            &forged_meta,
            &flag,
            true,
            MAX_INSTALLER_BYTES,
        )
        .unwrap_err();
        assert!(forged_err.contains("INSTALLER_INVALID_"));

        // 4. Streaming cap without Content-Length aborts incrementally and cleans temp
        let cap_url = spawn_once_http_server(
            "200 OK",
            vec![("Content-Type", "application/octet-stream".to_owned())],
            payload_bytes.clone(),
            false,
        );
        let cap_meta = spawn_metadata_server(
            "v0.2.0",
            asset_name,
            &format!("{cap_url}/{asset_name}"),
            &valid_sha,
            payload_bytes.len(),
        );
        let cap_err = download_and_apply_app_update_inner(
            &app,
            tmp.path(),
            "0.1.0-beta.0",
            &AppUpdateInstallRequest {
                version: "0.2.0".to_owned(),
                asset_name: None,
                expected_sha256: None,
                launch_after_download: Some(false),
            },
            &cap_meta,
            &flag,
            true,
            256,
        )
        .unwrap_err();
        assert!(cap_err.contains("UPDATE_STREAM_QUOTA_EXCEEDED"));

        let updates_dir = tmp.path().join("updates");
        if updates_dir.exists() {
            assert_eq!(fs::read_dir(&updates_dir).unwrap().count(), 0);
        }
    }

    #[test]
    fn download_update_rejects_untrusted_redirects_and_succeeds_on_valid_binary() {
        let tmp = TestTempDir::new("upd-redirect-ok");
        let app = test_application(tmp.path());
        let (asset_name, payload_bytes) = build_valid_host_installer_bytes();
        let expected_sha = format!("{:x}", Sha256::digest(&payload_bytes));
        let flag = AtomicBool::new(false);

        assert!(validate_url_against_allowlist(
            "https://127.0.0.1/hhanmj/EOStage/releases/download/v0.2.0/EOStage.dmg",
            UrlAllowlistKind::InstallerInitial,
            false
        )
        .is_err());

        // Redirect hop to private IP (169.254.169.254) blocked
        let redir_private = spawn_once_http_server(
            "302 Found",
            vec![(
                "Location",
                "https://169.254.169.254/latest/meta-data/".to_owned(),
            )],
            Vec::new(),
            true,
        );
        let redir_private_meta = spawn_metadata_server(
            "v0.2.0",
            asset_name,
            &format!("{redir_private}/{asset_name}"),
            &expected_sha,
            payload_bytes.len(),
        );
        let redir_err = download_and_apply_app_update_inner(
            &app,
            tmp.path(),
            "0.1.0-beta.0",
            &AppUpdateInstallRequest {
                version: "0.2.0".to_owned(),
                asset_name: None,
                expected_sha256: None,
                launch_after_download: Some(false),
            },
            &redir_private_meta,
            &flag,
            true,
            MAX_INSTALLER_BYTES,
        )
        .unwrap_err();
        assert!(redir_err.contains("UPDATE_URL_HOST_REJECTED"));

        // Redirect hop to untrusted host blocked
        let redir_evil = spawn_once_http_server(
            "302 Found",
            vec![(
                "Location",
                "https://evil.example.com/payload.dmg".to_owned(),
            )],
            Vec::new(),
            true,
        );
        let redir_evil_meta = spawn_metadata_server(
            "v0.2.0",
            asset_name,
            &format!("{redir_evil}/{asset_name}"),
            &expected_sha,
            payload_bytes.len(),
        );
        let redir_evil_err = download_and_apply_app_update_inner(
            &app,
            tmp.path(),
            "0.1.0-beta.0",
            &AppUpdateInstallRequest {
                version: "0.2.0".to_owned(),
                asset_name: None,
                expected_sha256: None,
                launch_after_download: Some(false),
            },
            &redir_evil_meta,
            &flag,
            true,
            MAX_INSTALLER_BYTES,
        )
        .unwrap_err();
        assert!(redir_evil_err.contains("UPDATE_URL_HOST_REJECTED"));

        // Valid loopback metadata -> installer download -> open-handle structural check -> atomic rename -> inode match
        let srv_url = spawn_once_http_server(
            "200 OK",
            vec![("Content-Type", "application/octet-stream".to_owned())],
            payload_bytes.clone(),
            true,
        );
        let ok_meta = spawn_metadata_server(
            "v0.2.0",
            asset_name,
            &format!("{srv_url}/{asset_name}"),
            &expected_sha,
            payload_bytes.len(),
        );
        let ok = download_and_apply_app_update_inner(
            &app,
            tmp.path(),
            "0.1.0-beta.0",
            &AppUpdateInstallRequest {
                version: "v0.2.0".to_owned(),
                asset_name: Some(asset_name.to_owned()),
                expected_sha256: Some(expected_sha.clone()),
                launch_after_download: Some(false),
            },
            &ok_meta,
            &flag,
            true,
            MAX_INSTALLER_BYTES,
        )
        .expect("valid installer download succeeds");
        assert_eq!(ok.sha256, expected_sha);
        assert_eq!(ok.size_bytes, payload_bytes.len() as u64);
        assert!(!ok.launched);
        let saved = PathBuf::from(&ok.downloaded_path);
        assert!(saved.is_file());
        assert!(saved
            .file_name()
            .unwrap()
            .to_string_lossy()
            .contains(&expected_sha[..16]));
        assert_eq!(fs::read(&saved).unwrap(), payload_bytes);
    }
}
